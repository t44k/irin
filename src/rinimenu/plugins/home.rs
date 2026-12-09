//! The home page: who's logged in and the session buttons. The panel adds every plugin's
//! tiles, controls and cards under it.
//!
//! Suspend, reboot and shut down count down first (a ring fills on the button); pressing the
//! button again runs it at once, leaving the page cancels it.

use std::time::{Duration, Instant};

use crate::config::Action;
use crate::rinimenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetInput};
use crate::power::session::SessionAction;
use crate::ui::node::{Node, Num, TextStyle, UiEvent, Variant};

/// How often the countdown ring is redrawn.
const FRAME: Duration = Duration::from_millis(66);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Session {
    Lock,
    Logout,
    Suspend,
    Reboot,
    Poweroff,
}

impl Session {
    const ALL: [Session; 5] = [Session::Lock, Session::Logout, Session::Suspend, Session::Reboot, Session::Poweroff];

    fn id(self) -> &'static str {
        match self {
            Session::Lock => "lock",
            Session::Logout => "logout",
            Session::Suspend => "suspend",
            Session::Reboot => "reboot",
            Session::Poweroff => "poweroff",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Session::Lock => "Lock",
            Session::Logout => "Log out",
            Session::Suspend => "Suspend",
            Session::Reboot => "Reboot",
            Session::Poweroff => "Shut down",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Session::Lock => "\u{f033e}",
            Session::Logout => "\u{f0343}",
            Session::Suspend => "\u{f04b2}",
            Session::Reboot => "\u{f0709}",
            Session::Poweroff => "\u{f0425}",
        }
    }

    /// Counts down before running.
    fn confirms(self) -> bool {
        matches!(self, Session::Suspend | Session::Reboot | Session::Poweroff)
    }

    fn from_id(id: &str) -> Option<Session> {
        Session::ALL.into_iter().find(|s| s.id() == id)
    }

    fn action(self) -> Action {
        Action::Session(match self {
            Session::Lock => SessionAction::Lock,
            Session::Logout => SessionAction::Logout,
            Session::Suspend => SessionAction::Suspend,
            Session::Reboot => SessionAction::Reboot,
            Session::Poweroff => SessionAction::PowerOff,
        })
    }

    /// Lock and log out always work; the rest need logind to let us.
    fn available(self, cx: &Cx<'_>) -> bool {
        let logind = cx.services.logind.filter(|l| l.allowed);
        match self {
            Session::Lock | Session::Logout => true,
            Session::Suspend => logind.is_some_and(|l| l.can_suspend),
            Session::Reboot => logind.is_some_and(|l| l.can_reboot),
            Session::Poweroff => logind.is_some_and(|l| l.can_poweroff),
        }
    }
}

pub struct Home {
    info: PluginInfo,
    name: String,
    host: String,
    avatar: Option<String>,
    armed: Option<(Session, Instant)>,
    countdown: Duration,
}

impl Home {
    pub fn new() -> Home {
        let home = crate::paths::home();
        let avatar = [home.join(".face"), home.join(".face.icon")]
            .into_iter()
            .chain(std::env::var("USER").ok().map(|u| format!("/var/lib/AccountsService/icons/{u}").into()))
            .find(|p| p.is_file())
            .map(|p| format!("file:{}", p.display()));
        Home {
            info: PluginInfo {
                id: "home".into(),
                title: "Home".into(),
                glyph: "\u{f02dc}".into(),
                page: true,
                widgets: Vec::new(),
            },
            name: full_name().unwrap_or_else(|| std::env::var("USER").unwrap_or_else(|_| "you".into())),
            host: std::fs::read_to_string("/proc/sys/kernel/hostname").map(|h| h.trim().to_string()).unwrap_or_default(),
            avatar,
            armed: None,
            countdown: Duration::from_secs(3),
        }
    }

    fn run(&mut self, session: Session, out: &mut Vec<Effect>) {
        self.armed = None;
        out.push(Effect::ClosePanel);
        out.push(Effect::Action(session.action()));
    }
}

/// The GECOS name of the user running rini, from `/etc/passwd`.
fn full_name() -> Option<String> {
    let uid = rustix::process::getuid().as_raw();
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        let gecos = fields.get(4)?.split(',').next()?.trim();
        (fields.get(2)?.parse::<u32>().ok()? == uid && !gecos.is_empty()).then(|| gecos.to_string())
    })
}

/// "3 h 12 min" from `/proc/uptime`.
fn uptime() -> Option<String> {
    let text = std::fs::read_to_string("/proc/uptime").ok()?;
    let secs: f64 = text.split_whitespace().next()?.parse().ok()?;
    let minutes = (secs / 60.0) as u64;
    Some(match (minutes / 1440, minutes / 60 % 24, minutes % 60) {
        (0, 0, m) => format!("{m} min"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, h, _) => format!("{d} d {h} h"),
    })
}

impl Plugin for Home {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("power", "Session"), ToolSpec::new("lock", "Lock")]
    }

    fn tool(&self, id: &str, _cx: &Cx<'_>) -> Option<ToolView> {
        match id {
            "power" => Some(ToolView::new("\u{f0425}", false)),
            "lock" => Some(ToolView::new("\u{f033e}", false)),
            _ => None,
        }
    }

    fn tool_input(&mut self, id: &str, _input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        match id {
            "lock" => out.push(Effect::Action(crate::config::Action::Lock)),
            _ => out.push(Effect::OpenPage("home".into())),
        }
    }

    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let avatar = match &self.avatar {
            Some(src) => Node::Image { src: src.clone(), size: Num(44.0), round: true },
            None => Node::Glyph { glyph: "\u{f0009}".into(), size: Some(Num(30.0)), color: Some("primary".into()) },
        };
        let mut subtitle = uptime().map(|u| format!("up {u}")).unwrap_or_default();
        if !self.host.is_empty() {
            subtitle = if subtitle.is_empty() { self.host.clone() } else { format!("{subtitle} · {}", self.host) };
        }
        let header = Node::row(vec![
            avatar,
            Node::column(vec![Node::styled(&self.name, TextStyle::Title), Node::styled(subtitle, TextStyle::Small)]),
            Node::Image { src: crate::ui::node::LOGO_IMAGE.into(), size: Num(40.0), round: false },
            Node::Button {
                id: "settings".into(),
                label: None,
                glyph: Some("\u{f0493}".into()),
                variant: Variant::Ghost,
                vertical: false,
                enabled: true,
                countdown: None,
                submit: None,
                color: None,
                text_color: None,
            },
        ]);
        let buttons = Session::ALL
            .iter()
            .map(|&session| {
                let countdown = self
                    .armed
                    .filter(|(armed, _)| *armed == session)
                    .map(|(_, since)| Num::from((since.elapsed().as_secs_f32() / self.countdown.as_secs_f32()).min(1.0)));
                Node::Button {
                    id: format!("session:{}", session.id()),
                    label: Some(session.label().into()),
                    glyph: Some(session.glyph().into()),
                    variant: if session == Session::Poweroff { Variant::Danger } else { Variant::Normal },
                    vertical: true,
                    enabled: session.available(cx),
                    countdown,
                    submit: None,
                    color: None,
                    text_color: None,
                }
            })
            .collect();
        Some(Node::Column {
            gap: Some(Num(12.0)),
            align: Default::default(),
            children: vec![header, Node::Grid { columns: 5, gap: Some(Num(6.0)), children: buttons }],
        })
    }

    fn event(&mut self, event: UiEvent, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let UiEvent::Click { id } = event else { return };
        if id == "settings" {
            out.push(Effect::OpenPage("settings".into()));
            return;
        }
        let Some(session) = id.strip_prefix("session:").and_then(Session::from_id).filter(|s| s.available(cx)) else {
            return;
        };
        match self.armed {
            // Pressed again during its countdown: it stops.
            Some((armed, _)) if armed == session => {
                self.armed = None;
                out.push(Effect::Changed);
            }
            _ if session.confirms() => {
                self.armed = Some((session, Instant::now()));
                out.push(Effect::WakeIn(FRAME));
                out.push(Effect::Changed);
            }
            _ => self.run(session, out),
        }
    }

    fn tick(&mut self, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let Some((session, since)) = self.armed else { return };
        if since.elapsed() >= self.countdown {
            self.run(session, out);
        } else {
            out.push(Effect::WakeIn(FRAME));
        }
        out.push(Effect::Changed);
    }

    fn page_visible(&mut self, visible: bool, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        if !visible && self.armed.take().is_some() {
            out.push(Effect::Changed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_and_session_ids() {
        assert!(uptime().is_some());
        for session in Session::ALL {
            assert_eq!(Session::from_id(session.id()), Some(session));
        }
        assert!(Session::Reboot.confirms() && !Session::Lock.confirms());
    }

    #[test]
    fn a_second_press_stops_the_countdown() {
        use crate::rinimenu::plugin::Plugin;
        let mut home = Home::new();
        let config = crate::config::Config::default();
        let sysinfo = Default::default();
        let levels = Default::default();
        let mut services = crate::services::state::ServicesState::default();
        services.logind = Some(crate::services::state::LogindState { allowed: true, can_suspend: true, can_reboot: true, can_poweroff: true });
        let cx = crate::rinimenu::plugin::Cx {
            now: chrono::Local::now(),
            config: &config,
            sysinfo: &sysinfo,
            procs: &Default::default(),
            levels: &levels,
            services: &services,
            keep_awake: Default::default(),
            awake_hold: None,
            output: None,
            widgets: &[],
            tools: &[],
            notification_images: &Default::default(),
            clipboard: &Default::default(),
            monitors: &Default::default(),
            night: &Default::default(),
            plugins: &[],
            kb_layout: &(0, Vec::new()),
            input_devices: &[],
        };
        let mut out = Vec::new();
        home.event(UiEvent::Click { id: "session:reboot".into() }, &cx, &mut out);
        assert!(home.armed.is_some(), "the first press starts the countdown");
        out.clear();
        home.event(UiEvent::Click { id: "session:reboot".into() }, &cx, &mut out);
        assert!(home.armed.is_none(), "the second stops it");
        assert!(!out.iter().any(|e| matches!(e, Effect::Action(_) | Effect::ClosePanel)), "and nothing runs");
    }
}
