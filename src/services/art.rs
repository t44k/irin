//! Album art from the web, fetched with curl on a worker into `~/.cache/oppas/art` (players
//! like Spotify give http URLs; local ones give file:// paths, which need nothing).

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;

use smithay::reexports::calloop::{LoopHandle, channel};

use crate::state::State;

pub struct ArtCache {
    requests: Option<mpsc::Sender<(String, PathBuf)>>,
    /// URLs with their downloaded file, and those being fetched or that failed.
    ready: HashMap<String, PathBuf>,
    asked: HashSet<String>,
}

fn file_for(url: &str) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    crate::paths::cache_dir().join("art").join(format!("{:016x}", hasher.finish()))
}

impl ArtCache {
    pub fn new(loop_handle: &LoopHandle<'static, State>) -> ArtCache {
        let (results, receiver) = channel::channel::<(String, PathBuf)>();
        let inserted = loop_handle.insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg((url, path)) = event {
                state.oppas.art.ready.insert(url, path);
                state.oppas.refresh_panel();
                // The menu island's media row shows it too.
                state.oppas.queue_redraw_all();
            }
        });
        let (requests, queue) = mpsc::channel::<(String, PathBuf)>();
        let spawned = std::thread::Builder::new().name("oppas-art".into()).spawn(move || {
            crate::priority::background();
            while let Ok((url, path)) = queue.recv() {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let tmp = path.with_extension("part");
                let ok = Command::new("curl")
                    .args(["-sfL", "--max-time", "10", "--max-filesize", "5000000", "--proto", "=http,https", "-o"])
                    .arg(&tmp)
                    .arg(&url)
                    .status()
                    .is_ok_and(|s| s.success())
                    && std::fs::rename(&tmp, &path).is_ok();
                if ok && results.send((url, path)).is_err() {
                    break;
                }
            }
        });
        let ok = inserted.is_ok() && spawned.is_ok();
        ArtCache { requests: ok.then_some(requests), ready: HashMap::new(), asked: HashSet::new() }
    }

    /// The local file for an http(s) URL once it's downloaded; asks for it the first time.
    pub fn get(&mut self, url: &str) -> Option<PathBuf> {
        if let Some(path) = self.ready.get(url) {
            return Some(path.clone());
        }
        let path = file_for(url);
        if path.is_file() {
            self.ready.insert(url.to_string(), path.clone());
            return Some(path);
        }
        if self.asked.insert(url.to_string())
            && let Some(requests) = &self.requests
        {
            let _ = requests.send((url.to_string(), path));
        }
        None
    }
}

/// A `file://` URL's path (percent-decoded).
pub fn file_url_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = rest.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_urls() {
        assert_eq!(super::file_url_path("file:///tmp/a%20b.png").as_deref(), Some("/tmp/a b.png"));
        assert_eq!(super::file_url_path("https://x/y.png"), None);
    }
}
