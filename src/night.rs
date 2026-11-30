//! Night light: a warmer white point (less blue) after sunset or between two times of day, set
//! through the monitors' gamma tables.
//!
//! The schedule is worked out here, from `[night]` and where the sun is; the runtime part
//! (`State::night_tick`) turns it into a ramp per monitor. A gamma client (noctalia's night
//! light) wins on a monitor while it holds it; ours comes back when it lets go.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDate, TimeZone, Utc};
use smithay::output::Output;
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use tracing::warn;

use crate::config::{NIGHT_MAX_K, NightConfig, NightSchedule};
use crate::state::{Lebedia, State};

/// Daylight: the gamma tables as they come.
pub const DAYLIGHT_K: u32 = NIGHT_MAX_K;

// ---------------------------------------------------------------- the sun

/// Sunrise and sunset on a day, or neither.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SunDay {
    Normal { rise: DateTime<Utc>, set: DateTime<Utc> },
    /// The sun doesn't set.
    PolarDay,
    /// The sun doesn't rise.
    PolarNight,
}

/// Sunrise and sunset on `date` at `lat`, `lon` (degrees, east positive): the sunrise equation
/// (NOAA's simplified form), within a minute or two away from the poles.
pub fn sun_day(date: NaiveDate, lat: f64, lon: f64) -> SunDay {
    let rad = f64::to_radians;
    // Julian date at noon UTC on `date`, as days since J2000.
    let unix_days = date.signed_duration_since(NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()).num_days() as f64;
    let n = unix_days + 2_440_588.0 - 2_451_545.0;
    let mean_noon = n - lon / 360.0 + 0.0008;
    let anomaly = (357.5291 + 0.985_600_28 * mean_noon).rem_euclid(360.0);
    let center = 1.9148 * rad(anomaly).sin() + 0.02 * rad(2.0 * anomaly).sin() + 0.0003 * rad(3.0 * anomaly).sin();
    let ecliptic = (anomaly + center + 180.0 + 102.9372).rem_euclid(360.0);
    let transit = 2_451_545.0 + mean_noon + 0.0053 * rad(anomaly).sin() - 0.0069 * rad(2.0 * ecliptic).sin();
    let declination = (rad(ecliptic).sin() * rad(23.4397).sin()).asin();
    let cos_hour = (rad(-0.833).sin() - rad(lat).sin() * declination.sin()) / (rad(lat).cos() * declination.cos());
    if cos_hour > 1.0 {
        return SunDay::PolarNight;
    }
    if cos_hour < -1.0 {
        return SunDay::PolarDay;
    }
    let hour = cos_hour.acos().to_degrees() / 360.0;
    let at = |julian: f64| {
        let millis = ((julian - 2_440_587.5) * 86_400_000.0).round() as i64;
        DateTime::from_timestamp_millis(millis).unwrap_or_default()
    };
    SunDay::Normal { rise: at(transit - hour), set: at(transit + hour) }
}

// ---------------------------------------------------------------- colour

/// The white point at `kelvin` as red, green and blue factors: a fit of the blackbody curve
/// (Tanner Helland's), scaled so that daylight (6500 K) is white.
pub fn kelvin_rgb(kelvin: u32) -> [f64; 3] {
    fn raw(kelvin: f64) -> [f64; 3] {
        let t = kelvin / 100.0;
        let r = if t <= 66.0 { 255.0 } else { 329.698_727_446 * (t - 60.0).powf(-0.133_204_759_2) };
        let g = if t <= 66.0 {
            99.470_802_586_1 * t.ln() - 161.119_568_166_1
        } else {
            288.122_169_528_3 * (t - 60.0).powf(-0.075_514_849_2)
        };
        let b = if t >= 66.0 {
            255.0
        } else if t <= 19.0 {
            0.0
        } else {
            138.517_731_223_1 * (t - 10.0).ln() - 305.044_792_730_7
        };
        [r, g, b]
    }
    let white = raw(f64::from(DAYLIGHT_K));
    let color = raw(f64::from(kelvin.clamp(1000, DAYLIGHT_K)));
    std::array::from_fn(|i| (color[i] / white[i]).clamp(0.0, 1.0))
}

/// A gamma table of `size` entries per channel (red, then green, then blue), scaled by `rgb`.
pub fn ramp(size: usize, rgb: [f64; 3]) -> Vec<u16> {
    let last = (size.max(2) - 1) as f64;
    rgb.iter()
        .flat_map(|factor| (0..size).map(move |i| (i as f64 / last * 65535.0 * factor).round() as u16))
        .collect()
}

/// Between daylight and `night` by `amount` (0 to 1), evenly in mireds, the way a change of
/// white point looks even.
fn blend(night: u32, amount: f64) -> u32 {
    let day = 1e6 / f64::from(DAYLIGHT_K);
    let warm = 1e6 / f64::from(night.max(1));
    (1e6 / (day + (warm - day) * amount.clamp(0.0, 1.0))).round() as u32
}

// ---------------------------------------------------------------- the schedule

/// Night light switched on or off by hand, until the schedule next changes (or for good).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Override {
    pub on: bool,
    pub until: Option<DateTime<Local>>,
}

/// What decides tonight's night.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Off,
    Always,
    Times,
    Sun,
    /// `sun`, but no place is known: the times stand in.
    SunWithoutPlace,
}

/// Night light now.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// Warmer than daylight now.
    pub active: bool,
    /// The temperature now (daylight when not active).
    pub temperature: u32,
    /// What the schedule alone says now (without an override).
    pub scheduled: bool,
    /// The night under way, or the next one.
    pub window: Option<(DateTime<Local>, DateTime<Local>)>,
    /// When the schedule next turns night light on or off.
    pub next_change: Option<DateTime<Local>>,
    /// Warming up or cooling down.
    pub fading: bool,
    pub source: Source,
    /// The override, while it lasts.
    pub manual: Option<Override>,
}

fn local_at(date: NaiveDate, minutes: u32) -> Option<DateTime<Local>> {
    let naive = date.and_hms_opt(minutes / 60 % 24, minutes % 60, 0)?;
    // A time skipped by a clock change falls an hour later; a repeated one, the first time.
    Local.from_local_datetime(&naive).earliest().or_else(|| Local.from_local_datetime(&(naive + chrono::Duration::hours(1))).earliest())
}

fn midnight(date: NaiveDate) -> Option<DateTime<Local>> {
    local_at(date, 0)
}

/// The night that starts on `date` (sunset, or the start time) and its end.
fn night_of(date: NaiveDate, config: &NightConfig, sun: Option<(f64, f64)>) -> Option<(DateTime<Local>, DateTime<Local>)> {
    let next = date.succ_opt()?;
    match sun {
        Some((lat, lon)) => match sun_day(date, lat, lon) {
            SunDay::PolarDay => None,
            SunDay::PolarNight => Some((midnight(date)?, midnight(next)?)),
            SunDay::Normal { set, .. } => {
                let end = match sun_day(next, lat, lon) {
                    SunDay::Normal { rise, .. } => rise.with_timezone(&Local),
                    SunDay::PolarNight => midnight(next.succ_opt()?)?,
                    SunDay::PolarDay => midnight(next)?,
                };
                Some((set.with_timezone(&Local), end))
            }
        },
        None => {
            let (start, end) = config.times();
            let start_at = local_at(date, start)?;
            let end_at = local_at(if end > start { date } else { next }, end)?;
            (end_at > start_at).then_some((start_at, end_at))
        }
    }
}

/// The nights around `now`, overlapping ones joined.
fn nights(now: DateTime<Local>, config: &NightConfig, sun: Option<(f64, f64)>) -> Vec<(DateTime<Local>, DateTime<Local>)> {
    let today = now.date_naive();
    let mut nights: Vec<_> = (-2..=2)
        .filter_map(|d| today.checked_add_signed(chrono::Duration::days(d)))
        .filter_map(|date| night_of(date, config, sun))
        .collect();
    nights.sort_by_key(|n| n.0);
    let mut joined: Vec<(DateTime<Local>, DateTime<Local>)> = Vec::new();
    for night in nights {
        match joined.last_mut() {
            Some(last) if night.0 <= last.1 => last.1 = last.1.max(night.1),
            _ => joined.push(night),
        }
    }
    joined
}

/// Night light at `now`: `[night]`, where the sun is followed from, and an override.
pub fn plan(config: &NightConfig, place: Option<(f64, f64)>, now: DateTime<Local>, manual: Option<Override>) -> Plan {
    let night_k = config.temperature();
    let manual = manual.filter(|o| o.until.is_none_or(|until| now < until));
    let (source, sun) = match config.schedule {
        NightSchedule::Off => (Source::Off, None),
        NightSchedule::Always => (Source::Always, None),
        NightSchedule::Times => (Source::Times, None),
        NightSchedule::Sun if place.is_some() => (Source::Sun, place),
        NightSchedule::Sun => (Source::SunWithoutPlace, None),
    };
    let mut plan = Plan {
        active: false,
        temperature: DAYLIGHT_K,
        scheduled: false,
        window: None,
        next_change: None,
        fading: false,
        source,
        manual,
    };
    match source {
        Source::Off => {}
        Source::Always => {
            plan.scheduled = true;
            plan.temperature = night_k;
        }
        Source::Times | Source::Sun | Source::SunWithoutPlace => {
            let nights = nights(now, config, sun);
            let current = nights.iter().find(|(start, end)| *start <= now && now < *end).copied();
            plan.window = current.or_else(|| nights.iter().find(|(start, _)| *start > now).copied());
            plan.next_change = match (current, plan.window) {
                (Some((_, end)), _) => Some(end),
                (None, Some((start, _))) => Some(start),
                _ => None,
            };
            if let Some((start, end)) = current {
                plan.scheduled = true;
                let fade = f64::from(config.fade_minutes()) * 60.0;
                let amount = if fade <= 0.0 {
                    1.0
                } else {
                    let since = (now - start).num_milliseconds() as f64 / 1000.0;
                    let left = (end - now).num_milliseconds() as f64 / 1000.0;
                    (since.min(left) / fade).min(1.0)
                };
                plan.fading = amount < 1.0;
                plan.temperature = blend(night_k, amount);
            }
        }
    }
    match manual {
        Some(o) => {
            plan.active = o.on;
            plan.fading = false;
            plan.temperature = if o.on { night_k } else { DAYLIGHT_K };
        }
        None => plan.active = plan.scheduled,
    }
    if !plan.active {
        plan.temperature = DAYLIGHT_K;
    }
    plan
}

// ---------------------------------------------------------------- at runtime

/// What night light does on one monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputNight {
    /// Its colours at this temperature (daylight: as they come).
    Applied(u32),
    /// Left out (`[[output]] night = false`).
    Excluded,
    /// No gamma table to change (nested, headless, or the driver has none).
    NoGamma,
    /// Another app (a gamma client) sets its colours.
    Client,
}

/// Night light's state between ticks.
#[derive(Default)]
pub struct NightState {
    pub manual: Option<Override>,
    /// A temperature shown on every monitor while the warmth slider is dragged.
    pub preview: Option<u32>,
    /// The temperature everything should be at now (from the last tick).
    pub target: Option<u32>,
    /// What was last set on each monitor (absent: its colours as they came).
    pub applied: HashMap<String, u32>,
    /// What night light does on each monitor, from the last tick.
    pub outputs: HashMap<String, OutputNight>,
    pub timer: Option<RegistrationToken>,
    /// The last plan's (active, temperature), to redraw the menu when they change.
    shown: Option<(bool, u32)>,
}

impl NightState {
    /// The schedule now, with this state's override.
    pub fn plan(&self, config: &crate::config::Config, now: DateTime<Local>) -> Plan {
        plan(&config.night, config.night_location(), now, self.manual)
    }
}

impl Lebedia {
    /// Looks at night light again now (after its config, an override, a monitor or a gamma client
    /// changed).
    pub fn rearm_night_timer(&mut self) {
        if let Some(token) = self.night.timer.take() {
            self.loop_handle.remove(token);
        }
        let inserted = self
            .loop_handle
            .insert_source(Timer::immediate(), |_, _, state| TimeoutAction::ToDuration(state.night_tick()));
        match inserted {
            Ok(token) => self.night.timer = Some(token),
            Err(err) => warn!("no night light timer: {err}"),
        }
    }

    /// Switches night light on or off by hand (`None`: the other way from now), until the
    /// schedule next changes; or back to the schedule.
    pub fn set_night(&mut self, on: Option<bool>, back_to_schedule: bool) {
        let now = Local::now();
        if back_to_schedule {
            self.night.manual = None;
        } else {
            let plan = self.night.plan(&self.config, now);
            let on = on.unwrap_or(!plan.active);
            // Overriding with what the schedule says anyway is going back to it.
            self.night.manual = (on != plan.scheduled).then_some(Override { on, until: plan.next_change });
        }
        self.rearm_night_timer();
    }
}

impl State {
    /// What night light should do on `output` now.
    pub fn night_for(&self, output: &Output) -> OutputNight {
        let lb = &self.lebedia;
        let name = output.name();
        if !lb.config.output_night(&name, &crate::backend::udev::output_description(output)) {
            OutputNight::Excluded
        } else if self.backend.gamma_size(output).is_none() {
            OutputNight::NoGamma
        } else if lb.gamma_state.has_client(&name) {
            OutputNight::Client
        } else {
            OutputNight::Applied(lb.night.target.unwrap_or(DAYLIGHT_K))
        }
    }

    /// Sets `output`'s gamma table: a client's ramp, else night light's, else as it came.
    /// `force` sets it even if nothing seems to have changed (the CRTC lost it, or a client's
    /// ramp is still on it).
    pub fn apply_gamma(&mut self, output: &Output, force: bool) {
        let name = output.name();
        let Some(size) = self.backend.gamma_size(output) else { return };
        if let Some(ramp) = self.lebedia.gamma_state.client_ramp(&name) {
            self.lebedia.night.applied.remove(&name);
            if force && let Err(err) = self.backend.set_gamma(output, Some(&ramp)) {
                warn!("re-applying gamma on {name} failed: {err:#}");
            }
            return;
        }
        if self.lebedia.gamma_state.has_client(&name) {
            // A client holds it without a ramp yet: it's still as it came.
            self.lebedia.night.applied.remove(&name);
            return;
        }
        let wanted = match self.night_for(output) {
            OutputNight::Applied(k) if k < DAYLIGHT_K => Some(k),
            _ => None,
        };
        let had = self.lebedia.night.applied.get(&name).copied();
        if !force && wanted == had {
            return;
        }
        let result = match wanted {
            Some(k) => self.backend.set_gamma(output, Some(&ramp(size as usize, kelvin_rgb(k)))),
            None => self.backend.set_gamma(output, None),
        };
        match result {
            Ok(()) => match wanted {
                Some(k) => {
                    self.lebedia.night.applied.insert(name, k);
                }
                None => {
                    self.lebedia.night.applied.remove(&name);
                }
            },
            Err(err) => warn!("night light on {name}: {err:#}"),
        }
    }

    /// Brings every monitor to where night light should be now; returns when to look again.
    pub fn night_tick(&mut self) -> Duration {
        let now = Local::now();
        let lb = &mut self.lebedia;
        if lb.night.manual.is_some_and(|o| o.until.is_some_and(|until| now >= until)) {
            lb.night.manual = None;
        }
        let plan = lb.night.plan(&lb.config, now);
        // In steps of 10 K: a fade doesn't touch the gamma tables for changes nobody sees.
        let target = lb.night.preview.unwrap_or(plan.temperature).div_ceil(10) * 10;
        lb.night.target = Some(target.min(DAYLIGHT_K));

        let outputs: Vec<Output> = lb.outputs.iter().map(|o| o.output.clone()).collect();
        let mut statuses = HashMap::new();
        for output in &outputs {
            self.apply_gamma(output, false);
            statuses.insert(output.name(), self.night_for(output));
        }
        let lb = &mut self.lebedia;
        lb.night.applied.retain(|name, _| statuses.contains_key(name));
        let shown = (plan.active, target);
        let changed = lb.night.outputs != statuses || lb.night.shown != Some(shown);
        lb.night.outputs = statuses;
        lb.night.shown = Some(shown);
        // Monitors and touchscreens coming and going re-arm this too.
        if lb.refresh_monitors_cx() || changed {
            lb.refresh_menu();
            lb.refresh_panel();
        }

        if lb.night.preview.is_some() || plan.fading {
            return Duration::from_secs(5);
        }
        // At the next change, but at least once a minute: timers stand still while the
        // machine sleeps, and the clock may be changed.
        let until = plan.next_change.map_or(Duration::from_secs(60), |at| (at - now).to_std().unwrap_or_default());
        until.clamp(Duration::from_millis(500), Duration::from_secs(60))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Timelike;

    fn utc_minutes(at: DateTime<Utc>) -> i64 {
        i64::from(at.hour() * 60 + at.minute())
    }

    fn near(at: DateTime<Utc>, hh: i64, mm: i64) -> bool {
        (utc_minutes(at) - (hh * 60 + mm)).abs() <= 4
    }

    #[test]
    fn sunrise_and_sunset() {
        // Greenwich at the March equinox: about 06:02 and 18:13 UTC.
        let SunDay::Normal { rise, set } = sun_day(NaiveDate::from_ymd_opt(2024, 3, 20).unwrap(), 51.4769, 0.0) else {
            panic!("no sunrise in Greenwich")
        };
        assert!(near(rise, 6, 2) && near(set, 18, 13), "{rise} {set}");
        // Budapest at midsummer: 04:46 and 20:44 CEST, two hours ahead of UTC.
        let SunDay::Normal { rise, set } = sun_day(NaiveDate::from_ymd_opt(2024, 6, 21).unwrap(), 47.4979, 19.0402) else {
            panic!("no sunrise in Budapest")
        };
        assert!(near(rise, 2, 46) && near(set, 18, 44), "{rise} {set}");
        assert!(rise.date_naive() == NaiveDate::from_ymd_opt(2024, 6, 21).unwrap());
        // Tromsø: midnight sun and polar night.
        assert_eq!(sun_day(NaiveDate::from_ymd_opt(2024, 6, 21).unwrap(), 69.65, 18.96), SunDay::PolarDay);
        assert_eq!(sun_day(NaiveDate::from_ymd_opt(2024, 12, 21).unwrap(), 69.65, 18.96), SunDay::PolarNight);
    }

    #[test]
    fn white_points() {
        assert_eq!(kelvin_rgb(6500), [1.0, 1.0, 1.0]);
        let warm = kelvin_rgb(3500);
        let warmer = kelvin_rgb(2000);
        assert_eq!(warm[0], 1.0);
        assert!(warm[2] < warm[1] && warm[1] < 1.0, "{warm:?}");
        assert!(warmer[2] < warm[2] && warmer[1] < warm[1], "{warmer:?}");
        let table = ramp(256, warm);
        assert_eq!(table.len(), 768);
        assert_eq!((table[0], table[255]), (0, 65535));
        assert!(table[767] < 65535 && table[767] > 0);
        assert_eq!(blend(3500, 0.0), 6500);
        assert_eq!(blend(3500, 1.0), 3500);
        let half = blend(3500, 0.5);
        assert!(half > 4000 && half < 5000, "{half}");
    }

    fn at(hh: u32, mm: u32) -> DateTime<Local> {
        local_at(NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(), hh * 60 + mm).unwrap()
    }

    fn times(start: &str, end: &str, fade: u32) -> NightConfig {
        NightConfig { schedule: NightSchedule::Times, start: start.into(), end: end.into(), fade, ..NightConfig::default() }
    }

    #[test]
    fn times_across_midnight() {
        let config = times("20:00", "07:00", 30);
        let day = plan(&config, None, at(12, 0), None);
        assert!(!day.active && day.temperature == DAYLIGHT_K);
        assert_eq!(day.next_change, Some(at(20, 0)));
        // Warming up: halfway at 20:15, there at 20:30.
        let warming = plan(&config, None, at(20, 15), None);
        assert!(warming.active && warming.fading);
        assert!(warming.temperature > 3500 && warming.temperature < 6500);
        let night = plan(&config, None, at(23, 0), None);
        assert!(night.active && !night.fading && night.temperature == 3500);
        let tomorrow = NaiveDate::from_ymd_opt(2026, 1, 16).unwrap();
        assert_eq!(night.next_change, local_at(tomorrow, 7 * 60));
        // After midnight it's still last night's, cooling down before 07:00.
        let early = plan(&config, None, at(6, 50), None);
        assert!(early.active && early.fading && early.next_change == Some(at(7, 0)));
        assert!(!plan(&config, None, at(7, 0), None).active);
        // Without a fade it's all at once.
        let sharp = plan(&times("20:00", "07:00", 0), None, at(20, 0), None);
        assert!(sharp.active && sharp.temperature == 3500);
        // Within a day.
        let siesta = times("13:00", "15:00", 0);
        assert!(plan(&siesta, None, at(14, 0), None).active && !plan(&siesta, None, at(16, 0), None).active);
    }

    #[test]
    fn overrides_last_until_the_schedule_changes() {
        let config = times("20:00", "07:00", 0);
        let manual = Some(Override { on: true, until: Some(at(20, 0)) });
        let on = plan(&config, None, at(15, 0), manual);
        assert!(on.active && !on.scheduled && on.temperature == 3500 && on.manual.is_some());
        // Past its end the schedule is back (and agrees anyway).
        let later = plan(&config, None, at(20, 30), manual);
        assert!(later.active && later.manual.is_none());
        let off = plan(&config, None, at(22, 0), Some(Override { on: false, until: None }));
        assert!(!off.active && off.scheduled && off.temperature == DAYLIGHT_K);
        // Off by schedule, on by hand for good.
        let manual_only = NightConfig::default();
        assert!(plan(&manual_only, None, at(12, 0), Some(Override { on: true, until: None })).active);
        assert!(!plan(&manual_only, None, at(23, 0), None).active);
        let always = NightConfig { schedule: NightSchedule::Always, ..NightConfig::default() };
        assert!(plan(&always, None, at(12, 0), None).active);
    }

    #[test]
    fn following_the_sun() {
        let config = NightConfig { schedule: NightSchedule::Sun, fade: 0, ..NightConfig::default() };
        // Without a place, the times stand in.
        let fallback = plan(&config, None, at(21, 0), None);
        assert_eq!(fallback.source, Source::SunWithoutPlace);
        assert!(fallback.active);
        // Midday in Budapest is day, midnight is night, whatever the local zone.
        let budapest = Some((47.4979, 19.0402));
        let noon = Utc.with_ymd_and_hms(2026, 1, 15, 11, 0, 0).unwrap().with_timezone(&Local);
        let midnight = Utc.with_ymd_and_hms(2026, 1, 15, 23, 0, 0).unwrap().with_timezone(&Local);
        assert!(!plan(&config, budapest, noon, None).active);
        let night = plan(&config, budapest, midnight, None);
        assert!(night.active && night.source == Source::Sun);
        let (start, end) = night.window.unwrap();
        assert!(start < midnight && midnight < end && end - start > chrono::Duration::hours(12));
        // Tromsø in December: night all day.
        let tromso = Some((69.65, 18.96));
        let dec = Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap().with_timezone(&Local);
        assert!(plan(&config, tromso, dec, None).active);
        let june = Utc.with_ymd_and_hms(2026, 6, 20, 23, 0, 0).unwrap().with_timezone(&Local);
        assert!(!plan(&config, tromso, june, None).active);
    }
}
