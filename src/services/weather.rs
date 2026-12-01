//! Weather from Open-Meteo (no API key), fetched with curl on a worker so no TLS stack lives
//! in the compositor. The last forecast is cached, so it shows right away after a restart.

use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{LoopHandle, RegistrationToken, channel};

use crate::config::{WeatherConfig, WeatherUnits};
use crate::state::{Oppas, State};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Current {
    pub temperature: f64,
    pub feels_like: f64,
    pub humidity: f64,
    pub wind: f64,
    pub code: u32,
    pub is_day: bool,
    pub uv: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hour {
    /// "2026-11-29".
    pub day: String,
    /// "14:00".
    pub time: String,
    pub temperature: f64,
    pub code: u32,
    pub rain: u32,
    pub is_day: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Day {
    /// "2026-11-29".
    pub date: String,
    pub code: u32,
    pub max: f64,
    pub min: f64,
    pub rain: u32,
    /// "07:12".
    pub sunrise: String,
    pub sunset: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WeatherState {
    pub place: String,
    pub imperial: bool,
    /// Unix seconds of the fetch.
    pub updated: u64,
    pub current: Current,
    /// The next hours, from now.
    pub hourly: Vec<Hour>,
    pub daily: Vec<Day>,
}

impl WeatherState {
    pub fn age(&self) -> Duration {
        Duration::from_secs(now_secs().saturating_sub(self.updated))
    }
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// What WMO weather codes look like: a description and a glyph (day, night).
pub fn describe(code: u32) -> (&'static str, &'static str, &'static str) {
    match code {
        0 => ("Clear", "\u{f0599}", "\u{f0594}"),
        1 => ("Mainly clear", "\u{f0599}", "\u{f0594}"),
        2 => ("Partly cloudy", "\u{f0595}", "\u{f0f31}"),
        3 => ("Overcast", "\u{f0590}", "\u{f0590}"),
        45 | 48 => ("Fog", "\u{f0591}", "\u{f0591}"),
        51..=55 => ("Drizzle", "\u{f0597}", "\u{f0597}"),
        56 | 57 => ("Freezing drizzle", "\u{f067f}", "\u{f067f}"),
        61 | 63 => ("Rain", "\u{f0597}", "\u{f0597}"),
        65 => ("Heavy rain", "\u{f0596}", "\u{f0596}"),
        66 | 67 => ("Freezing rain", "\u{f067f}", "\u{f067f}"),
        71..=77 => ("Snow", "\u{f0598}", "\u{f0598}"),
        80 | 81 => ("Showers", "\u{f0597}", "\u{f0597}"),
        82 => ("Heavy showers", "\u{f0596}", "\u{f0596}"),
        85 | 86 => ("Snow showers", "\u{f0598}", "\u{f0598}"),
        95 => ("Thunderstorm", "\u{f0593}", "\u{f0593}"),
        96 | 99 => ("Thunderstorm with hail", "\u{f067e}", "\u{f067e}"),
        _ => ("Unknown", "\u{f0590}", "\u{f0590}"),
    }
}

pub fn glyph(code: u32, is_day: bool) -> &'static str {
    let (_, day, night) = describe(code);
    if is_day { day } else { night }
}

fn url_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn fetch(url: &str) -> anyhow::Result<Value> {
    let output = Command::new("curl")
        .args(["-sf", "--max-time", "15", "--max-filesize", "2000000", "--proto", "=https", url])
        .output()
        .context("running curl")?;
    if !output.status.success() {
        bail!("couldn't reach Open-Meteo (curl exit {})", output.status.code().unwrap_or(-1));
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// A place → (display name, latitude, longitude). "Budapest, Hungary" looks up "Budapest" and
/// picks the result in Hungary (Open-Meteo matches the name only).
pub fn geocode(place: &str) -> anyhow::Result<(String, f64, f64)> {
    let (name, hint) = match place.split_once(',') {
        Some((name, hint)) => (name.trim(), Some(hint.trim().to_lowercase())),
        None => (place.trim(), None),
    };
    let json = fetch(&format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count=10&language=en&format=json",
        url_encode(name)
    ))?;
    pick_place(&json, hint.as_deref()).with_context(|| format!("no place called {place}"))
}

pub fn pick_place(json: &Value, hint: Option<&str>) -> Option<(String, f64, f64)> {
    let results = json.get("results")?.as_array()?;
    let matches = |r: &&Value| {
        let Some(hint) = hint else { return true };
        ["country", "admin1", "country_code"]
            .iter()
            .filter_map(|k| r.get(k).and_then(Value::as_str))
            .any(|v| v.to_lowercase() == hint)
    };
    let best = results.iter().find(matches).or(results.first())?;
    let name = best.get("name")?.as_str()?;
    let country = best.get("country").and_then(Value::as_str).unwrap_or("");
    let label = if country.is_empty() { name.to_string() } else { format!("{name}, {country}") };
    Some((label, best.get("latitude")?.as_f64()?, best.get("longitude")?.as_f64()?))
}

pub fn forecast(place: &str, lat: f64, lon: f64, units: WeatherUnits) -> anyhow::Result<WeatherState> {
    let imperial = units == WeatherUnits::Imperial;
    let mut url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}\
         &current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,weather_code,is_day,uv_index\
         &hourly=temperature_2m,weather_code,precipitation_probability,is_day\
         &daily=weather_code,temperature_2m_max,temperature_2m_min,sunrise,sunset,precipitation_probability_max\
         &timezone=auto&forecast_days=16"
    );
    if imperial {
        url.push_str("&temperature_unit=fahrenheit&wind_speed_unit=mph");
    }
    parse_forecast(&fetch(&url)?, place, imperial).context("unexpected forecast data")
}

pub fn parse_forecast(json: &Value, place: &str, imperial: bool) -> Option<WeatherState> {
    let current = json.get("current")?;
    let f = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let column = |section: &str, key: &str| -> Vec<Value> {
        json.get(section).and_then(|s| s.get(key)).and_then(Value::as_array).cloned().unwrap_or_default()
    };
    // Hours from the current one on (times are local, "2026-11-29T14:00").
    let now = current.get("time").and_then(Value::as_str).unwrap_or("");
    let now_hour = now.get(..13).unwrap_or(now);
    let times = column("hourly", "time");
    let start = times.iter().position(|t| t.as_str().is_some_and(|t| t.get(..13).unwrap_or(t) >= now_hour)).unwrap_or(0);
    let (temps, codes, rains, days) =
        (column("hourly", "temperature_2m"), column("hourly", "weather_code"), column("hourly", "precipitation_probability"), column("hourly", "is_day"));
    // Every hour there is (16 days of them).
    let hourly = (start..times.len())
        .map(|i| Hour {
            day: times[i].as_str().and_then(|t| t.get(..10)).unwrap_or("").to_string(),
            time: times[i].as_str().and_then(|t| t.get(11..16)).unwrap_or("").to_string(),
            temperature: temps.get(i).and_then(Value::as_f64).unwrap_or(0.0),
            code: codes.get(i).and_then(Value::as_u64).unwrap_or(0) as u32,
            rain: rains.get(i).and_then(Value::as_u64).unwrap_or(0) as u32,
            is_day: days.get(i).and_then(Value::as_u64).unwrap_or(1) == 1,
        })
        .collect();
    let dates = column("daily", "time");
    let (dcodes, maxs, mins, drain, rises, sets) = (
        column("daily", "weather_code"),
        column("daily", "temperature_2m_max"),
        column("daily", "temperature_2m_min"),
        column("daily", "precipitation_probability_max"),
        column("daily", "sunrise"),
        column("daily", "sunset"),
    );
    let clock = |v: Option<&Value>| v.and_then(Value::as_str).and_then(|t| t.get(11..16)).unwrap_or("").to_string();
    let daily = (0..dates.len())
        .map(|i| Day {
            date: dates[i].as_str().unwrap_or("").to_string(),
            code: dcodes.get(i).and_then(Value::as_u64).unwrap_or(0) as u32,
            max: maxs.get(i).and_then(Value::as_f64).unwrap_or(0.0),
            min: mins.get(i).and_then(Value::as_f64).unwrap_or(0.0),
            rain: drain.get(i).and_then(Value::as_u64).unwrap_or(0) as u32,
            sunrise: clock(rises.get(i)),
            sunset: clock(sets.get(i)),
        })
        .collect();
    Some(WeatherState {
        place: place.to_string(),
        imperial,
        updated: now_secs(),
        current: Current {
            temperature: f(current, "temperature_2m"),
            feels_like: f(current, "apparent_temperature"),
            humidity: f(current, "relative_humidity_2m"),
            wind: f(current, "wind_speed_10m"),
            code: current.get("weather_code").and_then(Value::as_u64).unwrap_or(0) as u32,
            is_day: current.get("is_day").and_then(Value::as_u64).unwrap_or(1) == 1,
            uv: f(current, "uv_index"),
        },
        hourly,
        daily,
    })
}

enum Job {
    Forecast { place: String, lat: f64, lon: f64, units: WeatherUnits },
    /// Looks the place up, then fetches its forecast.
    Locate { place: String, units: WeatherUnits },
}

enum Done {
    Forecast(Result<WeatherState, String>),
    Located { place: String, lat: f64, lon: f64 },
}

pub struct Weather {
    jobs: Option<mpsc::Sender<Job>>,
    timer: Option<RegistrationToken>,
    /// Fetches failed in a row (offline, often just after waking up): the next try comes
    /// sooner than `refresh_minutes`.
    failures: u32,
}

/// The first try again after a failed fetch; each failure after it doubles the wait, up to
/// `refresh_minutes`.
const RETRY: Duration = Duration::from_secs(30);

/// How long to wait after `failures` failed fetches in a row, with `every` between fetches.
fn retry_after(failures: u32, every: Duration) -> Duration {
    RETRY.saturating_mul(1 << failures.saturating_sub(1).min(16)).min(every)
}

fn cache_path() -> std::path::PathBuf {
    crate::paths::cache_dir().join("weather.json")
}

impl Weather {
    pub fn new(loop_handle: &LoopHandle<'static, State>) -> Weather {
        let (results, receiver) = channel::channel::<Done>();
        let inserted = loop_handle.insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg(done) = event {
                state.oppas.weather_done(done);
            }
        });
        let (jobs, queue) = mpsc::channel::<Job>();
        let spawned = std::thread::Builder::new().name("oppas-weather".into()).spawn(move || {
            crate::priority::background();
            while let Ok(job) = queue.recv() {
                let done = match job {
                    Job::Forecast { place, lat, lon, units } => Done::Forecast(forecast(&place, lat, lon, units).map_err(|e| format!("{e:#}"))),
                    Job::Locate { place, units } => match geocode(&place) {
                        Ok((name, lat, lon)) => {
                            let _ = results.send(Done::Located { place: name.clone(), lat, lon });
                            Done::Forecast(forecast(&name, lat, lon, units).map_err(|e| format!("{e:#}")))
                        }
                        Err(err) => Done::Forecast(Err(format!("{err:#}"))),
                    },
                };
                if let Done::Forecast(Ok(state)) = &done
                    && let Ok(json) = serde_json::to_string(state)
                {
                    let _ = std::fs::create_dir_all(crate::paths::cache_dir());
                    let _ = std::fs::write(cache_path(), json);
                }
                if results.send(done).is_err() {
                    break;
                }
            }
        });
        let ok = inserted.is_ok() && spawned.is_ok();
        Weather { jobs: ok.then_some(jobs), timer: None, failures: 0 }
    }

    /// The forecast from the last run, if it was for the same place.
    pub fn cached(config: &WeatherConfig) -> Option<WeatherState> {
        let state: WeatherState = serde_json::from_str(&std::fs::read_to_string(cache_path()).ok()?).ok()?;
        let place = config.location.as_deref().unwrap_or("");
        (state.place == place || state.place.starts_with(place.split(',').next().unwrap_or(place).trim())).then_some(state)
    }
}

impl Oppas {
    /// Fetches the forecast now and every `refresh_minutes` after (or looks the place up first).
    pub fn refresh_weather(&mut self) {
        let config = self.config.weather();
        if let Some(token) = self.weather.timer.take() {
            self.loop_handle.remove(token);
        }
        if !config.enabled || matches!(self.services.mode, crate::services::ServicesMode::Off | crate::services::ServicesMode::Fixture(_)) {
            return;
        }
        let job = match (&config.location, config.latitude, config.longitude) {
            (place, Some(lat), Some(lon)) => Job::Forecast { place: place.clone().unwrap_or_default(), lat, lon, units: config.units },
            (Some(place), _, _) => Job::Locate { place: place.clone(), units: config.units },
            (None, _, _) => return,
        };
        if let Some(jobs) = &self.weather.jobs
            && jobs.send(job).is_ok()
        {
            self.services_state.weather_fetching = true;
            self.refresh_panel();
        }
        self.weather_again_in(Duration::from_secs(config.refresh_minutes.max(5) * 60));
    }

    /// Fetches the forecast again in `delay` (instead of when it was due).
    fn weather_again_in(&mut self, delay: Duration) {
        if let Some(token) = self.weather.timer.take() {
            self.loop_handle.remove(token);
        }
        self.weather.timer = self
            .loop_handle
            .insert_source(Timer::from_duration(delay), |_, _, state| {
                state.oppas.weather.timer = None;
                state.oppas.refresh_weather();
                TimeoutAction::Drop
            })
            .ok();
    }

    /// Looks `place` up and saves it (with its coordinates) as the weather location.
    pub fn set_weather_place(&mut self, place: String) {
        let config = self.config.weather();
        if let Some(jobs) = &self.weather.jobs
            && jobs.send(Job::Locate { place, units: config.units }).is_ok()
        {
            self.services_state.weather_fetching = true;
            self.refresh_panel();
        }
    }

    fn weather_done(&mut self, done: Done) {
        match done {
            Done::Forecast(Ok(state)) => {
                self.services_state.weather = Some(state);
                self.services_state.weather_fetching = false;
                self.weather.failures = 0;
            }
            Done::Forecast(Err(err)) => {
                self.services_state.weather_fetching = false;
                // Probably offline for now (the network comes back a little after waking up):
                // try again soon rather than in `refresh_minutes`.
                self.weather.failures = self.weather.failures.saturating_add(1);
                let every = Duration::from_secs(self.config.weather().refresh_minutes.max(5) * 60);
                let delay = retry_after(self.weather.failures, every);
                tracing::warn!("weather: {err}; trying again in {} s", delay.as_secs());
                self.weather_again_in(delay);
                if self.oppmenu.panel.is_open() && self.oppmenu.panel.page == "weather" {
                    self.panel_error(format!("Weather: {err}"));
                }
            }
            Done::Located { place, lat, lon } => {
                use crate::config::edit::{ConfigEdit, EditValue};
                let config = self.config.weather();
                if config.location.as_deref() != Some(place.as_str()) || config.latitude != Some(lat) || config.longitude != Some(lon) {
                    self.edit_config(&[
                        ConfigEdit::set(&["plugins", "weather", "location"], EditValue::Str(place)),
                        ConfigEdit::set(&["plugins", "weather", "latitude"], EditValue::Float((lat * 1e5).round() / 1e5)),
                        ConfigEdit::set(&["plugins", "weather", "longitude"], EditValue::Float((lon * 1e5).round() / 1e5)),
                    ]);
                }
            }
        }
        self.refresh_menu();
        self.refresh_panel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_fetch_is_tried_again_soon_then_less_often() {
        let every = Duration::from_secs(30 * 60);
        let waits: Vec<u64> = (1..=8).map(|n| retry_after(n, every).as_secs()).collect();
        assert_eq!(waits, vec![30, 60, 120, 240, 480, 960, 1800, 1800]);
        // Never later than the fetch would have been due anyway.
        assert_eq!(retry_after(3, Duration::from_secs(5 * 60)).as_secs(), 120);
        assert_eq!(retry_after(u32::MAX, Duration::from_secs(5 * 60)).as_secs(), 300);
    }

    #[test]
    fn places_and_forecasts() {
        let places: Value = serde_json::from_str(
            r#"{"results":[{"name":"Budapest","latitude":44.3,"longitude":-82.0,"country":"United States","admin1":"Ohio"},
                           {"name":"Budapest","latitude":47.49835,"longitude":19.04045,"country":"Hungary","country_code":"HU"}]}"#,
        )
        .unwrap();
        assert_eq!(pick_place(&places, Some("hungary")), Some(("Budapest, Hungary".into(), 47.49835, 19.04045)));
        assert_eq!(pick_place(&places, None).unwrap().1, 44.3);
        assert_eq!(url_encode("São Paulo"), "S%C3%A3o+Paulo");

        let json: Value = serde_json::from_str(
            r#"{"current":{"time":"2026-11-29T14:15","temperature_2m":4.2,"apparent_temperature":1.1,"relative_humidity_2m":81,
                 "wind_speed_10m":12.5,"weather_code":3,"is_day":1,"uv_index":0.4},
                "hourly":{"time":["2026-11-29T13:00","2026-11-29T14:00","2026-11-29T15:00"],"temperature_2m":[4.0,4.2,3.9],
                  "weather_code":[2,3,61],"precipitation_probability":[5,10,60],"is_day":[1,1,0]},
                "daily":{"time":["2026-11-29","2026-11-30"],"weather_code":[3,61],"temperature_2m_max":[6.1,5.0],
                  "temperature_2m_min":[0.4,1.2],"sunrise":["2026-11-29T07:12","2026-11-30T07:13"],
                  "sunset":["2026-11-29T15:57","2026-11-30T15:56"],"precipitation_probability_max":[10,80]}}"#,
        )
        .unwrap();
        let state = parse_forecast(&json, "Budapest, Hungary", false).unwrap();
        assert_eq!((state.current.code, state.current.temperature), (3, 4.2));
        assert_eq!(state.hourly.len(), 2, "from the current hour on");
        assert_eq!((state.hourly[1].time.as_str(), state.hourly[1].rain, state.hourly[1].is_day), ("15:00", 60, false));
        assert_eq!((state.daily[0].sunrise.as_str(), state.daily[1].rain), ("07:12", 80));
        assert_eq!(describe(95).0, "Thunderstorm");
    }
}
