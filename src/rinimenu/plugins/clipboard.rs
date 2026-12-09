//! Clipboard: the history of copies, with where each came from and went, to paste or copy again,
//! and a toolbar button for it. The latest copies also show under the menubar after a copy.

use crate::clipboard::Clip;
use crate::clipview::Kind;
use crate::config::Action;
use crate::config::action::{ClipAction, ClipRef};
use crate::rinimenu::plugin::{Cx, Effect, Plugin, PluginInfo, ToolSpec, ToolView, WidgetInput};
use crate::services::state::age_label;
use crate::ui::node::{Align, Node, Num, TextStyle, UiEvent, Variant};

const CLIPBOARD: &str = "\u{f0147}";
const REMOVE: &str = "\u{f0156}";
/// Lines of a long copy shown on its card.
const LINES: usize = 6;

fn act(action: ClipAction) -> Effect {
    Effect::Action(Action::Clipboard(action))
}

fn button(id: String, label: &str, variant: Variant) -> Node {
    Node::Button { id, label: Some(label.into()), glyph: None, variant, vertical: false, enabled: true, countdown: None, submit: None, color: None, text_color: None }
}

/// The first lines of `text`, cut short.
fn excerpt(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().take(LINES).collect();
    let more = text.lines().count() > LINES;
    let mut out: String = lines.iter_mut().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n");
    if out.chars().count() > 600 {
        out = out.chars().take(600).collect();
        out.push('…');
    } else if more {
        out.push_str("\n…");
    }
    out
}

/// A copy as a card: its text or picture, where it came from and went, and what to do with it.
fn card(clip: &Clip, current: bool, picture: bool, now: chrono::DateTime<chrono::Local>) -> Node {
    let mut children = Vec::new();
    if picture {
        children.push(Node::Image { src: format!("clip:{}", clip.id), size: Num(96.0), round: false });
    }
    // Markup indented, JSON pretty-printed, a password as dots.
    match &clip.shown {
        Some(shown) => {
            let text = if shown.kind == Kind::Secret { shown.summary.clone() } else { excerpt(&shown.peek.join("\n")) };
            children.push(Node::Label { text, style: TextStyle::Body, color: None, wrap: true });
        }
        None if !picture => children.push(Node::styled(if clip.image { "A picture" } else { "Data" }, TextStyle::Dim)),
        None => {}
    }
    let mut detail: Vec<String> = clip.shown.as_ref().and_then(|s| s.kind.label()).map(String::from).into_iter().collect();
    detail.push(format!("from {}", clip.source.as_deref().unwrap_or("an app")));
    detail.push(age_label(clip.copied_at, now));
    if current {
        detail.push("on the clipboard".into());
    }
    children.push(Node::styled(detail.join(" · "), TextStyle::Small));
    let pasted = clip.pasted_into();
    if !pasted.is_empty() {
        children.push(Node::styled(format!("pasted into {}", pasted.join(", ")), TextStyle::Small));
    }
    children.push(Node::row(vec![
        Node::spacer(),
        Node::Button {
            id: format!("remove:{}", clip.id),
            label: None,
            glyph: Some(REMOVE.into()),
            variant: Variant::Ghost,
            vertical: false,
            enabled: true,
            countdown: None,
            submit: None,
            color: None,
            text_color: None,
        },
        button(format!("copy:{}", clip.id), "Copy", Variant::Normal),
        button(format!("paste:{}", clip.id), "Paste", Variant::Primary),
    ]));
    Node::Card { child: Box::new(Node::Column { gap: Some(Num(6.0)), align: Align::Default, children }), fill: None, padding: None }
}

pub struct Clipboard {
    info: PluginInfo,
}

impl Clipboard {
    pub fn new() -> Clipboard {
        Clipboard {
            info: PluginInfo { id: "clipboard".into(), title: "Clipboard".into(), glyph: CLIPBOARD.into(), page: true, widgets: Vec::new() },
        }
    }
}

impl Plugin for Clipboard {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::new("clipboard", "Clipboard")]
    }

    fn tool(&self, _id: &str, _cx: &Cx<'_>) -> Option<ToolView> {
        Some(ToolView::new(CLIPBOARD, false))
    }

    fn tool_input(&mut self, _id: &str, _input: WidgetInput, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        out.push(Effect::OpenPage("clipboard".into()));
    }

    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let clipboard = cx.clipboard;
        let mut children = Vec::new();
        if !cx.config.clipboard.history {
            children.push(Node::Label {
                text: "The clipboard history is off ([clipboard] history = false).".into(),
                style: TextStyle::Dim,
                color: None,
                wrap: true,
            });
        } else if clipboard.history.is_empty() {
            children.push(Node::Label {
                text: "Nothing copied yet. Copies show here with the app they came from and the apps they were pasted into; passwords from password managers are left out.".into(),
                style: TextStyle::Dim,
                color: None,
                wrap: true,
            });
        } else {
            children.push(Node::row(vec![
                Node::styled("Recent", TextStyle::Title),
                Node::spacer(),
                button("clear".into(), "Clear", Variant::Ghost),
            ]));
            children.extend(clipboard.history.iter().take(50).map(|clip| {
                card(clip, clipboard.current == Some(clip.id), clipboard.thumbs.contains_key(&clip.id), cx.now)
            }));
        }
        Some(Node::Column { gap: Some(Num(10.0)), align: Align::Default, children })
    }

    fn event(&mut self, event: UiEvent, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        let UiEvent::Click { id } = event else { return };
        if id == "clear" {
            out.push(act(ClipAction::Clear));
            return;
        }
        let Some((verb, clip)) = id.split_once(':') else { return };
        let Ok(clip) = clip.parse::<u64>() else { return };
        let clip = ClipRef::Id(clip);
        out.push(act(match verb {
            "paste" => ClipAction::Paste(clip),
            "copy" => ClipAction::Copy(clip),
            "remove" => ClipAction::Remove(clip),
            _ => return,
        }));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_copies_are_cut_short() {
        let text = (1..=10).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        assert_eq!(super::excerpt(&text), "line 1\nline 2\nline 3\nline 4\nline 5\nline 6\n…");
        assert_eq!(super::excerpt("short"), "short");
    }
}
