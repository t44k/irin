//! Notifications: the page with what's new (grouped by app, newest first) and the history of read
//! ones, do not disturb, the rules (each app's mode, filters by content), and the menubar widget
//! and toolbar buttons. The pop-ups themselves are drawn on the menubar card.

use std::collections::HashSet;

use crate::config::Action;
use crate::config::action::NotifyAction;
use crate::config::edit::{ConfigEdit, EditValue};
use crate::config::notify::{NotifyRuleConfig, app_mode, app_mode_edits, filter_edits, rule_label};
use crate::irinmenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetInput, WidgetSpec, WidgetView};
use crate::services::state::{Notification, NotifyMode, NotifyRecord, NotifyState, Urgency, age_label};
use crate::theme::Role;
use crate::ui::node::{Align, Item, Node, Num, TextStyle, UiEvent, Variant};

const BELL: &str = "\u{f009a}";
const BELL_DOT: &str = "\u{f116b}";
const BELL_OFF: &str = "\u{f009b}";
const CLOSE: &str = "\u{f0156}";
const OPEN: &str = "\u{f03cc}";
const READ: &str = "\u{f0139}";
const PIN: &str = "\u{f0403}";
const GEAR: &str = "\u{f0493}";
const BACK: &str = "\u{f004d}";
/// A collapsed group shows this many of its app's notifications.
const GROUP_SHOWN: usize = 2;
/// An opened-out history group shows this many at most.
const HISTORY_SHOWN: usize = 50;

fn act(action: NotifyAction) -> Effect {
    Effect::Action(Action::Notifications(action))
}

fn ghost(id: String, glyph: &str) -> Node {
    Node::Button { id, label: None, glyph: Some(glyph.into()), variant: Variant::Ghost, vertical: false, enabled: true, countdown: None, submit: None, color: None, text_color: None }
}

fn text_button(id: impl Into<String>, label: impl Into<String>, variant: Variant) -> Node {
    Node::Button { id: id.into(), label: Some(label.into()), glyph: None, variant, vertical: false, enabled: true, countdown: None, submit: None, color: None, text_color: None }
}

/// A notification's picture, else `glyph` (its plugin's), else a bell.
fn picture(n: &Notification, sent: bool, size: f32, glyph: Option<&str>) -> Node {
    match n.image_src(sent) {
        Some(src) => Node::Image { src, size: Num(size), round: false },
        None => Node::Glyph { glyph: glyph.unwrap_or(BELL).into(), size: Some(Num(size * 0.7)), color: Some("primary".into()) },
    }
}

/// Items grouped by `key`, the groups in order of their first item (the newest, as lists come).
pub fn grouped<T>(items: &[T], key: impl Fn(&T) -> String) -> Vec<(String, Vec<&T>)> {
    let mut groups: Vec<(String, Vec<&T>)> = Vec::new();
    for item in items {
        let k = key(item);
        match groups.iter_mut().find(|(g, _)| *g == k) {
            Some((_, members)) => members.push(item),
            None => groups.push((k, vec![item])),
        }
    }
    groups
}

/// One notification in its app's group: summary and age, its buttons, the body, an answer field,
/// its actions. Stationary ones have a pin.
fn entry(n: &Notification, now: chrono::DateTime<chrono::Local>) -> Node {
    let mut top = vec![Node::Column {
        gap: Some(Num(2.0)),
        align: Align::Default,
        children: vec![
            Node::Label {
                text: if n.summary.is_empty() { n.app_title().to_string() } else { n.summary.clone() },
                style: TextStyle::Body,
                color: (n.urgency == Urgency::Critical).then(|| "error".into()),
                wrap: true,
            },
            Node::styled(age_label(n.received, now), TextStyle::Small),
        ],
    }];
    top.push(Node::spacer());
    if n.mode == NotifyMode::Stationary {
        top.push(Node::Glyph { glyph: PIN.into(), size: Some(Num(14.0)), color: Some("primary".into()) });
    }
    // Its default action is opening it, as clicking a pop-up does.
    if n.actions.iter().any(|(key, _)| key == "default") {
        top.push(ghost(format!("act:{}:default", n.id), OPEN));
    }
    top.push(ghost(format!("close:{}", n.id), CLOSE));
    let mut children = vec![Node::row(top)];
    if !n.body.is_empty() {
        children.push(Node::Label { text: n.body.clone(), style: TextStyle::Dim, color: None, wrap: true });
    }
    // Its progress, as the pop-up shows it.
    if let Some(value) = n.value {
        children.push(Node::Progress { value: Num(f32::from(value) / 100.0), color: None });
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
                    color: None,
                    text_color: None,
                },
            ],
        });
    }
    let mut buttons: Vec<Node> = n
        .buttons()
        .filter(|(key, _)| key != "inline-reply")
        .map(|(key, label)| {
            let mut button = text_button(format!("act:{}:{key}", n.id), if label.is_empty() { "Open" } else { label }, Variant::Normal);
            // The colours its sender picked.
            if let (Node::Button { color, text_color, .. }, Some(picked)) = (&mut button, n.action_colors.get(key)) {
                *color = Some(picked.fill.clone());
                *text_color = picked.text.clone();
            }
            button
        })
        .collect();
    if !buttons.is_empty() {
        buttons.insert(0, Node::spacer());
        children.push(Node::row(buttons));
    }
    Node::Column { gap: Some(Num(6.0)), align: Align::Default, children }
}

/// The four modes to pick from for the app `key`: its mode lit, a note when a rule decides for
/// the app instead.
fn mode_chooser(key: &str, (mode, ruled): (NotifyMode, bool)) -> Node {
    let mut children = vec![Node::Segmented {
        id: format!("appmode:{key}"),
        options: NotifyMode::ALL.iter().map(|m| m.label().to_string()).collect(),
        selected: NotifyMode::ALL.iter().position(|m| *m == mode),
    }];
    children.push(Node::Label {
        text: if ruled { "A rule in config.toml decides for this app instead.".into() } else { mode.hint().to_string() },
        style: TextStyle::Small,
        color: None,
        wrap: true,
    });
    Node::Column { gap: Some(Num(6.0)), align: Align::Default, children }
}

/// What the rules page knows of an app's mode, for the chooser.
type ModeOf<'a> = dyn Fn(&Notification) -> (NotifyMode, bool) + 'a;

/// An app's waiting notifications as a card: its picture and name, "3 new · 5 min", the gear,
/// mark-read and clear buttons, then its newest two (all of them, opened out) and a line for the
/// rest. With the gear open, the modes to pick from.
#[allow(clippy::too_many_arguments)]
fn group_card(
    key: &str,
    items: &[&Notification],
    open: bool,
    chooser: Option<(NotifyMode, bool)>,
    now: chrono::DateTime<chrono::Local>,
    sent: &dyn Fn(u32) -> bool,
    glyph: Option<&str>,
) -> Node {
    let newest = items[0];
    let waiting = items.iter().filter(|n| n.mode == NotifyMode::Normal).count();
    let count = match (waiting, items.len()) {
        (0, n) => format!("{n} on screen"),
        (w, _) => format!("{w} new"),
    };
    let header = Node::Row {
        gap: Some(Num(10.0)),
        align: Align::Center,
        children: vec![
            picture(newest, sent(newest.id), 28.0, glyph),
            Node::Column {
                gap: Some(Num(2.0)),
                align: Align::Default,
                children: vec![
                    Node::styled(newest.app_title().to_string(), TextStyle::Title),
                    Node::styled(format!("{count} · {}", age_label(newest.received, now)), TextStyle::Small),
                ],
            },
            Node::spacer(),
            ghost(format!("gear:{key}"), GEAR),
            ghost(format!("read:{key}"), READ),
            ghost(format!("clear-app:{key}"), CLOSE),
        ],
    };
    let mut children = vec![header];
    if let Some(mode) = chooser {
        children.push(mode_chooser(key, mode));
        children.push(Node::row(vec![Node::spacer(), text_button(format!("rules:{key}"), "More…", Variant::Ghost)]));
    }
    let shown = if open { items.len() } else { GROUP_SHOWN.min(items.len()) };
    children.extend(items[..shown].iter().map(|n| entry(n, now)));
    if items.len() > GROUP_SHOWN {
        let (id, label) = if open {
            (format!("collapse:{key}"), "Show less".to_string())
        } else {
            (format!("expand:{key}"), format!("+{} more from {}", items.len() - GROUP_SHOWN, newest.app_title()))
        };
        children.push(Node::row(vec![Node::spacer(), text_button(id, label, Variant::Ghost)]));
    }
    Node::Card { child: Box::new(Node::Column { gap: Some(Num(10.0)), align: Align::Default, children }), fill: None, padding: None }
}

/// The history as one item per app (its newest, how many), the one `open` showing its read ones.
fn history_items(records: &[NotifyRecord], open: Option<&str>, now: chrono::DateTime<chrono::Local>) -> Vec<Item> {
    grouped(records, NotifyRecord::app_key)
        .into_iter()
        .map(|(key, members)| {
            let newest = members[0].as_notification();
            let expanded = (open == Some(key.as_str())).then(|| {
                let rows = members
                    .iter()
                    .take(HISTORY_SHOWN)
                    .map(|r| {
                        let mut lines = vec![
                            Node::Label { text: r.summary.clone(), style: TextStyle::Body, color: None, wrap: true },
                            Node::styled(format!("{} · {}", age_label(r.received, now), r.how.label()), TextStyle::Small),
                        ];
                        if !r.body.is_empty() {
                            lines.push(Node::Label { text: r.body.clone(), style: TextStyle::Dim, color: None, wrap: true });
                        }
                        Node::Column { gap: Some(Num(2.0)), align: Align::Default, children: lines }
                    })
                    .collect();
                Box::new(Node::Column { gap: Some(Num(10.0)), align: Align::Default, children: rows })
            });
            let summary = if newest.summary.is_empty() { "—".to_string() } else { newest.summary.clone() };
            Item {
                key,
                title: newest.app_title().to_string(),
                subtitle: Some(format!("{summary} · {}", age_label(newest.received, now))),
                glyph: None,
                trailing: Some(members.len().to_string()),
                active: false,
                expanded,
            }
        })
        .collect()
}

pub struct Notifications {
    info: PluginInfo,
    /// Apps whose waiting notifications are all shown.
    expanded: HashSet<String>,
    /// The app whose read ones are opened out in the history.
    history_open: Option<String>,
    /// "Clear history" was pressed once: the next press deletes it.
    confirm_clear: bool,
    /// The rules instead of the notifications.
    rules: bool,
    /// The app whose modes are open (on its card, or in the rules).
    chooser: Option<String>,
    /// The filter opened out in the rules.
    rule_open: Option<String>,
    /// A filter being made: for which app (any with `None`), and its mode.
    draft_app: Option<String>,
    draft_mode: NotifyMode,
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
            expanded: HashSet::new(),
            history_open: None,
            confirm_clear: false,
            rules: false,
            chooser: None,
            rule_open: None,
            draft_app: None,
            draft_mode: NotifyMode::Mute,
        }
    }

    /// The apps the rules page lists: those that sent something, and those with a mode set; the
    /// one asked about first.
    fn known_apps(cx: &Cx<'_>, first: Option<&str>) -> Vec<Notification> {
        let state = &cx.services.notifications;
        let mut apps = state.apps();
        for entry in &cx.config.notifications.app {
            let key = entry.matcher.trim().strip_suffix(".desktop").unwrap_or(entry.matcher.trim()).to_lowercase();
            if !apps.iter().any(|n| n.app_key() == key || n.app_name.eq_ignore_ascii_case(&key)) {
                apps.push(Notification { app_name: entry.matcher.clone(), expire_timeout: -1, ..Default::default() });
            }
        }
        if let Some(i) = first.and_then(|k| apps.iter().position(|n| n.app_key() == k)) {
            let n = apps.remove(i);
            apps.insert(0, n);
        }
        apps
    }

    /// The rules: each app's mode, the filters by content, and making one.
    fn rules_page(&self, cx: &Cx<'_>) -> Vec<Node> {
        let config = &cx.config.notifications;
        let mode_of = |n: &Notification| app_mode(&cx.config.compiled.notify_rules, &config.app, n);
        let mut children = vec![
            Node::Row {
                gap: Some(Num(8.0)),
                align: Align::Center,
                children: vec![ghost("back".into(), BACK), Node::styled("Notification rules", TextStyle::Title)],
            },
            Node::Label {
                text: "Filters by content are checked first, then each app's mode. Critical notifications always show.".into(),
                style: TextStyle::Small,
                color: None,
                wrap: true,
            },
            Node::styled("Apps", TextStyle::Title),
        ];
        let apps = Self::known_apps(cx, self.chooser.as_deref());
        if apps.is_empty() {
            children.push(Node::styled("No app has sent anything yet.", TextStyle::Dim));
        } else {
            let items = apps
                .iter()
                .map(|n| {
                    let key = n.app_key();
                    let (mode, ruled) = mode_of(n);
                    Item {
                        expanded: (self.chooser.as_deref() == Some(key.as_str())).then(|| Box::new(mode_chooser(&key, (mode, ruled)))),
                        title: n.app_title().to_string(),
                        subtitle: Some(if ruled { format!("{} · a rule decides", mode.label()) } else { mode.label().to_string() }),
                        glyph: None,
                        trailing: None,
                        active: mode != NotifyMode::Normal,
                        key,
                    }
                })
                .collect();
            children.push(Node::List { id: "apps".into(), items });
        }

        children.push(Node::styled("Filters", TextStyle::Title));
        if config.rule.is_empty() {
            children.push(Node::styled("No filters yet.", TextStyle::Dim));
        } else {
            let items = config.rule.iter().enumerate().map(|(i, rule)| self.rule_item(i, rule)).collect();
            children.push(Node::List { id: "rules".into(), items });
        }

        children.push(Node::styled("Add a filter", TextStyle::Title));
        children.push(Node::Input { id: "filter-text".into(), placeholder: "Text to look for (any case)".into(), secret: false });
        let app = self.draft_app.as_deref().map_or_else(|| "Any app".to_string(), |k| cx.services.notifications.for_app(k).app_title().to_string());
        children.push(Node::Stepper { id: "filter-app".into(), label: "From".into(), value: app });
        children.push(Node::Segmented {
            id: "filter-mode".into(),
            options: NotifyMode::ALL.iter().map(|m| m.label().to_string()).collect(),
            selected: NotifyMode::ALL.iter().position(|m| *m == self.draft_mode),
        });
        children.push(Node::row(vec![
            Node::spacer(),
            Node::Button {
                id: "add-filter".into(),
                label: Some("Add filter".into()),
                glyph: None,
                variant: Variant::Primary,
                vertical: false,
                enabled: true,
                countdown: None,
                submit: Some("filter-text".into()),
                color: None,
                text_color: None,
            },
        ]));
        children
    }

    /// A filter in the rules list; one written by hand (no name) is shown, not changed.
    fn rule_item(&self, i: usize, rule: &NotifyRuleConfig) -> Item {
        let key = rule.name.clone().unwrap_or_else(|| format!("#{i}"));
        let expanded = (self.rule_open.as_deref() == Some(key.as_str())).then(|| {
            Box::new(match rule.name.as_deref() {
                Some(name) => Node::Column {
                    gap: Some(Num(8.0)),
                    align: Align::Default,
                    children: vec![
                        Node::Segmented {
                            id: format!("rulemode:{name}"),
                            options: NotifyMode::ALL.iter().map(|m| m.label().to_string()).collect(),
                            selected: NotifyMode::ALL.iter().position(|m| *m == rule.mode),
                        },
                        Node::row(vec![Node::spacer(), text_button(format!("ruledel:{name}"), "Delete", Variant::Danger)]),
                    ],
                },
                None => Node::Label { text: "Written in config.toml without a name: change it there.".into(), style: TextStyle::Small, color: None, wrap: true },
            })
        });
        Item { key, title: rule_label(rule), subtitle: Some(rule.mode.label().to_string()), glyph: None, trailing: None, active: false, expanded }
    }

    fn owner_note(state: &NotifyState) -> Option<Node> {
        let owner = &state.owner;
        if !owner.running {
            return Some(Node::Label {
                text: "irin isn't showing notifications ([notifications] enabled = false, or no session bus).".into(),
                style: TextStyle::Small,
                color: None,
                wrap: true,
            });
        }
        if owner.owned {
            return None;
        }
        let other = owner.other.as_deref().unwrap_or("Another program");
        Some(Node::card(Node::Column {
            gap: Some(Num(8.0)),
            align: Align::Default,
            children: vec![
                Node::Label { text: format!("{other} shows notifications now; irin takes over when it quits."), style: TextStyle::Body, color: None, wrap: true },
                Node::row(vec![Node::spacer(), Node::button("take-over", "Take over")]),
            ],
        }))
    }

    fn page_for(&self, state: &NotifyState, cx: &Cx<'_>, sent: &dyn Fn(u32) -> bool) -> Vec<Node> {
        if self.rules {
            return self.rules_page(cx);
        }
        let mode_of: &ModeOf<'_> = &|n| app_mode(&cx.config.compiled.notify_rules, &cx.config.notifications.app, n);
        let mut children: Vec<Node> = Self::owner_note(state).into_iter().collect();
        children.push(Node::Toggle { id: "dnd".into(), label: Some("Do not disturb".into()), value: state.dnd, enabled: true });

        // What's new: grouped by app.
        let mut header = vec![Node::styled("New", TextStyle::Title), Node::spacer()];
        if !state.list.is_empty() {
            header.push(text_button("read-all", "Mark all read", Variant::Ghost));
            header.push(text_button("clear", "Clear all", Variant::Ghost));
        }
        header.push(ghost("rules".into(), GEAR));
        children.push(Node::Row { gap: Some(Num(4.0)), align: Align::Center, children: header });
        if state.list.is_empty() {
            children.push(Node::styled("Nothing new.", TextStyle::Dim));
        }
        for (key, items) in grouped(&state.list, Notification::app_key) {
            let chooser = (self.chooser.as_deref() == Some(key.as_str())).then(|| mode_of(items[0]));
            // A plugin's show its glyph without a picture.
            let glyph = items[0].plugin.as_ref().and_then(|p| cx.plugins.iter().find(|e| e.id == *p)).and_then(|e| e.glyph.as_deref());
            children.push(group_card(&key, &items, self.expanded.contains(&key), chooser, cx.now, sent, glyph));
        }

        // What's been read.
        children.push(Node::Separator);
        children.push(Node::styled("History", TextStyle::Title));
        children.push(Node::Toggle {
            id: "keep".into(),
            label: Some("Keep history (saved on this computer)".into()),
            value: cx.config.notifications.keep_history,
            enabled: true,
        });
        if state.history.is_empty() && !state.history_more {
            children.push(Node::styled("Nothing read yet.", TextStyle::Dim));
        } else {
            children.push(Node::List { id: "history".into(), items: history_items(&state.history, self.history_open.as_deref(), cx.now) });
        }
        let mut footer = vec![Node::spacer()];
        if state.history_more {
            footer.push(text_button("older", "Show older", Variant::Ghost));
        }
        if !state.history.is_empty() || state.history_more {
            footer.push(if self.confirm_clear {
                text_button("clear-history", "Delete the history for good", Variant::Danger)
            } else {
                text_button("clear-history", "Clear history", Variant::Ghost)
            });
        }
        if footer.len() > 1 {
            children.push(Node::Row { gap: Some(Num(4.0)), align: Align::Center, children: footer });
        }
        children
    }
}

impl Plugin for Notifications {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    /// A bell with the unread count in the theme's error colour, a crossed-out bell in its warning
    /// colour while not disturbing; nothing otherwise.
    fn widget(&self, _id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        let state = &cx.services.notifications;
        if state.dnd {
            return Some(WidgetView::glyph(BELL_OFF).with_color(Role::Warning));
        }
        let unread = state.unread();
        (unread > 0).then(|| WidgetView::glyph(BELL_DOT).with_text(unread.to_string()).with_color(Role::Error))
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("notifications", "Notifications"), ToolSpec::new("dnd", "Do not disturb")]
    }

    fn tool(&self, id: &str, cx: &Cx<'_>) -> Option<ToolView> {
        let state = &cx.services.notifications;
        let unread = state.unread();
        match id {
            "notifications" => Some(ToolView {
                glyph: if unread > 0 { BELL_DOT } else { BELL }.into(),
                active: false,
                badge: (unread > 0).then(|| if unread > 99 { "99+".into() } else { unread.to_string() }),
            }),
            // Always the crossed bell (lit while on), so it isn't taken for the notifications'.
            "dnd" => Some(ToolView::new(BELL_OFF, state.dnd)),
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
        // Pictures sent along are drawn from irin's store by id.
        let sent = |id: u32| cx.notification_images.contains_key(&id);
        let children = self.page_for(&cx.services.notifications, cx, &sent);
        Some(Node::Column { gap: Some(Num(10.0)), align: Align::Default, children })
    }

    /// The first page of the history is read back the first time the page shows.
    fn page_visible(&mut self, visible: bool, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let state = &cx.services.notifications;
        if visible && state.history.is_empty() && state.history_more {
            out.push(act(NotifyAction::HistoryMore));
        }
        if !visible {
            self.confirm_clear = false;
            self.rules = false;
            self.chooser = None;
        }
    }

    /// `rules`: the rules; `rules:<app>`: with that app's modes open, and a filter for it ready.
    fn open_at(&mut self, arg: &str, _cx: &Cx<'_>, _out: &mut Vec<Effect>) {
        if let Some(rest) = arg.strip_prefix("rules") {
            self.rules = true;
            let app = rest.strip_prefix(':').filter(|k| !k.is_empty()).map(str::to_string);
            self.chooser = app.clone();
            if app.is_some() {
                self.draft_app = app;
            }
        }
    }

    fn event(&mut self, event: UiEvent, cx: &Cx<'_>, out: &mut Vec<Effect>) {
        // A second press deletes the history; anything else in between takes it back.
        let confirming = std::mem::take(&mut self.confirm_clear);
        let config = &cx.config.notifications;
        let edit = |edits: Vec<ConfigEdit>| Effect::EditConfig(edits);
        match event {
            UiEvent::Select { id, index } if id.starts_with("appmode:") => {
                let key = &id["appmode:".len()..];
                if let Some(&mode) = NotifyMode::ALL.get(index) {
                    out.push(edit(app_mode_edits(&config.app, &cx.services.notifications.for_app(key), mode)));
                }
            }
            UiEvent::Select { id, index } if id.starts_with("rulemode:") => {
                if let Some(&mode) = NotifyMode::ALL.get(index) {
                    let name = &id["rulemode:".len()..];
                    out.push(edit(vec![ConfigEdit::set_in(&["notifications", "rule"], ("name", name), "mode", EditValue::Str(mode.name().into()))]));
                }
            }
            UiEvent::Select { id, index } if id == "filter-mode" => {
                if let Some(&mode) = NotifyMode::ALL.get(index) {
                    self.draft_mode = mode;
                }
            }
            UiEvent::Step { id, delta } if id == "filter-app" => {
                // Any app, then each one known, round and round.
                let mut choices: Vec<Option<String>> = vec![None];
                choices.extend(Self::known_apps(cx, None).iter().map(|n| Some(n.app_key())));
                let at = choices.iter().position(|c| *c == self.draft_app).unwrap_or(0) as i64;
                let next = (at + i64::from(delta)).rem_euclid(choices.len() as i64) as usize;
                self.draft_app = choices[next].clone();
            }
            UiEvent::Submit { id, text } if id == "filter-text" => {
                let text = text.expose().trim().to_string();
                if !text.is_empty() || self.draft_app.is_some() {
                    out.push(edit(filter_edits(&config.rule, self.draft_app.as_deref(), &text, self.draft_mode)));
                }
            }
            UiEvent::Item { list, key } if list == "apps" => {
                self.chooser = if self.chooser.as_deref() == Some(key.as_str()) { None } else { Some(key) };
            }
            UiEvent::Item { list, key } if list == "rules" => {
                self.rule_open = if self.rule_open.as_deref() == Some(key.as_str()) { None } else { Some(key) };
            }
            UiEvent::Toggle { id, value } if id == "dnd" => out.push(act(NotifyAction::Dnd(Some(value)))),
            UiEvent::Toggle { id, value } if id == "keep" => {
                out.push(Effect::EditConfig(vec![ConfigEdit::set(&["notifications", "keep_history"], EditValue::Bool(value))]));
            }
            UiEvent::Item { list, key } if list == "history" => {
                self.history_open = if self.history_open.as_deref() == Some(key.as_str()) { None } else { Some(key) };
            }
            UiEvent::Submit { id, text } => {
                if let Some(n) = id.strip_prefix("reply:").and_then(|n| n.parse().ok()) {
                    out.push(act(NotifyAction::Reply(n, text)));
                }
            }
            UiEvent::Click { id } => match id.as_str() {
                "clear" => out.push(act(NotifyAction::Clear(None))),
                "read-all" => out.push(act(NotifyAction::MarkRead(None))),
                "take-over" => out.push(act(NotifyAction::TakeOver)),
                "older" => out.push(act(NotifyAction::HistoryMore)),
                "rules" => self.rules = true,
                "back" => {
                    self.rules = false;
                    self.chooser = None;
                }
                "clear-history" if confirming => out.push(act(NotifyAction::ClearHistory)),
                "clear-history" => self.confirm_clear = true,
                _ => {
                    if let Some(key) = id.strip_prefix("gear:") {
                        self.chooser = if self.chooser.as_deref() == Some(key) { None } else { Some(key.to_string()) };
                    } else if let Some(key) = id.strip_prefix("rules:") {
                        self.rules = true;
                        self.chooser = Some(key.to_string());
                        self.draft_app = Some(key.to_string());
                    } else if let Some(name) = id.strip_prefix("ruledel:") {
                        out.push(edit(vec![ConfigEdit::remove_in(&["notifications", "rule"], ("name", name))]));
                        self.rule_open = None;
                    } else if let Some(key) = id.strip_prefix("read:") {
                        out.push(act(NotifyAction::MarkRead(Some(key.to_string()))));
                    } else if let Some(key) = id.strip_prefix("clear-app:") {
                        out.push(act(NotifyAction::Clear(Some(key.to_string()))));
                    } else if let Some(key) = id.strip_prefix("expand:") {
                        self.expanded.insert(key.to_string());
                    } else if let Some(key) = id.strip_prefix("collapse:") {
                        self.expanded.remove(key);
                    } else if let Some(n) = id.strip_prefix("close:").and_then(|n| n.parse().ok()) {
                        out.push(act(NotifyAction::Dismiss(Some(n))));
                    } else if let Some((n, key)) = id.strip_prefix("act:").and_then(|rest| rest.split_once(':'))
                        && let Ok(n) = n.parse()
                    {
                        out.push(act(NotifyAction::Invoke(n, key.to_string())));
                    }
                }
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every button id in a tree.
    fn buttons(node: &Node, out: &mut Vec<String>) {
        match node {
            Node::Button { id, .. } => out.push(id.clone()),
            Node::Column { children, .. } | Node::Row { children, .. } | Node::Grid { children, .. } | Node::Strip { children, .. } => {
                children.iter().for_each(|c| buttons(c, out))
            }
            Node::Card { child, .. } | Node::Scroll { child, .. } => buttons(child, out),
            Node::List { items, .. } => items.iter().filter_map(|i| i.expanded.as_deref()).for_each(|c| buttons(c, out)),
            _ => {}
        }
    }

    fn ids_of(node: &Node) -> Vec<String> {
        let mut ids = Vec::new();
        buttons(node, &mut ids);
        ids
    }

    fn from(app: &str, id: u32) -> Notification {
        Notification { id, app_name: app.into(), summary: format!("#{id}"), ..Default::default() }
    }

    #[test]
    fn the_default_action_opens_it_and_isnt_a_button() {
        let n = Notification {
            id: 3,
            actions: vec![("default".into(), "".into()), ("archive".into(), "Archive".into()), ("inline-reply".into(), "Reply".into())],
            ..Default::default()
        };
        assert_eq!(ids_of(&entry(&n, chrono::Local::now())), ["act:3:default", "close:3", "send:3", "act:3:archive"]);
    }

    #[test]
    fn groups_keep_newest_first_order() {
        let list = [from("Chat", 5), from("Mail", 4), from("Chat", 3), from("chat", 2)];
        let groups = grouped(&list, Notification::app_key);
        let shape: Vec<(String, Vec<u32>)> = groups.iter().map(|(k, m)| (k.clone(), m.iter().map(|n| n.id).collect())).collect();
        assert_eq!(shape, [("chat".to_string(), vec![5, 3, 2]), ("mail".to_string(), vec![4])]);
    }

    #[test]
    fn a_collapsed_group_shows_two_and_a_line_for_the_rest() {
        let list = [from("Chat", 5), from("Chat", 4), from("Chat", 3)];
        let items: Vec<&Notification> = list.iter().collect();
        let none = |_: u32| false;
        let closed = ids_of(&group_card("chat", &items, false, None, chrono::Local::now(), &none, None));
        assert_eq!(closed, ["gear:chat", "read:chat", "clear-app:chat", "close:5", "close:4", "expand:chat"]);
        let open = ids_of(&group_card("chat", &items, true, None, chrono::Local::now(), &none, None));
        assert_eq!(open, ["gear:chat", "read:chat", "clear-app:chat", "close:5", "close:4", "close:3", "collapse:chat"]);
        let geared = ids_of(&group_card("chat", &items, false, Some((NotifyMode::Normal, false)), chrono::Local::now(), &none, None));
        assert_eq!(&geared[..4], ["gear:chat", "read:chat", "clear-app:chat", "rules:chat"], "the chooser's More… under the header");
    }

    #[test]
    fn the_history_is_an_item_per_app() {
        let records: Vec<NotifyRecord> = [from("Chat", 5), from("Mail", 4), from("Chat", 3)]
            .iter()
            .map(|n| NotifyRecord::of(n, crate::services::state::ReadHow::Dismissed, 0, None))
            .collect();
        let items = history_items(&records, Some("chat"), chrono::Local::now());
        let shape: Vec<(&str, Option<&str>, bool)> = items.iter().map(|i| (i.key.as_str(), i.trailing.as_deref(), i.expanded.is_some())).collect();
        assert_eq!(shape, [("chat", Some("2"), true), ("mail", Some("1"), false)]);
    }

    /// A plugin context over `config` and `services`, for driving the page.
    fn with_cx<R>(config: &crate::config::Config, services: &crate::services::state::ServicesState, f: impl FnOnce(&Cx<'_>) -> R) -> R {
        let (sysinfo, levels) = (Default::default(), Default::default());
        let cx = Cx {
            now: chrono::Local::now(),
            config,
            sysinfo: &sysinfo,
            procs: &Default::default(),
            levels: &levels,
            services,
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
        f(&cx)
    }

    /// The config text the page's edits leave behind.
    fn edited(effects: &[Effect]) -> crate::config::Config {
        let edits: Vec<ConfigEdit> = effects.iter().flat_map(|e| if let Effect::EditConfig(edits) = e { edits.clone() } else { Vec::new() }).collect();
        crate::config::Config::parse(&crate::config::edit::apply("", &edits).unwrap(), None).unwrap()
    }

    #[test]
    fn modes_and_filters_edit_the_config() {
        let config = crate::config::Config::default();
        let mut services = crate::services::state::ServicesState::default();
        services.notifications.list.push(Notification { id: 1, app_name: "Slack".into(), desktop_entry: Some("slack".into()), expire_timeout: -1, ..Default::default() });
        with_cx(&config, &services, |cx| {
            let mut page = Notifications::new();
            let mut out = Vec::new();
            page.open_at("rules:slack", cx, &mut out);
            assert!(page.rules && page.chooser.as_deref() == Some("slack") && page.draft_app.as_deref() == Some("slack"));
            let ids = ids_of(&Node::column(page.rules_page(cx)));
            assert!(ids.contains(&"back".to_string()) && ids.contains(&"add-filter".to_string()));

            page.event(UiEvent::Select { id: "appmode:slack".into(), index: 0 }, cx, &mut out);
            assert_eq!(edited(&out).notifications.app[0].mode, NotifyMode::Mute, "Mute, the first of the four");

            let mut out = Vec::new();
            page.event(UiEvent::Select { id: "filter-mode".into(), index: 3 }, cx, &mut out);
            page.event(UiEvent::Submit { id: "filter-text".into(), text: crate::secret::Secret::new("standup".to_string()) }, cx, &mut out);
            let rule = &edited(&out).notifications.rule[0];
            assert_eq!((rule.name.as_deref(), rule.mode), (Some("slack: standup"), NotifyMode::Stationary));

            let mut out = Vec::new();
            page.event(UiEvent::Step { id: "filter-app".into(), delta: 1 }, cx, &mut out);
            assert_eq!(page.draft_app, None, "after Slack comes Any app again");
            page.event(UiEvent::Submit { id: "filter-text".into(), text: crate::secret::Secret::new(" ".to_string()) }, cx, &mut out);
            assert!(out.is_empty(), "nothing to match: no rule");

            page.event(UiEvent::Click { id: "ruledel:x".into() }, cx, &mut out);
            assert!(matches!(out.as_slice(), [Effect::EditConfig(e)] if matches!(e.as_slice(), [ConfigEdit::RemoveIn { .. }])));
            page.page_visible(false, cx, &mut Vec::new());
            assert!(!page.rules, "back to the notifications next time");
        });
    }

    #[test]
    fn clicks_become_actions() {
        let mut page = Notifications::new();
        let config = crate::config::Config::default();
        let services = Default::default();
        let (sysinfo, levels) = (Default::default(), Default::default());
        let cx = Cx {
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
        let click = |page: &mut Notifications, id: &str| {
            let mut out = Vec::new();
            page.event(UiEvent::Click { id: id.into() }, &cx, &mut out);
            out
        };
        let action = |effects: Vec<Effect>| match effects.as_slice() {
            [Effect::Action(Action::Notifications(a))] => Some(a.clone()),
            _ => None,
        };
        assert_eq!(action(click(&mut page, "read:chat")), Some(NotifyAction::MarkRead(Some("chat".into()))));
        assert_eq!(action(click(&mut page, "clear-app:chat")), Some(NotifyAction::Clear(Some("chat".into()))));
        assert_eq!(action(click(&mut page, "older")), Some(NotifyAction::HistoryMore));
        assert!(click(&mut page, "clear-history").is_empty(), "the first press only asks");
        assert_eq!(action(click(&mut page, "clear-history")), Some(NotifyAction::ClearHistory));
        click(&mut page, "clear-history");
        click(&mut page, "older");
        assert!(click(&mut page, "clear-history").is_empty(), "something in between takes the question back");
        click(&mut page, "expand:chat");
        assert!(page.expanded.contains("chat"));
        let mut out = Vec::new();
        page.event(UiEvent::Toggle { id: "keep".into(), value: false }, &cx, &mut out);
        assert!(matches!(out.as_slice(), [Effect::EditConfig(edits)] if edits.len() == 1));
    }
}
