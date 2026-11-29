//! Bluetooth: a widget, a home tile and the page with connected, paired and nearby devices, and
//! the questions pairing asks (a PIN, a passkey, "does it show 123456?").

use crate::lebmenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetSpec, WidgetView};
use crate::services::state::{AgentRequest, AgentRequestKind, BluetoothDevice, BluetoothState, passkey_label};
use crate::services::{AgentAnswer, BluetoothCmd, ServiceCmd};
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

fn disabled(node: Node) -> Node {
    match node {
        Node::Button { id, label, glyph, variant, vertical, countdown, submit, .. } => {
            Node::Button { id, label, glyph, variant, vertical, enabled: false, countdown, submit }
        }
        other => other,
    }
}

/// "Does Phone show 004 821?": a passkey grouped as devices tend to show it.
fn spaced(passkey: u32) -> String {
    let digits = passkey_label(passkey);
    format!("{} {}", &digits[..3], &digits[3..])
}

/// The card for a pairing question.
fn request_card(request: &AgentRequest) -> Node {
    let text = |t: String| Node::Label { text: t, style: TextStyle::Body, color: None, wrap: true };
    let big = |t: String| Node::styled(t, TextStyle::Big);
    let answer = |id: &str, label: &str, variant: Variant, submit: Option<&str>| Node::Button {
        id: id.into(),
        label: Some(label.into()),
        glyph: None,
        variant,
        vertical: false,
        enabled: true,
        countdown: None,
        submit: submit.map(str::to_string),
    };
    let name = &request.name;
    let mut children = vec![Node::styled(format!("Pairing with {name}"), TextStyle::Title)];
    let cancel = answer("answer:no", "Cancel", Variant::Normal, None);
    match &request.kind {
        AgentRequestKind::PinCode => {
            children.push(text(format!("Type the PIN for {name}. Older devices often use 0000 or 1234.")));
            children.push(Node::Input { id: "pin".into(), placeholder: "PIN".into(), secret: false });
            children.push(Node::row(vec![Node::spacer(), cancel, answer("answer:pin", "Pair", Variant::Primary, Some("pin"))]));
        }
        AgentRequestKind::Passkey => {
            children.push(text(format!("Type the 6-digit passkey {name} shows.")));
            children.push(Node::Input { id: "passkey".into(), placeholder: "Passkey".into(), secret: false });
            children.push(Node::row(vec![Node::spacer(), cancel, answer("answer:passkey", "Pair", Variant::Primary, Some("passkey"))]));
        }
        AgentRequestKind::DisplayPinCode { pin } => {
            children.push(text(format!("Type this PIN on {name}, then press Enter:")));
            children.push(big(pin.clone()));
            children.push(Node::row(vec![Node::spacer(), cancel]));
        }
        AgentRequestKind::DisplayPasskey { passkey, entered } => {
            children.push(text(format!("Type this on {name}, then press Enter:")));
            children.push(big(spaced(*passkey)));
            if *entered > 0 {
                children.push(Node::styled(format!("{entered} of 6 typed"), TextStyle::Small));
            }
            children.push(Node::row(vec![Node::spacer(), cancel]));
        }
        AgentRequestKind::Confirm { passkey } => {
            children.push(text(format!("Does {name} show this code?")));
            children.push(big(spaced(*passkey)));
            children.push(Node::row(vec![
                Node::spacer(),
                answer("answer:no", "No", Variant::Normal, None),
                answer("answer:yes", "Yes, pair", Variant::Primary, None),
            ]));
        }
        AgentRequestKind::Authorize => {
            children.push(text(format!("{name} wants to pair with this computer.")));
            children.push(Node::row(vec![
                Node::spacer(),
                answer("answer:no", "Deny", Variant::Normal, None),
                answer("answer:yes", "Allow", Variant::Primary, None),
            ]));
        }
        AgentRequestKind::AuthorizeService { uuid } => {
            children.push(text(format!("{name} wants to use a service ({uuid}).")));
            children.push(Node::row(vec![
                Node::spacer(),
                answer("answer:no", "Deny", Variant::Normal, None),
                answer("answer:yes", "Allow", Variant::Primary, None),
            ]));
        }
    }
    Node::Card { child: Box::new(Node::Column { gap: Some(Num(10.0)), align: Align::Default, children }), fill: None, padding: None }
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

    fn item(&self, device: &BluetoothDevice, busy: Option<&str>) -> Item {
        let state = if let Some(busy) = busy {
            busy
        } else if device.connected {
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
            if busy.is_some() {
                actions = actions.into_iter().map(disabled).collect();
            }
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
        if let Some(request) = &bt.request {
            children.push(request_card(request));
        }
        let section = |title: &str, devices: Vec<&BluetoothDevice>, children: &mut Vec<Node>| {
            if !devices.is_empty() {
                children.push(Node::styled(title, TextStyle::Title));
                children.push(Node::List {
                    id: "devices".into(),
                    items: devices.into_iter().map(|d| self.item(d, bt.busy(&d.address))).collect(),
                });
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
                    Some(battery) => view.with_percent(battery),
                    None => view,
                })
            }
            None => Some(WidgetView::glyph(ON)),
        }
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("bluetooth", "Bluetooth")]
    }

    fn tool(&self, _id: &str, cx: &Cx<'_>) -> Option<ToolView> {
        let bt = cx.services.bluetooth.as_ref().filter(|b| b.adapter.is_some())?;
        let connected = bt.devices.iter().any(|d| d.connected);
        Some(match (bt.powered, connected) {
            (false, _) => ToolView::new(OFF, false),
            (true, true) => ToolView::new(CONNECTED, true),
            (true, false) => ToolView::new(ON, true),
        })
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

    fn event(&mut self, event: UiEvent, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let bt = |cmd| Effect::Service(ServiceCmd::Bluetooth(cmd));
        let request = cx.services.bluetooth.as_ref().and_then(|b| b.request.as_ref()).map(|r| r.id);
        let answer = |answer| request.map(|id| bt(BluetoothCmd::Answer { id, answer }));
        match event {
            UiEvent::Toggle { id, value } if id == "power" => out.push(bt(BluetoothCmd::Power(value))),
            UiEvent::Submit { id, text } if id == "pin" => out.extend(answer(AgentAnswer::Pin(text))),
            UiEvent::Submit { id, text } if id == "passkey" => {
                // Six digits at most; anything else leaves the question open.
                if let Ok(passkey) = text.expose().trim().parse::<u32>()
                    && passkey <= 999_999
                {
                    out.extend(answer(AgentAnswer::Passkey(passkey)));
                }
            }
            UiEvent::Click { id } if id == "answer:yes" => out.extend(answer(AgentAnswer::Yes)),
            UiEvent::Click { id } if id == "answer:no" => out.extend(answer(AgentAnswer::No)),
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
