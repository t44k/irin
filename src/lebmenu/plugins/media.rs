//! Media: what's playing (MPRIS) as a widget, a home card and a page with the controls.

use crate::lebmenu::plugin::{Cx, Effect, Plugin, PluginInfo, WidgetSpec, WidgetView};
use crate::services::state::{PlaybackStatus, PlayerState};
use crate::services::{MediaCmd, PlayerCmd, ServiceCmd};
use crate::ui::node::{Align, Node, Num, TextStyle, UiEvent, Variant};

const PLAY: &str = "\u{f040a}";
const PAUSE: &str = "\u{f03e4}";
const NEXT: &str = "\u{f04ad}";
const PREVIOUS: &str = "\u{f04ae}";
const MUSIC: &str = "\u{f075a}";

/// "1:23".
fn clock(us: i64) -> String {
    let secs = (us.max(0) / 1_000_000) as u64;
    if secs >= 3600 { format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60) } else { format!("{}:{:02}", secs / 60, secs % 60) }
}

/// The image source for a player's art: a file, a cached download, or none.
fn art(player: &PlayerState) -> Option<String> {
    let url = &player.art_url;
    if let Some(path) = crate::services::art::file_url_path(url) {
        return Some(format!("file:{path}"));
    }
    (url.starts_with("https://") || url.starts_with("http://")).then(|| format!("url:{url}"))
}

fn active<'a>(cx: &'a Cx<'_>) -> Option<&'a PlayerState> {
    let services = cx.services;
    let bus = services.active_player.as_ref()?;
    services.players.iter().find(|p| p.bus == *bus)
}

fn control(id: &str, glyph: &str, variant: Variant, enabled: bool) -> Node {
    Node::Button {
        id: id.into(),
        label: None,
        glyph: Some(glyph.into()),
        variant,
        vertical: false,
        enabled,
        countdown: None,
        submit: None,
    }
}

fn controls(player: &PlayerState) -> Vec<Node> {
    let playing = player.status == PlaybackStatus::Playing;
    vec![
        control("previous", PREVIOUS, Variant::Ghost, player.can_previous),
        control("play-pause", if playing { PAUSE } else { PLAY }, Variant::Primary, player.can_control),
        control("next", NEXT, Variant::Ghost, player.can_next),
    ]
}

fn art_node(player: &PlayerState, size: f32) -> Node {
    match art(player) {
        Some(src) => Node::Image { src, size: Num(size), round: false },
        None => Node::Glyph { glyph: MUSIC.into(), size: Some(Num(size * 0.6)), color: Some("on_surface_variant".into()) },
    }
}

pub struct Media {
    info: PluginInfo,
}

impl Media {
    pub fn new() -> Media {
        Media {
            info: PluginInfo {
                id: "media".into(),
                title: "Media".into(),
                glyph: MUSIC.into(),
                page: true,
                widgets: vec![WidgetSpec::new("media", "Now playing")],
            },
        }
    }
}

impl Plugin for Media {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        if id != "media" {
            return None;
        }
        let player = active(cx).filter(|p| p.status != PlaybackStatus::Stopped && !p.title.is_empty())?;
        let mut title = player.title.clone();
        if title.chars().count() > 22 {
            title = title.chars().take(21).collect::<String>() + "…";
        }
        let glyph = if player.status == PlaybackStatus::Playing { PLAY } else { PAUSE };
        Some(WidgetView::glyph(glyph).with_text(title))
    }

    fn card(&self, cx: &Cx<'_>) -> Option<Node> {
        let player = active(cx).filter(|p| !p.title.is_empty())?;
        let mut row = vec![
            art_node(player, 48.0),
            Node::column(vec![
                Node::label(&player.title),
                Node::styled(if player.artist.is_empty() { &player.identity } else { &player.artist }, TextStyle::Small),
            ]),
        ];
        row.extend(controls(player));
        Some(Node::card(Node::row(row)))
    }

    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let Some(player) = active(cx) else {
            return Some(Node::Label {
                text: "Nothing is playing. Players that speak MPRIS (browsers, Spotify, mpv…) show up here.".into(),
                style: TextStyle::Dim,
                color: None,
                wrap: true,
            });
        };
        let mut children = Vec::new();
        if cx.services.players.len() > 1 {
            children.push(Node::Segmented {
                id: "player".into(),
                options: cx.services.players.iter().map(|p| p.identity.clone()).collect(),
                selected: cx.services.players.iter().position(|p| p.bus == player.bus),
            });
        }
        children.push(Node::Column { gap: None, align: Align::Center, children: vec![art_node(player, 220.0)] });
        children.push(Node::Column {
            gap: Some(Num(2.0)),
            align: Align::Center,
            children: vec![
                Node::styled(if player.title.is_empty() { "Unknown track" } else { &player.title }, TextStyle::Title),
                Node::styled(if player.artist.is_empty() { &player.identity } else { &player.artist }, TextStyle::Dim),
                Node::styled(&player.album, TextStyle::Small),
            ],
        });
        if player.length_us > 0 {
            let position = player.position_us.clamp(0, player.length_us);
            children.push(Node::Slider {
                id: "seek".into(),
                value: Num::from(position as f32 / player.length_us as f32),
                glyph: None,
                label: Some(format!("{} / {}", clock(position), clock(player.length_us))),
            });
        }
        children.push(Node::Row { gap: Some(Num(12.0)), align: Align::Center, children: controls(player) });
        Some(Node::Column { gap: Some(Num(12.0)), align: Align::Default, children })
    }

    fn page_visible(&mut self, visible: bool, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        // Positions are polled only while the page shows them.
        out.push(Effect::Service(ServiceCmd::Media(MediaCmd::Poll(visible))));
    }

    fn event(&mut self, event: UiEvent, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let Some(player) = active(cx) else { return };
        let bus = player.bus.clone();
        let send = |cmd| Effect::Service(ServiceCmd::Media(MediaCmd::Player { bus: bus.clone(), cmd }));
        match event {
            UiEvent::Click { id } => match id.as_str() {
                "play-pause" => out.push(send(PlayerCmd::PlayPause)),
                "next" => out.push(send(PlayerCmd::Next)),
                "previous" => out.push(send(PlayerCmd::Previous)),
                _ => {}
            },
            UiEvent::Slide { id, value, done: true } if id == "seek" && player.can_seek => {
                out.push(send(PlayerCmd::SetPosition((f64::from(value) * player.length_us as f64) as i64)));
            }
            UiEvent::Select { id, index } if id == "player" => {
                if let Some(chosen) = cx.services.players.get(index) {
                    out.push(Effect::Service(ServiceCmd::Media(MediaCmd::Choose(chosen.bus.clone()))));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn clocks() {
        assert_eq!(super::clock(83_000_000), "1:23");
        assert_eq!(super::clock(3_725_000_000), "1:02:05");
    }
}
