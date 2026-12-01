//! How each notification is delivered: muted, for a moment, under the bell, or until dismissed.
//!
//! - `[[notifications.rule]]`: by app and content (regular expressions), checked first, the
//!   first one that matches wins. The rules page writes them with a `name`.
//! - `[[notifications.app]]`: an app's mode, what the gear on a notification sets.
//! - Otherwise its hints decide: critical ones and those that never expire stay on screen,
//!   transient ones show for a moment, the rest wait under the bell.

use anyhow::Context;
use regex::Regex;
use serde::Deserialize;

use super::edit::{ConfigEdit, EditValue};
use crate::services::state::{Notification, NotifyMode, Urgency};

/// An app's mode (`[[notifications.app]]`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotifyAppConfig {
    /// The app: its desktop entry or name, any case.
    #[serde(rename = "match")]
    pub matcher: String,
    pub mode: NotifyMode,
}

/// A rule by app and content (`[[notifications.rule]]`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotifyRuleConfig {
    /// How the rules page shows it, and finds it again to change it.
    #[serde(default)]
    pub name: Option<String>,
    /// Regular expressions: the app (its name, desktop entry or shown name), the summary, the
    /// body, either of them (`text`).
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    /// A category ("im"), matching its subcategories too ("im.received").
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub urgency: Option<Urgency>,
    pub mode: NotifyMode,
}

/// A rule ready to match.
#[derive(Debug, Clone)]
pub struct NotifyRule {
    app: Option<Regex>,
    summary: Option<Regex>,
    body: Option<Regex>,
    text: Option<Regex>,
    category: Option<String>,
    urgency: Option<Urgency>,
    pub mode: NotifyMode,
}

impl NotifyRule {
    pub fn matches(&self, n: &Notification) -> bool {
        let app = |re: &Regex| {
            [Some(n.app_name.as_str()), n.desktop_entry.as_deref(), n.display_name.as_deref(), n.plugin.as_deref()]
                .into_iter()
                .flatten()
                .any(|s| re.is_match(s))
        };
        let category = |wanted: &String| {
            n.category.as_deref().is_some_and(|c| c == wanted || c.strip_prefix(wanted.as_str()).is_some_and(|rest| rest.starts_with('.')))
        };
        self.app.as_ref().is_none_or(app)
            && self.summary.as_ref().is_none_or(|re| re.is_match(&n.summary))
            && self.body.as_ref().is_none_or(|re| re.is_match(&n.body))
            && self.text.as_ref().is_none_or(|re| re.is_match(&format!("{}\n{}", n.summary, n.body)))
            && self.category.as_ref().is_none_or(category)
            && self.urgency.is_none_or(|u| n.urgency == u)
    }

    /// It matches the app alone (so it decides for all of that app's notifications).
    fn app_only(&self) -> bool {
        self.app.is_some() && self.summary.is_none() && self.body.is_none() && self.text.is_none() && self.category.is_none() && self.urgency.is_none()
    }
}

/// The rules ready to match; a bad regular expression is an error.
pub fn compile_rules(rules: &[NotifyRuleConfig]) -> anyhow::Result<Vec<NotifyRule>> {
    let regex = |re: &Option<String>| -> anyhow::Result<Option<Regex>> {
        re.as_deref().map(|re| Regex::new(re).with_context(|| format!("notifications rule regex `{re}`"))).transpose()
    };
    rules
        .iter()
        .map(|rule| {
            Ok(NotifyRule {
                app: regex(&rule.app)?,
                summary: regex(&rule.summary)?,
                body: regex(&rule.body)?,
                text: regex(&rule.text)?,
                category: rule.category.clone().filter(|c| !c.is_empty()),
                urgency: rule.urgency,
                mode: rule.mode,
            })
        })
        .collect()
}

/// An app name as entries are matched by: lowercase, without its ".desktop".
fn normal(name: &str) -> String {
    let name = name.trim();
    name.strip_suffix(".desktop").unwrap_or(name).to_lowercase()
}

/// The `[[notifications.app]]` entry for the app of `n`, matched by its key, name, desktop entry
/// or shown name in any case.
pub fn app_entry<'a>(apps: &'a [NotifyAppConfig], n: &Notification) -> Option<&'a NotifyAppConfig> {
    let names: Vec<String> = [Some(n.app_key()), Some(normal(&n.app_name)), n.desktop_entry.as_deref().map(normal), n.display_name.as_deref().map(normal)]
        .into_iter()
        .flatten()
        .filter(|name| !name.is_empty())
        .collect();
    apps.iter().find(|app| names.contains(&normal(&app.matcher)))
}

/// The mode a notification gets when no rule or app says: critical ones and those that never
/// expire stay on screen, transient ones show for a moment, the rest wait under the bell.
pub fn default_mode(n: &Notification) -> NotifyMode {
    if let Some(mode) = n.requested_mode {
        mode
    } else if n.urgency == Urgency::Critical || n.expire_timeout == 0 {
        NotifyMode::Stationary
    } else if n.transient {
        NotifyMode::Temporary
    } else {
        NotifyMode::Normal
    }
}

/// How `n` is delivered: the first rule that matches, else its app's entry, else its hints. A
/// critical one always shows and stays, unless the rule deciding names critical ones.
pub fn delivery(rules: &[NotifyRule], apps: &[NotifyAppConfig], n: &Notification) -> NotifyMode {
    let (mode, names_critical) = match rules.iter().find(|r| r.matches(n)) {
        Some(rule) => (rule.mode, rule.urgency == Some(Urgency::Critical)),
        None => (app_entry(apps, n).map_or_else(|| default_mode(n), |app| app.mode), false),
    };
    if n.urgency == Urgency::Critical && !names_critical { NotifyMode::Stationary } else { mode }
}

/// The mode the gear shows for the app of `n`: its entry's (Normal without one), and whether a
/// rule matching the app alone decides instead.
pub fn app_mode(rules: &[NotifyRule], apps: &[NotifyAppConfig], n: &Notification) -> (NotifyMode, bool) {
    let overridden = rules.iter().any(|r| r.app_only() && r.matches(n));
    (app_entry(apps, n).map_or(NotifyMode::Normal, |app| app.mode), overridden)
}

/// The edits giving the app of `n` the mode `mode`: Normal (the default) takes its entry out; an
/// entry written by hand keeps its spelling.
pub fn app_mode_edits(apps: &[NotifyAppConfig], n: &Notification, mode: NotifyMode) -> Vec<ConfigEdit> {
    let matcher = app_entry(apps, n).map_or_else(|| n.app_key(), |app| app.matcher.clone());
    if mode == NotifyMode::Normal {
        return vec![ConfigEdit::remove_in(&["notifications", "app"], ("match", &matcher))];
    }
    vec![ConfigEdit::set_in(&["notifications", "app"], ("match", &matcher), "mode", EditValue::Str(mode.name().into()))]
}

/// The edits adding a rule: notifications containing `text` (as typed, any case), from the app
/// `app` (its key) or any, get `mode`. Named after what it matches, kept apart from the others'
/// names.
pub fn filter_edits(existing: &[NotifyRuleConfig], app: Option<&str>, text: &str, mode: NotifyMode) -> Vec<ConfigEdit> {
    let text = text.trim();
    let base = match (app, text.is_empty()) {
        (Some(app), true) => app.to_string(),
        (Some(app), false) => format!("{app}: {text}"),
        (None, _) => format!("Any app: {text}"),
    };
    let taken = |name: &str| existing.iter().any(|r| r.name.as_deref() == Some(name));
    let name = (1..).map(|i| if i == 1 { base.clone() } else { format!("{base} ({i})") }).find(|n| !taken(n)).unwrap_or(base);
    let array = ["notifications", "rule"];
    let mut edits = vec![ConfigEdit::set_in(&array, ("name", &name), "mode", EditValue::Str(mode.name().into()))];
    if let Some(app) = app {
        edits.push(ConfigEdit::set_in(&array, ("name", &name), "app", EditValue::Str(format!("(?i)^{}$", regex::escape(app)))));
    }
    if !text.is_empty() {
        edits.push(ConfigEdit::set_in(&array, ("name", &name), "text", EditValue::Str(format!("(?i){}", regex::escape(text)))));
    }
    edits
}

/// A rule as the rules page lists it: its name, else what it matches.
pub fn rule_label(rule: &NotifyRuleConfig) -> String {
    if let Some(name) = rule.name.as_deref().filter(|n| !n.is_empty()) {
        return name.to_string();
    }
    let parts: Vec<String> = [("app", &rule.app), ("summary", &rule.summary), ("body", &rule.body), ("text", &rule.text), ("category", &rule.category)]
        .into_iter()
        .filter_map(|(key, value)| value.as_ref().map(|v| format!("{key} {v}")))
        .collect();
    if parts.is_empty() { "Every notification".into() } else { parts.join(", ") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn config(toml: &str) -> Config {
        Config::parse(toml, None).unwrap()
    }

    fn mode_of(config: &Config, n: &Notification) -> NotifyMode {
        delivery(&config.compiled.notify_rules, &config.notifications.app, n)
    }

    fn from(app: &str, summary: &str) -> Notification {
        Notification { app_name: app.into(), summary: summary.into(), expire_timeout: -1, ..Default::default() }
    }

    #[test]
    fn rules_parse_and_bad_ones_are_refused() {
        let ok = config("[[notifications.rule]]\nname = \"x\"\napp = \"(?i)slack\"\nmode = \"mute\"\n[[notifications.app]]\nmatch = \"Firefox\"\nmode = \"temporary\"\n");
        assert_eq!((ok.compiled.notify_rules.len(), ok.notifications.app.len()), (1, 1));
        assert!(Config::parse("[[notifications.rule]]\napp = \"(\"\nmode = \"mute\"\n", None).is_err(), "a bad regex");
        assert!(Config::parse("[[notifications.rule]]\napp = \"x\"\n", None).is_err(), "no mode");
        assert!(Config::parse("[[notifications.rule]]\nmode = \"loud\"\n", None).is_err(), "no such mode");
        assert!(Config::parse("[[notifications.app]]\nmatch = \"x\"\nmode = \"mute\"\ncolor = 1\n", None).is_err(), "an unknown key");
    }

    #[test]
    fn rules_come_first_then_apps_then_hints() {
        let c = config(
            "[[notifications.rule]]\ntext = \"(?i)meeting\"\nmode = \"stationary\"\n\
             [[notifications.rule]]\ncategory = \"im\"\nmode = \"temporary\"\n\
             [[notifications.app]]\nmatch = \"slack\"\nmode = \"mute\"\n",
        );
        assert_eq!(mode_of(&c, &from("Slack", "lunch?")), NotifyMode::Mute, "by app, any case");
        assert_eq!(mode_of(&c, &from("Slack", "Meeting at 3")), NotifyMode::Stationary, "a rule wins over the app");
        assert_eq!(mode_of(&c, &Notification { body: "the meeting".into(), ..from("Mail", "x") }), NotifyMode::Stationary, "text covers the body");
        assert_eq!(mode_of(&c, &Notification { category: Some("im.received".into()), ..from("Chat", "hi") }), NotifyMode::Temporary, "a subcategory");
        assert_eq!(mode_of(&c, &Notification { category: Some("imaginary".into()), ..from("Chat", "hi") }), NotifyMode::Normal, "not a subcategory");
        assert_eq!(mode_of(&c, &Notification { desktop_entry: Some("Slack.desktop".into()), ..from("", "x") }), NotifyMode::Mute, "by desktop entry");
        assert_eq!(mode_of(&c, &from("Mail", "hello")), NotifyMode::Normal);
    }

    #[test]
    fn hints_decide_without_rules() {
        let c = Config::default();
        assert_eq!(mode_of(&c, &Notification { expire_timeout: 0, ..from("a", "b") }), NotifyMode::Stationary);
        assert_eq!(mode_of(&c, &Notification { transient: true, ..from("a", "b") }), NotifyMode::Temporary);
        assert_eq!(mode_of(&c, &Notification { expire_timeout: -1, ..from("a", "b") }), NotifyMode::Normal);
    }

    #[test]
    fn critical_ones_stay_unless_a_rule_names_them() {
        let critical = Notification { urgency: Urgency::Critical, ..from("Battery", "Low") };
        let muted = config("[[notifications.app]]\nmatch = \"battery\"\nmode = \"mute\"\n");
        assert_eq!(mode_of(&muted, &critical), NotifyMode::Stationary, "a per-app mute doesn't swallow it");
        let named = config("[[notifications.rule]]\napp = \"Battery\"\nurgency = \"critical\"\nmode = \"temporary\"\n");
        assert_eq!(mode_of(&named, &critical), NotifyMode::Temporary);
    }

    #[test]
    fn the_gear_writes_the_apps_entry() {
        let n = Notification { desktop_entry: Some("org.mozilla.firefox".into()), ..from("Firefox", "x") };
        let edits = app_mode_edits(&[], &n, NotifyMode::Mute);
        let text = crate::config::edit::apply("", &edits).unwrap();
        let c = config(&text);
        assert_eq!(c.notifications.app, [NotifyAppConfig { matcher: "org.mozilla.firefox".into(), mode: NotifyMode::Mute }]);
        assert_eq!(app_mode(&c.compiled.notify_rules, &c.notifications.app, &n), (NotifyMode::Mute, false));
        // An entry written by hand keeps its spelling; Normal takes it out.
        let hand = config("[[notifications.app]]\nmatch = \"Firefox\"\nmode = \"mute\"\n");
        let edits = app_mode_edits(&hand.notifications.app, &n, NotifyMode::Stationary);
        let text = crate::config::edit::apply("[[notifications.app]]\nmatch = \"Firefox\"\nmode = \"mute\"\n", &edits).unwrap();
        assert_eq!(config(&text).notifications.app[0], NotifyAppConfig { matcher: "Firefox".into(), mode: NotifyMode::Stationary });
        let edits = app_mode_edits(&config(&text).notifications.app, &n, NotifyMode::Normal);
        assert!(config(&crate::config::edit::apply(&text, &edits).unwrap()).notifications.app.is_empty());
        // A rule about the app alone decides instead.
        let ruled = config("[[notifications.rule]]\napp = \"Firefox\"\nmode = \"stationary\"\n");
        assert_eq!(app_mode(&ruled.compiled.notify_rules, &ruled.notifications.app, &n), (NotifyMode::Normal, true));
    }

    #[test]
    fn filters_match_what_was_typed_and_keep_apart() {
        let edits = filter_edits(&[], Some("slack"), "a.b (x)", NotifyMode::Mute);
        let text = crate::config::edit::apply("", &edits).unwrap();
        let c = config(&text);
        assert_eq!(c.notifications.rule[0].name.as_deref(), Some("slack: a.b (x)"));
        assert_eq!(mode_of(&c, &from("Slack", "see A.B (X) now")), NotifyMode::Mute, "any case, dots and brackets as typed");
        assert_eq!(mode_of(&c, &from("Slack", "see aXb (x)")), NotifyMode::Normal, "a dot is a dot");
        assert_eq!(mode_of(&c, &from("Mail", "a.b (x)")), NotifyMode::Normal, "only that app");
        let again = filter_edits(&c.notifications.rule, Some("slack"), "a.b (x)", NotifyMode::Temporary);
        let text = crate::config::edit::apply(&text, &again).unwrap();
        let names: Vec<_> = config(&text).notifications.rule.iter().map(|r| r.name.clone().unwrap()).collect();
        assert_eq!(names, ["slack: a.b (x)", "slack: a.b (x) (2)"]);
        assert_eq!(rule_label(&NotifyRuleConfig { name: None, app: Some("x".into()), summary: None, body: None, text: None, category: None, urgency: None, mode: NotifyMode::Mute }), "app x");
    }
}
