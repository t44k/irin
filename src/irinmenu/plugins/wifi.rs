//! Wi-Fi: the signal widget, a home tile, and the page to pick a network (NetworkManager), with
//! the kernel's link quality as a fallback for the widget.

use crate::irinmenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetSpec, WidgetView};
use crate::services::state::{Network, Security, WifiState};
use crate::services::{ServiceCmd, WifiCmd, signal_bars, ssid_from_key};
use crate::theme::Role;
use crate::ui::node::{Align, Item, Node, Num, TextStyle, UiEvent, Variant};

const SIGNAL: [&str; 5] = ["\u{f092f}", "\u{f091f}", "\u{f0922}", "\u{f0925}", "\u{f0928}"];
const OFF: &str = "\u{f092d}";
const SCAN: &str = "\u{f0450}";

/// The bars glyph, by the same steps the list is sorted by.
fn signal_glyph(strength: u8) -> &'static str {
    SIGNAL[usize::from(signal_bars(strength))]
}

fn danger_button(id: String, label: &str) -> Node {
    Node::Button {
        id,
        label: Some(label.into()),
        glyph: None,
        variant: Variant::Danger,
        vertical: false,
        enabled: true,
        countdown: None,
        submit: None,
        color: None,
        text_color: None,
    }
}

pub struct Wifi {
    info: PluginInfo,
    /// The network whose row is open (its key, or a saved network's uuid).
    selected: Option<String>,
}

impl Wifi {
    pub fn new() -> Wifi {
        Wifi {
            info: PluginInfo {
                id: "wifi".into(),
                title: "Wi-Fi".into(),
                glyph: SIGNAL[4].into(),
                page: true,
                widgets: vec![WidgetSpec::new("wifi", "Wi-Fi signal")],
            },
            selected: None,
        }
    }

    fn row(&self, network: &Network, saved_uuid: Option<&str>) -> Item {
        let mut subtitle = Vec::new();
        if network.active {
            subtitle.push("Connected".to_string());
        } else if network.saved {
            subtitle.push("Saved".to_string());
        }
        subtitle.push(network.security.label().to_string());
        let expanded = (self.selected.as_deref() == Some(network.key.as_str())).then(|| {
            let connect = |submit: Option<String>| Node::Button {
                id: "connect".into(),
                label: Some("Connect".into()),
                glyph: None,
                variant: Variant::Primary,
                vertical: false,
                enabled: true,
                countdown: None,
                submit,
                color: None,
                text_color: None,
            };
            let mut actions = vec![Node::spacer()];
            if let Some(uuid) = saved_uuid {
                actions.push(danger_button(format!("forget:{uuid}"), "Forget"));
            }
            let node = if network.active {
                actions.push(Node::button("disconnect", "Disconnect"));
                Node::row(actions)
            } else if matches!(network.security, Security::Enterprise | Security::Wep) && !network.saved {
                Node::Label {
                    text: "This kind of network isn't supported here; use nmtui or nm-connection-editor.".into(),
                    style: TextStyle::Small,
                    color: None,
                    wrap: true,
                }
            } else if network.security.needs_password() && !network.saved {
                actions.push(connect(Some("password".into())));
                Node::Column {
                    gap: Some(Num(8.0)),
                    align: Align::Default,
                    children: vec![
                        Node::Input { id: "password".into(), placeholder: format!("Password for {}", network.name), secret: true },
                        Node::row(actions),
                    ],
                }
            } else {
                actions.push(connect(None));
                Node::row(actions)
            };
            Box::new(node)
        });
        Item {
            key: network.key.clone(),
            title: network.name.clone(),
            subtitle: Some(subtitle.join(" · ")),
            glyph: Some(signal_glyph(network.strength).into()),
            trailing: Some(format!("{}%", network.strength)),
            active: network.active,
            expanded,
        }
    }

    fn page_for(&self, wifi: &WifiState) -> Vec<Node> {
        let mut children = vec![Node::Toggle {
            id: "enabled".into(),
            label: Some(if wifi.hardware { "Wi-Fi".into() } else { "Wi-Fi (off by a hardware switch)".into() }),
            value: wifi.enabled,
            enabled: wifi.hardware,
        }];
        if !wifi.enabled {
            return children;
        }
        if wifi.device.is_none() {
            children.push(Node::styled("No Wi-Fi device.", TextStyle::Dim));
            return children;
        }
        if wifi.connecting {
            children.push(Node::styled("Connecting…", TextStyle::Small));
        }
        let saved_uuid = |key: &str| wifi.saved.iter().find(|s| s.key == key).map(|s| s.uuid.as_str());
        let items: Vec<Item> = wifi.networks.iter().map(|n| self.row(n, saved_uuid(&n.key))).collect();
        let scan = if wifi.scanning {
            Node::styled("Scanning…", TextStyle::Small)
        } else {
            Node::Button {
                id: "scan".into(),
                label: Some("Scan".into()),
                glyph: Some(SCAN.into()),
                variant: Variant::Ghost,
                vertical: false,
                enabled: true,
                countdown: None,
                submit: None,
                color: None,
                text_color: None,
            }
        };
        children.push(Node::row(vec![Node::styled("Networks", TextStyle::Title), Node::spacer(), scan]));
        if !wifi.listed {
            children.push(Node::styled("Looking for networks…", TextStyle::Dim));
        } else if items.is_empty() {
            children.push(Node::styled("No networks in range.", TextStyle::Dim));
        } else {
            children.push(Node::List { id: "networks".into(), items });
        }
        // Saved networks out of range, so they can be forgotten.
        let away: Vec<Item> = wifi
            .saved
            .iter()
            .filter(|s| !wifi.networks.iter().any(|n| n.key == s.key))
            .map(|s| Item {
                key: s.uuid.clone(),
                title: s.name.clone(),
                subtitle: Some("Not in range".into()),
                glyph: Some(SIGNAL[0].into()),
                trailing: None,
                active: false,
                expanded: (self.selected.as_deref() == Some(s.uuid.as_str()))
                    .then(|| Box::new(Node::row(vec![Node::spacer(), danger_button(format!("forget:{}", s.uuid), "Forget")]))),
            })
            .collect();
        if !away.is_empty() {
            children.push(Node::styled("Saved", TextStyle::Title));
            children.push(Node::List { id: "saved".into(), items: away });
        }
        children
    }
}

impl Plugin for Wifi {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        if id != "wifi" {
            return None;
        }
        if let Some(wifi) = &cx.services.wifi {
            wifi.device.as_ref()?;
            return Some(match (wifi.enabled, &wifi.connected, wifi.signal) {
                (false, _, _) => WidgetView::glyph(OFF).with_color(Role::OnSurfaceVariant),
                (true, Some(_), Some(signal)) => WidgetView::glyph(signal_glyph(signal)),
                _ => WidgetView::glyph(SIGNAL[0]).with_color(Role::OnSurfaceVariant),
            });
        }
        if cx.sysinfo.wifi == crate::ui::sysinfo::Wifi::Absent {
            return None;
        }
        let bars = cx.sysinfo.wifi.bars();
        let view = WidgetView::glyph(SIGNAL[usize::from(bars.min(4))]);
        Some(if bars == 0 { view.with_color(Role::OnSurfaceVariant) } else { view })
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("wifi", "Wi-Fi")]
    }

    fn tool(&self, _id: &str, cx: &Cx<'_>) -> Option<ToolView> {
        let wifi = cx.services.wifi.as_ref().filter(|w| w.device.is_some())?;
        Some(match (wifi.enabled, wifi.connected.is_some()) {
            (false, _) => ToolView::new(OFF, false),
            (true, true) => ToolView::new(signal_glyph(wifi.signal.unwrap_or(0)), true),
            (true, false) => ToolView::new(SIGNAL[0], false),
        })
    }

    fn tiles(&self, cx: &Cx<'_>) -> Vec<Node> {
        let Some(wifi) = &cx.services.wifi else { return Vec::new() };
        if wifi.device.is_none() {
            return Vec::new();
        }
        let (glyph, detail) = match (&wifi.connected, wifi.enabled) {
            (_, false) => (OFF, "Off".to_string()),
            (Some(name), true) => (signal_glyph(wifi.signal.unwrap_or(0)), name.clone()),
            (None, true) => (SIGNAL[0], if wifi.connecting { "Connecting…".into() } else { "Not connected".into() }),
        };
        vec![Node::Tile { id: "tile".into(), glyph: glyph.into(), label: "Wi-Fi".into(), detail: Some(detail), active: wifi.connected.is_some() }]
    }

    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let children = match &cx.services.wifi {
            Some(wifi) => self.page_for(wifi),
            None => vec![Node::styled("NetworkManager isn't available.", TextStyle::Dim)],
        };
        Some(Node::Column { gap: Some(Num(10.0)), align: Align::Default, children })
    }

    fn page_visible(&mut self, visible: bool, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        if !visible {
            self.selected = None;
        }
        out.push(Effect::Service(ServiceCmd::Wifi(WifiCmd::Visible(visible))));
    }

    fn event(&mut self, event: UiEvent, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let wifi = |cmd| Effect::Service(ServiceCmd::Wifi(cmd));
        match event {
            UiEvent::Toggle { id, value } if id == "enabled" => out.push(wifi(WifiCmd::Enabled(value))),
            UiEvent::Click { id } if id == "tile" => out.push(Effect::OpenPage("wifi".into())),
            UiEvent::Item { key, .. } => {
                self.selected = if self.selected.as_deref() == Some(key.as_str()) { None } else { Some(key) };
                out.push(Effect::Changed);
            }
            UiEvent::Click { id } if id == "disconnect" => out.push(wifi(WifiCmd::Disconnect)),
            UiEvent::Click { id } if id == "scan" => out.push(wifi(WifiCmd::Scan)),
            UiEvent::Click { id } if id.starts_with("forget:") => {
                out.push(wifi(WifiCmd::Forget { uuid: id["forget:".len()..].to_string() }));
                self.selected = None;
            }
            UiEvent::Click { id } if id == "connect" => {
                if let Some(ssid) = self.selected.as_deref().and_then(ssid_from_key) {
                    out.push(wifi(WifiCmd::Connect { ssid, password: None }));
                }
            }
            UiEvent::Submit { id, text } if id == "password" => {
                let in_range = cx
                    .services
                    .wifi
                    .as_ref()
                    .is_some_and(|w| w.networks.iter().any(|n| Some(&n.key) == self.selected.as_ref()));
                if let Some(ssid) = self.selected.as_deref().and_then(ssid_from_key)
                    && in_range
                {
                    out.push(wifi(WifiCmd::Connect { ssid, password: Some(text) }));
                }
            }
            _ => {}
        }
    }
}
