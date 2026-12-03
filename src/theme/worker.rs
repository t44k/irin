//! Generates palettes off the event loop (decoding a wallpaper takes a while) and caches the
//! last one, so oppas starts with its colors instead of flashing the built-in ones.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc;

use smithay::reexports::calloop::{LoopHandle, channel};

use super::{Palette, Role, SchemeKind, ThemeMode, ThemeSource, extract, system};
use crate::config::{Color, Config};
use crate::state::{Oppas, State};

/// Bump when generation changes, so old caches aren't reused.
const ALGORITHM: u32 = 1;

/// What a palette is generated from; `key` identifies it (and the cache entry).
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub key: String,
    source: ThemeSource,
    mode: ThemeMode,
    scheme: SchemeKind,
    contrast: f64,
    seed: Option<Color>,
    wallpaper: Option<PathBuf>,
}

impl Request {
    /// `None` when the config asks for the built-in palette.
    pub fn from_config(config: &Config) -> Option<Request> {
        let theme = &config.theme;
        if theme.source == ThemeSource::Config {
            return None;
        }
        let wallpaper = config.background.image.as_deref().map(crate::paths::expand_home);
        // The file's identity, so a changed image under the same name is noticed.
        let stamp = wallpaper
            .as_ref()
            .filter(|_| theme.source == ThemeSource::Wallpaper)
            .and_then(|path| std::fs::metadata(path).ok())
            .map(|m| {
                let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
                format!("{}:{}", modified.map_or(0, |d| d.as_secs()), m.len())
            })
            .unwrap_or_default();
        let key = format!(
            "v{ALGORITHM}|{:?}|{:?}|{:?}|{}|{}|{}|{stamp}",
            theme.source,
            theme.mode,
            theme.scheme,
            theme.contrast,
            theme.seed.map(Color::to_hex).unwrap_or_default(),
            wallpaper.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
        );
        Some(Request {
            key,
            source: theme.source,
            mode: theme.mode,
            scheme: theme.scheme,
            contrast: theme.contrast,
            seed: theme.seed,
            wallpaper,
        })
    }

    /// Whether the inputs can change without the key noticing (desktop settings), so a cached
    /// palette should still be re-checked.
    fn volatile(&self) -> bool {
        self.source == ThemeSource::System || self.mode == ThemeMode::Auto
    }

    fn generate(&self) -> anyhow::Result<Palette> {
        let seed = match self.source {
            ThemeSource::Wallpaper => {
                let path = self.wallpaper.as_ref().ok_or_else(|| anyhow::anyhow!("[background] image is not set"))?;
                extract::seed_from_image(path)?
            }
            ThemeSource::System => system::accent_color(&crate::paths::config_home())
                .ok_or_else(|| anyhow::anyhow!("no accent color in the GTK or KDE settings"))?,
            ThemeSource::Seed => self.seed.ok_or_else(|| anyhow::anyhow!("[theme] seed is not set"))?,
            ThemeSource::Config => return Ok(Palette::builtin()),
        };
        let dark = match self.mode {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::Auto => system::prefers_dark().unwrap_or(true),
        };
        Ok(extract::palette_from_seed(seed, self.scheme, dark, self.contrast))
    }
}

struct Generated {
    key: String,
    palette: Result<Palette, String>,
}

pub struct ThemeWorker {
    requests: Option<mpsc::Sender<Request>>,
    /// The key of the request whose palette is in use (or on its way).
    current: Option<String>,
}

impl ThemeWorker {
    /// Starts the worker; returns it with the cached palette for `config`, if there is one.
    pub fn new(loop_handle: &LoopHandle<'static, State>, config: &Config) -> (ThemeWorker, Option<Palette>) {
        let (results, receiver) = channel::channel::<Generated>();
        let inserted = loop_handle.insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg(generated) = event {
                state.oppas.theme_generated(generated.key, generated.palette);
            }
        });
        let (requests, queue) = mpsc::channel::<Request>();
        let spawned = std::thread::Builder::new().name("oppas-theme".into()).spawn(move || {
            crate::priority::background();
            while let Ok(mut request) = queue.recv() {
                // Only the newest request matters.
                while let Ok(newer) = queue.try_recv() {
                    request = newer;
                }
                let started = std::time::Instant::now();
                let palette = request.generate().map_err(|err| format!("{err:#}"));
                if let Ok(palette) = &palette {
                    tracing::info!("theme generated in {:?}", started.elapsed());
                    write_cache(&request.key, palette);
                }
                if results.send(Generated { key: request.key, palette }).is_err() {
                    break;
                }
            }
        });
        if inserted.is_err() || spawned.is_err() {
            tracing::warn!("no theme worker; using the built-in palette");
        }
        let mut worker = ThemeWorker { requests: spawned.ok().map(|_| requests), current: None };
        let cached = Request::from_config(config).and_then(|request| {
            let palette = read_cache(&request.key)?;
            if !request.volatile() {
                worker.current = Some(request.key);
            }
            Some(palette)
        });
        (worker, cached)
    }
}

impl Oppas {
    /// Asks for the palette the config wants, unless that one is already in use.
    pub fn request_theme(&mut self) {
        match Request::from_config(&self.config) {
            None => {
                self.theme_worker.current = None;
                self.apply_palette(Palette::builtin());
            }
            Some(request) => {
                if self.theme_worker.current.as_ref() == Some(&request.key) {
                    return;
                }
                self.theme_worker.current = Some(request.key.clone());
                if let Some(requests) = &self.theme_worker.requests {
                    let _ = requests.send(request);
                }
            }
        }
    }

    fn theme_generated(&mut self, key: String, palette: Result<Palette, String>) {
        // A config change since the request makes this answer stale.
        if self.theme_worker.current.as_ref() != Some(&key) {
            return;
        }
        match palette {
            Ok(palette) => self.apply_palette(palette),
            Err(err) => tracing::warn!("theme: {err}; keeping the current colors"),
        }
    }

    fn apply_palette(&mut self, palette: Palette) {
        let before = self.theme.generation;
        self.theme.update(Some(palette), &self.config);
        if self.theme.generation != before {
            self.queue_redraw_all();
            self.send_theme_to_plugins();
        }
    }
}

fn cache_path() -> PathBuf {
    crate::paths::cache_dir().join("theme.json")
}

fn write_cache(key: &str, palette: &Palette) {
    let roles: BTreeMap<&str, String> = Role::ALL.iter().map(|&r| (r.name(), palette.get(r).to_hex())).collect();
    let json = serde_json::json!({ "key": key, "dark": palette.dark, "roles": roles });
    let path = cache_path();
    let written = path.parent().map(std::fs::create_dir_all).transpose().and_then(|_| {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json.to_string())?;
        std::fs::rename(&tmp, &path)
    });
    if let Err(err) = written {
        tracing::debug!("theme cache not written: {err}");
    }
}

fn read_cache(key: &str) -> Option<Palette> {
    let text = std::fs::read_to_string(cache_path()).ok()?;
    parse_cache(&text, key)
}

fn parse_cache(text: &str, key: &str) -> Option<Palette> {
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    if json.get("key")?.as_str()? != key {
        return None;
    }
    let roles = json.get("roles")?.as_object()?;
    let dark = json.get("dark")?.as_bool()?;
    let mut complete = true;
    let palette = Palette::from_fn(dark, |role| {
        // Worked out from the others each time (never stale when the recipe changes).
        if role == Role::Warning {
            return None;
        }
        let color = roles.get(role.name()).and_then(|v| v.as_str()).and_then(|s| Color::try_from(s.to_string()).ok());
        complete &= color.is_some();
        color
    });
    complete.then_some(palette)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_round_trips_only_for_its_key() {
        let palette = extract::palette_from_seed(Color::from_rgb(0x3daee9), SchemeKind::TonalSpot, true, 0.0);
        let roles: BTreeMap<&str, String> = Role::ALL.iter().map(|&r| (r.name(), palette.get(r).to_hex())).collect();
        let text = serde_json::json!({ "key": "k1", "dark": true, "roles": roles }).to_string();
        assert_eq!(parse_cache(&text, "k1"), Some(palette));
        assert_eq!(parse_cache(&text, "k2"), None);
        assert_eq!(parse_cache("{\"key\":\"k1\",\"dark\":true,\"roles\":{}}", "k1"), None);
    }

    #[test]
    fn keys_follow_the_inputs() {
        let mut config = Config::default();
        config.theme.source = ThemeSource::Config;
        assert!(Request::from_config(&config).is_none());
        config.theme.source = ThemeSource::Seed;
        config.theme.seed = Some(Color::from_rgb(0x3daee9));
        let a = Request::from_config(&config).unwrap();
        config.theme.scheme = SchemeKind::Vibrant;
        let b = Request::from_config(&config).unwrap();
        assert_ne!(a.key, b.key);
        assert!(!a.volatile());
        config.theme.mode = ThemeMode::Auto;
        assert!(Request::from_config(&config).unwrap().volatile());
        let palette = Request::from_config(&config).unwrap().generate();
        assert!(palette.is_ok());
    }
}
