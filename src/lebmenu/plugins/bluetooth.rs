//! Bluetooth: a widget, a home tile and the page with connected, paired and nearby devices.

use crate::lebmenu::plugin::{Cx, Effect, Plugin, PluginInfo, WidgetSpec, WidgetView};
use crate::services::state::{BluetoothDevice, BluetoothState};
use crate::services::{BluetoothCmd, ServiceCmd};
use crate::theme::Role;
use crate::ui::node::{Align, Item, Node, Num, TextStyle, UiEvent, Variant};

const ON: &str = "\u{f00af}";
const OFF: &str = "\u{f00b2}";
const CONNECTED: &str = "\u{f00b1}";

/// A glyph for a device's freedesktop icon name.
fn device_glyph(icon: &str) -> &'static str {
    match icon {
        i if i.starts_with("audio-headset") || i.starts_with("audio-headphones") => "\u{f02cb}",
        i if i.starts_with("audio") => "\u{f04c3}",
        "input-mouse" => "\u{f037d}",
        "input-keyboard" => "\u{f030c}",
        "input-gaming" => "\u{f0297}",
        "phone" => "\u{f011c}",
        "computer" => "\u{f0322}",
        _ => ON,
    }
}

fn button(id: String, label: &str, variant: Variant) -> Node {
    Node::Button { id, label: Some(label.into()), glyph: None, variant, vertical: false, enabled: true, countdown: None, submit: None }
}

pub struct Bluetooth {
    info: PluginInfo,
    /// The device whose row is open (its address).
    selected: Option<String>,
}

impl Bluetooth {
    pub fn new() -> Bluetooth {
        Bluetooth {
            info: PluginInfo {
                id: "bluetooth".into(),
                title: "Bluetooth".into(),
                glyph: ON.into(),
                page: true,
                widgets: vec![WidgetSpec::new("bluetooth", "Bluetooth")],
            },
            selected: None,
        }
    }

    fn item(&self, device: &BluetoothDevice) -> Item {
        let state = if device.connected {
            "Connected"
        } else if device.paired {
            "Paired"
        } else {
            "Available"
        };
        let expanded = (self.selected.as_deref() == Some(device.address.as_str())).then(|| {
            let address = &device.address;
            let mut actions = vec![Node::spacer()];
            if device.paired {
                actions.push(button(format!("forget:{address}"), "Forget", Variant::Danger));
            }
            actions.push(match (device.connected, device.paired) {
                (true, _) => button(format!("disconnect:{address}"), "Disconnect", Variant::Normal),
                (false, true) => button(format!("connect:{address}"), "Connect", Variant::Primary),
                (false, false) => button(format!("pair:{address}"), "Pair", Variant::Primary),
            });
            Box::new(Node::row(actions))
        });
        Item {
            key: device.address.clone(),
            title: device.name.clone(),
            subtitle: Some(state.into()),
            glyph: Some(device_glyph(&device.icon).into()),
            trailing: device.battery.map(|b| format!("{b}%")),
            active: device.connected,
            expanded,
        }
    }

    fn page_for(&self, bt: &BluetoothState) -> Vec<Node> {
        let mut children = vec![Node::Toggle {
            id: "power".into(),
            label: Some(bt.adapter.as_ref().map_or("Bluetooth".into(), |name| format!("Bluetooth ({name})"))),
            value: bt.powered,
            enabled: true,
        }];
        if !bt.powered {
            return children;
        }
        let section = |title: &str, devices: Vec<&BluetoothDevice>, children: &mut Vec<Node>| {
            if !devices.is_empty() {
                children.push(Node::styled(title, TextStyle::Title));
                children.push(Node::List { id: "devices".into(), items: devices.into_iter().map(|d| self.item(d)).collect() });
            }
        };
        section("Connected", bt.devices.iter().filter(|d| d.connected).collect(), &mut children);
        section("Paired", bt.devices.iter().filter(|d| d.paired && !d.connected).collect(), &mut children);
        // Strangers without a name are noise.
        let nearby: Vec<&BluetoothDevice> =
            bt.devices.iter().filter(|d| !d.paired && !d.connected && d.name != d.address).take(12).collect();
        section("Nearby", nearby, &mut children);
        if bt.discovering {
            children.push(Node::styled("Searching for devices…", TextStyle::Small));
        }
        children
    }
}

impl Plugin for Bluetooth {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        if id != "bluetooth" {
            return None;
        }
        let bt = cx.services.bluetooth.as_ref()?;
        bt.adapter.as_ref()?;
        if !bt.powered {
            return Some(WidgetView::glyph(OFF).with_color(Role::OnSurfaceVariant));
        }
        match bt.devices.iter().find(|d| d.connected) {
            Some(device) => {
                let view = WidgetView::glyph(CONNECTED);
                Some(match device.battery {
                    Some(battery) => view.with_text(format!("{battery}%")),
                    None => view,
                })
            }
            None => Some(WidgetView::glyph(ON)),
        }
    }

    fn tiles(&self, cx: &Cx<'_>) -> Vec<Node> {
        let Some(bt) = &cx.services.bluetooth else { return Vec::new() };
        if bt.adapter.is_none() {
            return Vec::new();
        }
        let connected = bt.devices.iter().find(|d| d.connected);
        let detail = match (bt.powered, connected) {
            (false, _) => "Off".to_string(),
            (true, Some(device)) => device.name.clone(),
            (true, None) => "On".to_string(),
        };
        vec![Node::Tile {
            id: "tile".into(),
            glyph: if !bt.powered { OFF } else if connected.is_some() { CONNECTED } else { ON }.into(),
            label: "Bluetooth".into(),
            detail: Some(detail),
            active: bt.powered,
        }]
    }

    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let children = match &cx.services.bluetooth {
            Some(bt) if bt.adapter.is_some() => self.page_for(bt),
            Some(_) => vec![Node::styled("No Bluetooth adapter.", TextStyle::Dim)],
            None => vec![Node::styled("BlueZ isn't available.", TextStyle::Dim)],
        };
        Some(Node::Column { gap: Some(Num(10.0)), align: Align::Default, children })
    }

    fn page_visible(&mut self, visible: bool, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        if !visible {
            self.selected = None;
        }
        out.push(Effect::Service(ServiceCmd::Bluetooth(BluetoothCmd::Visible(visible))));
    }

    fn event(&mut self, event: UiEvent, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let bt = |cmd| Effect::Service(ServiceCmd::Bluetooth(cmd));
        match event {
            UiEvent::Toggle { id, value } if id == "power" => out.push(bt(BluetoothCmd::Power(value))),
            UiEvent::Click { id } if id == "tile" => out.push(Effect::OpenPage("bluetooth".into())),
            UiEvent::Item { key, .. } => {
                self.selected = if self.selected.as_deref() == Some(key.as_str()) { None } else { Some(key) };
                out.push(Effect::Changed);
            }
            UiEvent::Click { id } => {
                let Some((verb, address)) = id.split_once(':') else { return };
                let address = address.to_string();
                out.push(bt(match verb {
                    "connect" => BluetoothCmd::Connect(address),
                    "disconnect" => BluetoothCmd::Disconnect(address),
                    "pair" => BluetoothCmd::Pair(address),
                    "forget" => {
                        self.selected = None;
                        BluetoothCmd::Forget(address)
                    }
                    _ => return,
                }));
            }
            _ => {}
        }
    }
}
