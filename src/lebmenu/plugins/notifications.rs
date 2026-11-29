//! Notifications: the page with what came (newest first), do not disturb, and the menubar
//! widget and toolbar buttons for them. The pop-ups themselves are drawn on the menubar card.

use crate::config::Action;
use crate::config::action::NotifyAction;
use crate::lebmenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetInput, WidgetSpec, WidgetView};
use crate::services::state::{Notification, NotifyImage, NotifyState, Urgency, age_label};
use crate::theme::Role;
use crate::ui::node::{Align, Node, Num, TextStyle, UiEvent, Variant};

const BELL: &str = "\u{f009a}";
const BELL_DOT: &str = "\u{f116b}";
const BELL_OFF: &str = "\u{f009b}";
const CLOSE: &str = "\u{f0156}";

fn act(action: NotifyAction) -> Effect {
    Effect::Action(Action::Notifications(action))
}

fn ghost(id: String, glyph: &str) -> Node {
    Node::Button { id, label: None, glyph: Some(glyph.into()), variant: Variant::Ghost, vertical: false, enabled: true, countdown: None, submit: None }
}

/// The picture for a notification on the page: sent along, a file, or the app's icon.
fn image(n: &Notification, sent: bool) -> Option<String> {
    let file = |path: &str| {
        let path = path.strip_prefix("file://").unwrap_or(path);
        path.starts_with('/').then(|| format!("file:{path}"))
    };
    if sent {
        return Some(format!("notif:{}", n.id));
    }
    if let Some(NotifyImage::Path(path)) = &n.image
        && let Some(src) = file(path)
    {
        return Some(src);
    }
    match n.app_icon.as_str() {
        "" => n.desktop_entry.as_ref().map(|entry| format!("icon:{entry}")),
        icon => file(icon).or_else(|| Some(format!("icon:{icon}"))),
    }
}

/// A notification as a card: picture, summary, app and age, body, its actions.
fn card(n: &Notification, now: chrono::DateTime<chrono::Local>, sent: bool) -> Node {
    let picture = match image(n, sent) {
        Some(src) => Node::Image { src, size: Num(32.0), round: false },
        None => Node::Glyph { glyph: BELL.into(), size: Some(Num(22.0)), color: Some("primary".into()) },
    };
    let app = if n.app_name.is_empty() { "Notification" } else { n.app_name.as_str() };
    let mut header = vec![Node::Label {
        text: if n.summary.is_empty() { app.to_string() } else { n.summary.clone() },
        style: TextStyle::Body,
        color: (n.urgency == Urgency::Critical).then(|| "error".into()),
        wrap: true,
    }];
    header.push(Node::styled(format!("{app} · {}", age_label(n.received, now)), TextStyle::Small));
    let mut children = vec![Node::row(vec![
        picture,
        Node::Column { gap: Some(Num(2.0)), align: Align::Default, children: header },
        Node::spacer(),
        ghost(format!("close:{}", n.id), CLOSE),
    ])];
    if !n.body.is_empty() {
        children.push(Node::Label { text: n.body.clone(), style: TextStyle::Dim, color: None, wrap: true });
    }
    // An answer typed in place, for apps that take one.
    if n.can_reply() {
        let input = format!("reply:{}", n.id);
        children.push(Node::Row {
            gap: Some(Num(8.0)),
            align: Align::Default,
            children: vec![
                Node::Input { id: input.clone(), placeholder: n.reply_placeholder.clone().unwrap_or_else(|| "Reply…".into()), secret: false },
                Node::Button {
                    id: format!("send:{}", n.id),
                    label: Some(n.reply_submit.clone().unwrap_or_else(|| "Send".into())),
                    glyph: None,
                    variant: Variant::Primary,
                    vertical: false,
                    enabled: true,
                    countdown: None,
                    submit: Some(input),
                },
            ],
        });
    }
    let mut buttons: Vec<Node> = n
        .actions
        .iter()
        .filter(|(key, _)| key != "inline-reply")
        .map(|(key, label)| Node::Button {
            id: format!("act:{}:{key}", n.id),
            label: Some(if label.is_empty() { "Open".into() } else { label.clone() }),
            glyph: None,
            variant: Variant::Normal,
            vertical: false,
            enabled: true,
            countdown: None,
            submit: None,
        })
        .collect();
    if !buttons.is_empty() {
        buttons.insert(0, Node::spacer());
        children.push(Node::row(buttons));
    }
    Node::Card { child: Box::new(Node::Column { gap: Some(Num(8.0)), align: Align::Default, children }), fill: None, padding: None }
}

pub struct Notifications {
    info: PluginInfo,
}

impl Notifications {
    pub fn new() -> Notifications {
        Notifications {
            info: PluginInfo {
                id: "notifications".into(),
                title: "Notifications".into(),
                glyph: BELL.into(),
                page: true,
                widgets: vec![WidgetSpec::new("notifications", "Notifications")],
            },
        }
    }

    fn page_for(&self, state: &NotifyState, cx: &Cx<'_>, sent: &dyn Fn(u32) -> bool) -> Vec<Node> {
        let mut children = Vec::new();
        let owner = &state.owner;
        if !owner.running {
            children.push(Node::Label {
                text: "lebedia isn't showing notifications ([notifications] enabled = false, or no session bus).".into(),
                style: TextStyle::Small,
                color: None,
                wrap: true,
            });
        } else if !owner.owned {
            let other = owner.other.as_deref().unwrap_or("Another program");
            children.push(Node::Card {
                child: Box::new(Node::Column {
                    gap: Some(Num(8.0)),
                    align: Align::Default,
                    children: vec![
                        Node::Label {
                            text: format!("{other} shows notifications now; lebedia takes over when it quits."),
                            style: TextStyle::Body,
                            color: None,
                            wrap: true,
                        },
                        Node::row(vec![Node::spacer(), Node::button("take-over", "Take over")]),
                    ],
                }),
                fill: None,
                padding: None,
            });
        }
        children.push(Node::Toggle { id: "dnd".into(), label: Some("Do not disturb".into()), value: state.dnd, enabled: true });
        if state.list.is_empty() {
            children.push(Node::styled("No notifications.", TextStyle::Dim));
            return children;
        }
        children.push(Node::row(vec![
            Node::styled("Recent", TextStyle::Title),
            Node::spacer(),
            Node::Button {
                id: "clear".into(),
                label: Some("Clear all".into()),
                glyph: None,
                variant: Variant::Ghost,
                vertical: false,
                enabled: true,
                countdown: None,
                submit: None,
            },
        ]));
        children.extend(state.list.iter().take(50).map(|n| card(n, cx.now, sent(n.id))));
        children
    }
}

impl Plugin for Notifications {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    /// A bell with the unread count, a crossed-out bell while not disturbing; nothing otherwise.
    fn widget(&self, _id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        let state = &cx.services.notifications;
        if state.dnd {
            return Some(WidgetView::glyph(BELL_OFF).with_color(Role::OnSurfaceVariant));
        }
        (state.unread > 0).then(|| WidgetView::glyph(BELL_DOT).with_text(state.unread.to_string()))
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("notifications", "Notifications"), ToolSpec::new("dnd", "Do not disturb")]
    }

    fn tool(&self, id: &str, cx: &Cx<'_>) -> Option<ToolView> {
        let state = &cx.services.notifications;
        match id {
            "notifications" => Some(ToolView {
                glyph: if state.unread > 0 { BELL_DOT } else { BELL }.into(),
                active: false,
                badge: (state.unread > 0).then(|| if state.unread > 99 { "99+".into() } else { state.unread.to_string() }),
            }),
            "dnd" => Some(ToolView::new(if state.dnd { BELL_OFF } else { BELL }, state.dnd)),
            _ => None,
        }
    }

    fn tool_input(&mut self, id: &str, _input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        match id {
            "dnd" => out.push(act(NotifyAction::Dnd(None))),
            _ => out.push(Effect::OpenPage("notifications".into())),
        }
    }

    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        // Pictures sent along are drawn from lebedia's store by id.
        let sent = |id: u32| cx.notification_images.contains_key(&id);
        let children = self.page_for(&cx.services.notifications, cx, &sent);
        Some(Node::Column { gap: Some(Num(10.0)), align: Align::Default, children })
    }

    fn page_visible(&mut self, visible: bool, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        if visible {
            out.push(act(NotifyAction::MarkRead));
        }
    }

    fn event(&mut self, event: UiEvent, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        match event {
            UiEvent::Toggle { id, value } if id == "dnd" => out.push(act(NotifyAction::Dnd(Some(value)))),
            UiEvent::Click { id } if id == "clear" => out.push(act(NotifyAction::Clear)),
            UiEvent::Click { id } if id == "take-over" => out.push(act(NotifyAction::TakeOver)),
            UiEvent::Submit { id, text } => {
                if let Some(n) = id.strip_prefix("reply:").and_then(|n| n.parse().ok()) {
                    out.push(act(NotifyAction::Reply(n, text)));
                }
            }
            UiEvent::Click { id } => {
                if let Some(n) = id.strip_prefix("close:").and_then(|n| n.parse().ok()) {
                    out.push(act(NotifyAction::Dismiss(Some(n))));
                } else if let Some((n, key)) = id.strip_prefix("act:").and_then(|rest| rest.split_once(':'))
                    && let Ok(n) = n.parse()
                {
                    out.push(act(NotifyAction::Invoke(n, key.to_string())));
                }
            }
            _ => {}
        }
    }
}
