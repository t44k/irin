//! Weather: a widget, a home card and the page (current conditions, the next hours, the week),
//! where the place and units can be changed.

use crate::config::WeatherUnits;
use crate::config::edit::{ConfigEdit, EditValue};
use crate::irinmenu::plugin::{Cx, Effect, Plugin, PluginInfo, WidgetSpec, WidgetView};
use crate::services::weather::{WeatherState, describe, glyph};
use crate::ui::node::{Align, Item, Node, Num, TextStyle, UiEvent, Variant};

const REFRESH: &str = "\u{f0450}";

/// Fetches the forecast now; "Updating…" while it's on its way.
fn refresh_button(fetching: bool) -> Node {
    if fetching {
        return Node::styled("Updating…", TextStyle::Small);
    }
    Node::Button {
        id: "refresh".into(),
        label: Some("Refresh".into()),
        glyph: Some(REFRESH.into()),
        variant: Variant::Ghost,
        vertical: false,
        enabled: true,
        countdown: None,
        submit: None,
        color: None,
        text_color: None,
    }
}

fn degrees(value: f64) -> String {
    format!("{}°", value.round() as i64)
}

/// "Mon", from a "2026-11-30" date.
fn weekday(date: &str, today: &str) -> String {
    if date == today {
        return "Today".into();
    }
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").map(|d| d.format("%a").to_string()).unwrap_or_else(|_| date.into())
}

pub struct Weather {
    info: PluginInfo,
}

impl Weather {
    pub fn new() -> Weather {
        Weather {
            info: PluginInfo {
                id: "weather".into(),
                title: "Weather".into(),
                glyph: "\u{f0595}".into(),
                page: true,
                widgets: vec![WidgetSpec::new("weather", "Weather")],
            },
        }
    }
}

fn current_block(w: &WeatherState) -> Node {
    let (description, _, _) = describe(w.current.code);
    let speed = if w.imperial { "mph" } else { "km/h" };
    let today = w.daily.first();
    let mut facts = vec![
        format!("Feels like {}", degrees(w.current.feels_like)),
        format!("Humidity {}%", w.current.humidity.round()),
        format!("Wind {} {speed}", w.current.wind.round()),
    ];
    if w.current.uv > 0.0 {
        facts.push(format!("UV {:.0}", w.current.uv));
    }
    if let Some(day) = today {
        facts.push(format!("Sun {}–{}", day.sunrise, day.sunset));
    }
    Node::card(Node::Column {
        gap: Some(Num(8.0)),
        align: Align::Default,
        children: vec![
            Node::row(vec![
                Node::Glyph { glyph: glyph(w.current.code, w.current.is_day).into(), size: Some(Num(40.0)), color: Some("primary".into()) },
                Node::column(vec![
                    Node::styled(degrees(w.current.temperature), TextStyle::Big),
                    Node::styled(
                        match today {
                            Some(day) => format!("{description} · H {} L {}", degrees(day.max), degrees(day.min)),
                            None => description.to_string(),
                        },
                        TextStyle::Small,
                    ),
                ]),
            ]),
            Node::Label { text: facts.join(" · "), style: TextStyle::Small, color: None, wrap: true },
        ],
    })
}

impl Plugin for Weather {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        if id != "weather" {
            return None;
        }
        let w = cx.services.weather.as_ref()?;
        Some(WidgetView::glyph(glyph(w.current.code, w.current.is_day)).with_text(degrees(w.current.temperature)))
    }

    fn card(&self, cx: &Cx<'_>) -> Option<Node> {
        let w = cx.services.weather.as_ref()?;
        let (description, _, _) = describe(w.current.code);
        let mut details = description.to_string();
        if let Some(day) = w.daily.first() {
            details = format!("{details} · H {} L {}", degrees(day.max), degrees(day.min));
        }
        Some(Node::card(Node::row(vec![
            Node::Glyph { glyph: glyph(w.current.code, w.current.is_day).into(), size: Some(Num(30.0)), color: Some("primary".into()) },
            Node::column(vec![
                Node::styled(format!("{} {}", degrees(w.current.temperature), w.place.split(',').next().unwrap_or("")), TextStyle::Title),
                Node::styled(details, TextStyle::Small),
            ]),
        ])))
    }

    fn page(&self, cx: &Cx<'_>) -> Option<Node> {
        let config = cx.config.weather();
        let mut children = Vec::new();
        let fetching = cx.services.weather_fetching;
        match &cx.services.weather {
            Some(w) => {
                let minutes = w.age().as_secs() / 60;
                let age = match minutes {
                    0 => "just now".to_string(),
                    m if m < 120 => format!("{m} min ago"),
                    m => format!("{} h ago", m / 60),
                };
                let stale = minutes > config.refresh_minutes.max(5) * 3;
                children.push(Node::Row {
                    gap: None,
                    align: Align::Center,
                    children: vec![
                        Node::Label {
                            text: format!("{} · updated {age}{}", w.place, if stale { " (offline?)" } else { "" }),
                            style: TextStyle::Small,
                            color: stale.then(|| "error".into()),
                            wrap: false,
                        },
                        Node::spacer(),
                        refresh_button(fetching),
                    ],
                });
                children.push(current_block(w));
                let today = w.daily.first().map(|d| d.date.clone()).unwrap_or_default();
                // Every hour of the forecast, scrolled sideways; a new day starts with its name.
                let hours: Vec<Node> = w
                    .hourly
                    .iter()
                    .enumerate()
                    .map(|(i, h)| {
                        let (when, color) = match i {
                            0 => ("Now".to_string(), None),
                            _ if h.time == "00:00" && !h.day.is_empty() => (weekday(&h.day, &today), Some("primary".into())),
                            _ => (h.time.clone(), None),
                        };
                        Node::Column {
                            gap: Some(Num(2.0)),
                            align: Align::Center,
                            children: vec![
                                Node::Label { text: when, style: TextStyle::Small, color, wrap: false },
                                Node::Glyph { glyph: glyph(h.code, h.is_day).into(), size: Some(Num(18.0)), color: None },
                                Node::label(degrees(h.temperature)),
                                Node::styled(if h.rain > 0 { format!("{}%", h.rain) } else { " ".into() }, TextStyle::Small),
                            ],
                        }
                    })
                    .collect();
                if !hours.is_empty() {
                    children.push(Node::Strip { id: "hours".into(), cell: Num(48.0), gap: Some(Num(4.0)), children: hours });
                }
                let days: Vec<Item> = w
                    .daily
                    .iter()
                    .take(7)
                    .map(|d| Item {
                        key: d.date.clone(),
                        title: weekday(&d.date, &today),
                        subtitle: Some(if d.rain > 0 { format!("{} · rain {}%", describe(d.code).0, d.rain) } else { describe(d.code).0.into() }),
                        glyph: Some(glyph(d.code, true).into()),
                        trailing: Some(format!("{} / {}", degrees(d.max), degrees(d.min))),
                        active: false,
                        expanded: None,
                    })
                    .collect();
                children.push(Node::List { id: "days".into(), items: days });
            }
            None if config.location.is_none() && config.latitude.is_none() => {
                children.push(Node::styled("Where are you? Type a place below.", TextStyle::Dim));
            }
            None if fetching => children.push(Node::styled("Fetching the forecast…", TextStyle::Dim)),
            None => children.push(Node::Row {
                gap: None,
                align: Align::Center,
                children: vec![Node::styled("No forecast yet.", TextStyle::Dim), Node::spacer(), refresh_button(false)],
            }),
        }
        children.push(Node::Separator);
        children.push(Node::Input {
            id: "place".into(),
            placeholder: config.location.clone().unwrap_or_else(|| "City, country".into()),
            secret: false,
        });
        children.push(Node::row(vec![
            Node::label("Units"),
            Node::Segmented {
                id: "units".into(),
                options: vec!["°C, km/h".into(), "°F, mph".into()],
                selected: Some(usize::from(config.units == WeatherUnits::Imperial)),
            },
        ]));
        Some(Node::Column { gap: Some(Num(12.0)), align: Align::Default, children })
    }

    fn event(&mut self, event: UiEvent, _cx: &Cx<'_>, out: &mut Vec<Effect>) {
        match event {
            UiEvent::Submit { id, text } if id == "place" && !text.expose().trim().is_empty() => {
                out.push(Effect::Action(crate::config::Action::Weather(Some(text.expose().trim().to_string()))));
            }
            UiEvent::Click { id } if id == "refresh" => out.push(Effect::Action(crate::config::Action::Weather(None))),
            UiEvent::Select { id, index } if id == "units" => {
                let units = if index == 1 { "imperial" } else { "metric" };
                out.push(Effect::EditConfig(vec![ConfigEdit::set(&["plugins", "weather", "units"], EditValue::Str(units.into()))]));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn days() {
        assert_eq!(super::weekday("2026-11-30", "2026-11-29"), "Mon");
        assert_eq!(super::weekday("2026-11-29", "2026-11-29"), "Today");
        assert_eq!(super::degrees(-0.4), "0°");
    }
}
