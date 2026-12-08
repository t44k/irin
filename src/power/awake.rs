//! What keeps the session awake besides keep-awake: media and calls.
//!
//! - Apps ask: over Wayland's idle-inhibit (video), or over D-Bus as Chromium, Electron apps and
//!   Firefox do (`org.freedesktop.ScreenSaver` for a video playing, `PowerManagement` for audio
//!   and calls, "WebRTC has active PeerConnections"), which irin serves.
//! - PipeWire shows the rest when a stage comes due: the camera in use, an app recording the
//!   microphone (a call), an app playing sound.
//!
//! Video (a video playing, a video call) keeps the screen on: no lock, no screen-off, no sleep.
//! Audio and calls keep only the machine up: the screen locks and goes off as ever. A call is a
//! video call when the camera is in use or the calling app's window shows moving video. None of
//! it takes a logind inhibitor: closing the lid sleeps as ever.
//!
//! The same knowledge keeps pictures live: windows of apps showing video or in a call get a
//! frame callback every refresh wherever they are (`media_pids`), so a call on a board that isn't
//! up moves in its rail preview as a video does.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::services::inhibit::Inhibition;
use crate::state::Irin;
use crate::wm::WindowId;

/// Why the session is kept awake, weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HoldKind {
    Audio,
    Call,
    Video,
    VideoCall,
}

impl HoldKind {
    /// Video keeps the screen on; audio and calls only the machine.
    pub fn holds_display(self) -> bool {
        matches!(self, HoldKind::Video | HoldKind::VideoCall)
    }

    pub fn label(self) -> &'static str {
        match self {
            HoldKind::Audio => "audio playing",
            HoldKind::Call => "a call",
            HoldKind::Video => "a video playing",
            HoldKind::VideoCall => "a video call",
        }
    }

    /// The menu island's icon for it.
    pub fn glyph(self) -> &'static str {
        match self {
            HoldKind::Audio => "\u{f075a}",
            HoldKind::Call => "\u{f03f6}",
            HoldKind::Video => "\u{f0ecf}",
            HoldKind::VideoCall => "\u{f0567}",
        }
    }
}

/// What keeps the session awake, and whose doing it is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Hold {
    pub kind: HoldKind,
    /// The app, as it named itself (or its window's app id).
    pub app: String,
}

impl Hold {
    /// "Kept awake: a video call in Chromium".
    pub fn describe(&self) -> String {
        if self.app.is_empty() { format!("Kept awake: {}", self.kind.label()) } else { format!("Kept awake: {} in {}", self.kind.label(), self.app) }
    }
}

/// What an app asked for over D-Bus: the screensaver's inhibition is for video; the power
/// manager's is a call when it says so (Chromium's "WebRTC has active PeerConnections"), else
/// audio.
pub fn request_kind(display: bool, reason: &str) -> HoldKind {
    let reason = reason.to_ascii_lowercase();
    if display {
        HoldKind::Video
    } else if ["webrtc", "call", "meeting", "conference"].iter().any(|w| reason.contains(w)) {
        HoldKind::Call
    } else {
        HoldKind::Audio
    }
}

/// An app's request, as the classification sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub kind: HoldKind,
    pub app: String,
    pub pid: Option<u32>,
}

/// What PipeWire shows apps doing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Activity {
    /// A camera in use: the app using it (or the camera's name).
    pub camera: Option<String>,
    /// Apps recording the microphone, with their processes.
    pub recording: Vec<(String, Option<u32>)>,
    /// Apps playing sound, with their processes.
    pub playing: Vec<(String, Option<u32>)>,
}

/// Apps that record or play all the time without anyone listening: level meters, effects.
const ALWAYS_ON: [&str; 6] = ["pavucontrol", "pulseaudio volume control", "easyeffects", "cava", "noctalia", "quickshell"];

/// The activity in `pw-dump`'s JSON: cameras and apps' recording and playing streams that are
/// running. Screencasts aren't cameras; level meters and sink monitors don't record.
pub fn parse_activity(json: &str) -> Activity {
    let Ok(serde_json::Value::Array(objects)) = serde_json::from_str::<serde_json::Value>(json) else {
        return Activity::default();
    };
    let mut activity = Activity::default();
    let mut camera_users = Vec::new();
    for object in &objects {
        if object["type"] != "PipeWire:Interface:Node" {
            continue;
        }
        let info = &object["info"];
        if info["state"] != "running" {
            continue;
        }
        let props = &info["props"];
        let text = |key: &str| props[key].as_str().unwrap_or_default().to_string();
        let flag = |key: &str| props[key].as_bool() == Some(true) || props[key].as_str() == Some("true");
        let app = {
            let name = text("application.name");
            if name.is_empty() { text("node.name") } else { name }
        };
        let pid = props["application.process.id"].as_u64().map(|p| p as u32).or_else(|| text("application.process.id").parse().ok());
        let ignored = || {
            let lower = app.to_ascii_lowercase();
            ALWAYS_ON.iter().any(|a| lower.contains(a)) || text("media.name").to_ascii_lowercase().contains("peak detect")
        };
        match props["media.class"].as_str().unwrap_or_default() {
            "Video/Source" => {
                let api = text("device.api");
                let name = text("node.name");
                if api == "libcamera" || api == "v4l2" || name.starts_with("libcamera_") || name.starts_with("v4l2_") {
                    let description = text("node.description");
                    activity.camera = Some(if description.is_empty() { "the camera".into() } else { description });
                }
            }
            "Stream/Input/Video" if !app.is_empty() => camera_users.push(app.clone()),
            "Stream/Input/Audio" if !flag("stream.monitor") && !flag("stream.capture.sink") && !ignored() => {
                activity.recording.push((app.clone(), pid));
            }
            "Stream/Output/Audio" if !ignored() => {
                let role = text("media.role").to_ascii_lowercase();
                if role != "notification" && role != "event" {
                    activity.playing.push((app.clone(), pid));
                }
            }
            _ => {}
        }
    }
    // The camera's user, if a stream says who (a screencast's reader isn't one: no camera).
    if activity.camera.is_some()
        && let Some(user) = camera_users.into_iter().next()
    {
        activity.camera = Some(user);
    }
    activity
}

/// The strongest hold: apps' requests (and Wayland idle inhibitors, as video, by `inhibitor`'s
/// app), then what PipeWire showed. A call (asked for, or an app recording) is a video call
/// while the camera is in use or `moving(pid)` says its app shows moving video; the camera in
/// use on its own is one too.
pub fn strongest(
    requests: &[Request],
    inhibitor: Option<&str>,
    activity: Option<&Activity>,
    moving: &dyn Fn(Option<u32>) -> bool,
) -> Option<Hold> {
    let camera = activity.and_then(|a| a.camera.clone());
    let mut holds: Vec<Hold> = Vec::new();
    let call = |app: &str, pid: Option<u32>| {
        let video = camera.is_some() || moving(pid);
        Hold { kind: if video { HoldKind::VideoCall } else { HoldKind::Call }, app: app.to_string() }
    };
    for request in requests {
        holds.push(match request.kind {
            HoldKind::Call => call(&request.app, request.pid),
            kind => Hold { kind, app: request.app.clone() },
        });
    }
    if let Some(app) = inhibitor {
        holds.push(Hold { kind: HoldKind::Video, app: app.to_string() });
    }
    if let Some(activity) = activity {
        for (app, pid) in &activity.recording {
            holds.push(call(app, *pid));
        }
        for (app, _) in &activity.playing {
            holds.push(Hold { kind: HoldKind::Audio, app: app.clone() });
        }
    }
    if let Some(camera) = camera {
        holds.push(Hold { kind: HoldKind::VideoCall, app: camera });
    }
    // The strongest kind; among equals the first (apps' requests name themselves best).
    let best = holds.iter().map(|h| h.kind).max()?;
    holds.into_iter().find(|h| h.kind == best)
}

/// A window shows moving video at this many frames a second or more.
pub const MOVING_FPS: f64 = 8.0;
/// What PipeWire showed counts for this long (twice the looks while something holds, so a
/// hold doesn't drop out between them).
pub const ACTIVITY_FRESH: Duration = Duration::from_secs(30);
/// A stage waits at most this long for PipeWire's answer.
pub const ACTIVITY_WAIT: Duration = Duration::from_secs(3);
/// While something keeps the session awake, it's looked at again this often.
pub const HOLD_CHECK: Duration = Duration::from_secs(15);

/// The session's media and call holds (`Irin::awake`).
#[derive(Debug, Default)]
pub struct AwakeState {
    /// Apps' D-Bus requests, by cookie.
    pub requests: HashMap<u32, Inhibition>,
    /// What PipeWire showed last, and when.
    pub activity: Option<(Instant, Activity)>,
    /// A look at PipeWire on its way, since then.
    pub asked: Option<Instant>,
    /// The hold in force.
    pub hold: Option<Hold>,
    /// When something last kept the screen on, and when anything last kept the session awake:
    /// the stages count from then once it ends.
    pub display_held: Option<Instant>,
    pub sleep_held: Option<Instant>,
    /// Windows' commit counts at the last look, and their frames a second since.
    samples: HashMap<WindowId, (Instant, u64)>,
    rates: HashMap<WindowId, f64>,
    /// The process families (a process and its parents) of apps' video and call requests, and of
    /// what recorded the microphone at PipeWire's last look: worked out when those change, so
    /// /proc isn't read every frame.
    request_families: Vec<Vec<u32>>,
    recording_families: Vec<Vec<u32>>,
}

impl AwakeState {
    /// What PipeWire showed, while it's fresh.
    pub fn fresh_activity(&self) -> Option<&Activity> {
        self.activity.as_ref().filter(|(at, _)| at.elapsed() < ACTIVITY_FRESH).map(|(_, a)| a)
    }

    /// Whether the hold in force needs PipeWire to stay right: one it found, or a call (which
    /// the camera makes a video call).
    pub fn wants_activity(&self) -> bool {
        let Some(hold) = &self.hold else { return false };
        let requested = self.requests.values().any(|r| r.app == hold.app && request_kind(r.display, &r.reason) <= hold.kind);
        !requested || matches!(hold.kind, HoldKind::Call | HoldKind::VideoCall)
    }

    /// The families of processes showing video or in a call: apps' requests, and what records
    /// the microphone while PipeWire's look is fresh.
    pub fn media_families(&self) -> impl Iterator<Item = &Vec<u32>> {
        let recording: &[Vec<u32>] = if self.fresh_activity().is_some() { &self.recording_families } else { &[] };
        self.request_families.iter().chain(recording)
    }

    /// Works out `request_families` again (the requests changed).
    fn requests_changed(&mut self) {
        self.request_families = self
            .requests
            .values()
            .filter(|r| matches!(request_kind(r.display, &r.reason), HoldKind::Video | HoldKind::Call))
            .filter_map(|r| r.pid)
            .map(process_family)
            .collect();
    }
}

/// The processes whose windows count as showing media: the `playing` ones (MPRIS), in each of
/// `families` the nearest process with windows (the asking one, else its closest parent that has
/// some: a browser's helper process asks, its main process has the windows; the terminal that
/// started the browser doesn't count), and the `inhibiting` ones (a window holds an idle
/// inhibitor).
pub fn media_pids<'a>(
    playing: impl IntoIterator<Item = u32>,
    families: impl IntoIterator<Item = &'a Vec<u32>>,
    window_pids: &HashSet<u32>,
    inhibiting: impl IntoIterator<Item = u32>,
) -> HashSet<u32> {
    let mut pids: HashSet<u32> = playing.into_iter().chain(inhibiting).collect();
    pids.extend(families.into_iter().filter_map(|family| family.iter().copied().find(|pid| window_pids.contains(pid))));
    pids
}

/// A process and its parents (Chromium plays sound from a child of the process with the
/// windows).
fn process_family(pid: u32) -> Vec<u32> {
    let mut family = vec![pid];
    let mut current = pid;
    for _ in 0..4 {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{current}/stat")) else { break };
        // `pid (comm) state ppid …`: the name may hold spaces and parentheses.
        let Some(parent) = stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1)).and_then(|p| p.parse::<u32>().ok())
        else {
            break;
        };
        if parent <= 1 {
            break;
        }
        family.push(parent);
        current = parent;
    }
    family
}

impl Irin {
    /// An app asked to keep the screen on or the machine up.
    pub fn app_inhibited(&mut self, inhibition: Inhibition) {
        let media = self.media_pids();
        self.awake.requests.insert(inhibition.cookie, inhibition);
        self.awake.requests_changed();
        self.media_maybe_changed(media);
        self.refresh_awake();
        self.rearm_idle_timer();
    }

    /// It let go, or went away.
    pub fn app_uninhibited(&mut self, cookie: u32) {
        if self.awake.requests.remove(&cookie).is_some() {
            let media = self.media_pids();
            self.awake.requests_changed();
            self.media_maybe_changed(media);
            self.refresh_awake();
            self.rearm_idle_timer();
        }
    }

    /// PipeWire's answer came.
    pub fn activity_read(&mut self, activity: Activity) {
        let media = self.media_pids();
        self.awake.asked = None;
        self.awake.recording_families = activity.recording.iter().filter_map(|(_, pid)| *pid).map(process_family).collect();
        self.awake.activity = Some((Instant::now(), activity));
        self.media_maybe_changed(media);
        self.refresh_awake();
        self.rearm_idle_timer();
    }

    /// Asks PipeWire what apps do (once at a time).
    pub fn ask_activity(&mut self) {
        if self.awake.asked.is_some_and(|at| at.elapsed() < ACTIVITY_WAIT) {
            return;
        }
        self.awake.asked = Some(Instant::now());
        self.media_action(crate::config::action::MediaAction::Activity);
    }

    /// Works out the hold in force (the island shows it). Whatever held until now counts as
    /// having held until now: the stages count from its end.
    pub fn refresh_awake(&mut self) {
        let now = Instant::now();
        if let Some(previous) = &self.awake.hold {
            self.awake.sleep_held = Some(now);
            if previous.kind.holds_display() {
                self.awake.display_held = Some(now);
            }
        }
        self.sample_motion(now);
        let mut requests: Vec<&Inhibition> = self.awake.requests.values().collect();
        requests.sort_by_key(|r| r.cookie);
        let requests: Vec<Request> =
            requests.into_iter().map(|r| Request { kind: request_kind(r.display, &r.reason), app: r.app.clone(), pid: r.pid }).collect();
        // A Wayland idle inhibitor's app, by its window.
        let inhibitor = self.idle_inhibitors.iter().next().map(|surface| {
            self.window_for_surface(surface).and_then(|id| self.window(id)).map(|w| w.app_id.clone()).unwrap_or_default()
        });
        let activity = self.awake.fresh_activity().cloned();
        let hold = strongest(&requests, inhibitor.as_deref(), activity.as_ref(), &|pid| self.shows_moving_video(pid));
        if let Some(hold) = &hold {
            self.awake.sleep_held = Some(now);
            if hold.kind.holds_display() {
                self.awake.display_held = Some(now);
            }
        }
        if hold != self.awake.hold {
            match &hold {
                Some(hold) => tracing::info!("{}", hold.describe()),
                None => tracing::info!("nothing keeps the session awake any more"),
            }
            self.awake.hold = hold;
            self.refresh_menu();
        }
    }

    /// The processes whose windows get a frame callback every refresh wherever they are (out of
    /// sight, on a board that isn't up, in a hidden tab), so their pictures stay live: media
    /// players playing, apps showing video or in a call, windows holding an idle inhibitor.
    pub fn media_pids(&self) -> HashSet<u32> {
        let window_pids: HashSet<u32> = self.windows.iter().filter_map(|w| w.pid).collect();
        let inhibiting = self.idle_inhibitors.iter().filter_map(|surface| self.window(self.window_for_surface(surface)?)?.pid);
        media_pids(self.playing_pids(), self.awake.media_families(), &window_pids, inhibiting)
    }

    /// After something `media_pids` reads changed, from `before`: a window that just started
    /// showing media out of sight waits for a frame callback, and a redraw sends it.
    pub fn media_maybe_changed(&mut self, before: HashSet<u32>) {
        if self.media_pids() != before {
            self.queue_redraw_all();
        }
    }

    /// Notes each window's commits, for its frames a second.
    fn sample_motion(&mut self, now: Instant) {
        let awake = &mut self.awake;
        awake.samples.retain(|id, _| self.windows.iter().any(|w| w.id == *id));
        awake.rates.retain(|id, _| self.windows.iter().any(|w| w.id == *id));
        for window in &self.windows {
            match awake.samples.get(&window.id) {
                Some((at, _)) if now.duration_since(*at) < Duration::from_secs(2) => {}
                Some(&(at, commits)) => {
                    let seconds = now.duration_since(at).as_secs_f64();
                    awake.rates.insert(window.id, window.commits.saturating_sub(commits) as f64 / seconds);
                    awake.samples.insert(window.id, (now, window.commits));
                }
                None => {
                    awake.samples.insert(window.id, (now, window.commits));
                }
            }
        }
    }

    /// Whether a window of `pid`'s process (or one of its parents) is on a lit screen, drawn in
    /// full, and moving like video.
    fn shows_moving_video(&self, pid: Option<u32>) -> bool {
        let Some(pid) = pid else { return false };
        if self.is_locked() || !self.monitors_active {
            return false;
        }
        let family = process_family(pid);
        self.windows.iter().any(|w| {
            w.pid.is_some_and(|p| family.contains(&p))
                && self.awake.rates.get(&w.id).is_some_and(|fps| *fps >= MOVING_FPS)
                && self.placement(w.id).is_some_and(|p| matches!(p.visual, crate::layout::Visual::Live { .. }))
                && self.showing_output(w.workspace).is_some_and(|o| self.output_lit(&o))
        })
    }

    /// What `irin msg idle` reports.
    pub fn idle_snapshot(&self) -> serde_json::Value {
        use serde_json::json;
        let t = self.config.idle_timeouts();
        let secs = |d: Option<Duration>| d.map(|d| d.as_secs());
        // Processes whose windows get every frame wherever they are (media, calls).
        let mut live_pids: Vec<u32> = self.media_pids().into_iter().collect();
        live_pids.sort_unstable();
        json!({
            "idle_for": self.last_activity.elapsed().as_secs(),
            "timeouts": { "lock": secs(t.lock), "screen_off": secs(t.screen_off), "sleep": secs(t.sleep) },
            "keep_awake": self.keep_awake,
            "locked": self.is_locked(),
            "screens_on": self.monitors_active,
            "hold": self.awake.hold.as_ref().map(|h| json!({
                "kind": h.kind, "app": h.app, "screen": h.kind.holds_display(), "says": h.describe(),
            })),
            "requests": self.awake.requests.values().map(|r| json!({
                "app": r.app, "reason": r.reason, "screen": r.display, "pid": r.pid,
            })).collect::<Vec<_>>(),
            "idle_inhibitors": self.idle_inhibitors.len(),
            "live_pids": live_pids,
            "pipewire": self.awake.activity.as_ref().map(|(at, a)| json!({ "seconds_ago": at.elapsed().as_secs(), "seen": a })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_pids_take_the_nearest_process_with_windows() {
        // Windows: a browser (100), the terminal that started it (50), a video player (300).
        let windows: HashSet<u32> = [100, 50, 300].into();
        // The browser's helper (101) is in a call: its parent 100 has the windows, not the
        // terminal further up. A family without windows adds nothing.
        let call = vec![101, 100, 50];
        let lost = vec![900, 901];
        let pids = media_pids([300], [&call, &lost], &windows, []);
        assert_eq!(pids, [300, 100].into());
        // The asking process itself has windows: that's the one.
        let direct = vec![50, 1];
        assert_eq!(media_pids([], [&direct], &windows, []), [50].into());
        // A window holding an idle inhibitor counts too.
        assert_eq!(media_pids([], [], &windows, [300]), [300].into());
    }

    fn request(kind: HoldKind, app: &str, pid: u32) -> Request {
        Request { kind, app: app.into(), pid: Some(pid) }
    }

    #[test]
    fn requests_say_what_they_are() {
        assert_eq!(request_kind(true, "Playing video"), HoldKind::Video);
        assert_eq!(request_kind(false, "Playing audio"), HoldKind::Audio);
        assert_eq!(request_kind(false, "WebRTC has active PeerConnections"), HoldKind::Call);
        assert!(HoldKind::Video.holds_display() && HoldKind::VideoCall.holds_display());
        assert!(!HoldKind::Audio.holds_display() && !HoldKind::Call.holds_display());
    }

    #[test]
    fn a_call_is_a_video_call_with_the_camera_or_moving_video() {
        let still = |_: Option<u32>| false;
        let calls = [request(HoldKind::Call, "Chromium", 10)];
        assert_eq!(strongest(&calls, None, None, &still).map(|h| h.kind), Some(HoldKind::Call), "an audio call");
        let showing = |pid: Option<u32>| pid == Some(10);
        assert_eq!(strongest(&calls, None, None, &showing).map(|h| h.kind), Some(HoldKind::VideoCall), "others' video on screen");
        let camera = Activity { camera: Some("Chromium".into()), ..Activity::default() };
        let hold = strongest(&calls, None, Some(&camera), &still).unwrap();
        assert_eq!((hold.kind, hold.app.as_str()), (HoldKind::VideoCall, "Chromium"), "the camera on");
    }

    #[test]
    fn the_strongest_wins() {
        let still = |_: Option<u32>| false;
        let both = [request(HoldKind::Audio, "Spotify", 1), request(HoldKind::Video, "Firefox", 2)];
        assert_eq!(strongest(&both, None, None, &still), Some(Hold { kind: HoldKind::Video, app: "Firefox".into() }));
        assert_eq!(strongest(&[], Some("mpv"), None, &still).map(|h| h.kind), Some(HoldKind::Video), "an idle inhibitor");
        let music = Activity { playing: vec![("mpd".into(), Some(3))], ..Activity::default() };
        assert_eq!(strongest(&[], None, Some(&music), &still).map(|h| h.kind), Some(HoldKind::Audio));
        let meeting = Activity { recording: vec![("zoom".into(), Some(4))], ..music };
        assert_eq!(strongest(&[], None, Some(&meeting), &still).map(|h| h.kind), Some(HoldKind::Call));
        assert_eq!(strongest(&[], None, Some(&Activity::default()), &still), None);
        assert_eq!(
            Hold { kind: HoldKind::VideoCall, app: "Chromium".into() }.describe(),
            "Kept awake: a video call in Chromium"
        );
    }

    #[test]
    fn pipewire_shows_cameras_calls_and_sound() {
        let json = r#"[
            {"id": 1, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": {"media.class": "Video/Source", "device.api": "libcamera", "node.name": "libcamera_input.x", "node.description": "Built-in Front Camera"}}},
            {"id": 2, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": {"media.class": "Stream/Input/Video", "application.name": "Chromium"}}},
            {"id": 3, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": {"media.class": "Video/Source", "node.name": "xdpw_stream"}}},
            {"id": 4, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": {"media.class": "Stream/Input/Audio", "application.name": "Chromium", "application.process.id": 4242}}},
            {"id": 5, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": {"media.class": "Stream/Input/Audio", "application.name": "PulseAudio Volume Control", "media.name": "Peak detect"}}},
            {"id": 6, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": {"media.class": "Stream/Input/Audio", "application.name": "obs", "stream.capture.sink": "true"}}},
            {"id": 7, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": {"media.class": "Stream/Output/Audio", "application.name": "Chromium", "application.process.id": "4243"}}},
            {"id": 8, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": {"media.class": "Stream/Output/Audio", "application.name": "irin", "media.role": "Notification"}}},
            {"id": 9, "type": "PipeWire:Interface:Node", "info": {"state": "paused", "props": {"media.class": "Stream/Output/Audio", "application.name": "mpv"}}},
            {"id": 10, "type": "PipeWire:Interface:Node", "info": {"state": "suspended", "props": {"media.class": "Audio/Sink", "node.name": "speaker"}}}
        ]"#;
        let activity = parse_activity(json);
        assert_eq!(activity.camera.as_deref(), Some("Chromium"), "the camera, by its user");
        assert_eq!(activity.recording, vec![("Chromium".to_string(), Some(4242))], "no meters, no sink monitors");
        assert_eq!(activity.playing, vec![("Chromium".to_string(), Some(4243))], "no notification sounds, nothing paused");
        // A screencast running on its own isn't the camera.
        let cast = r#"[{"id": 3, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": {"media.class": "Video/Source", "node.name": "xdpw_stream"}}}]"#;
        assert_eq!(parse_activity(cast), Activity::default());
        assert_eq!(parse_activity("not json"), Activity::default());
    }
}
