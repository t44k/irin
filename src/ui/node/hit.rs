//! What can be clicked in a laid-out tree, and where.

use super::Node;
use super::layout::{Bounds, Laid};

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Button { id: String },
    /// A button that submits an input's text.
    Submit { id: String, input: String },
    Tile { id: String },
    Toggle { id: String, value: bool },
    Segment { id: String, index: usize },
    /// `track` is where the value maps from 0 to 1.
    Slider { id: String, value: f32, track: Bounds },
    Step { id: String, delta: i8 },
    Item { list: String, key: String },
    Input { id: String, secret: bool },
}

impl Target {
    /// Identifies the region across re-layouts (for hover and press state).
    pub fn key(&self) -> String {
        match self {
            Target::Button { id } | Target::Submit { id, .. } => format!("button:{id}"),
            Target::Tile { id } => format!("tile:{id}"),
            Target::Toggle { id, .. } => format!("toggle:{id}"),
            Target::Segment { id, index } => format!("segment:{id}:{index}"),
            Target::Slider { id, .. } => format!("slider:{id}"),
            Target::Step { id, delta } => format!("step:{id}:{delta}"),
            Target::Item { list, key } => format!("item:{list}:{key}"),
            Target::Input { id, .. } => format!("input:{id}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    pub bounds: Bounds,
    pub target: Target,
    pub enabled: bool,
}

/// A scrollable area: its viewport and the height of what's in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Scrollable {
    pub id: String,
    pub viewport: Bounds,
    /// How long the content is along the way it scrolls.
    pub content: f64,
    /// It scrolls sideways (a `Strip`).
    pub horizontal: bool,
}

impl Scrollable {
    /// How far it scrolls.
    pub fn range(&self) -> f64 {
        let len = if self.horizontal { self.viewport.w } else { self.viewport.h };
        (self.content - len).max(0.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Regions {
    /// What can be clicked now: cut to the scroll viewports, hidden ones left out.
    pub regions: Vec<Region>,
    /// Every region at its full size, scrolled out of sight or not (keyboard and scripts).
    pub all: Vec<Region>,
    pub scrollables: Vec<Scrollable>,
}

impl Regions {
    /// The topmost enabled-or-not region under the point.
    pub fn at(&self, x: f64, y: f64) -> Option<&Region> {
        self.regions.iter().rev().find(|r| r.bounds.contains(x, y))
    }

    pub fn by_key(&self, key: &str) -> Option<&Region> {
        self.all.iter().find(|r| r.target.key() == key)
    }

    /// The innermost area under the point scrolling sideways (or up and down).
    pub fn scrollable_at(&self, x: f64, y: f64, horizontal: bool) -> Option<&Scrollable> {
        self.scrollables.iter().rev().find(|s| s.horizontal == horizontal && s.viewport.contains(x, y))
    }
}

/// Collects the regions of `laid`, cut to the scroll viewports they are in.
pub fn regions(laid: &Laid<'_>) -> Regions {
    let mut out = Regions::default();
    collect(laid, None, &mut out);
    out
}

fn push(out: &mut Regions, clip: Option<Bounds>, bounds: Bounds, target: Target, enabled: bool) {
    out.all.push(Region { bounds, target: target.clone(), enabled });
    let bounds = match clip {
        Some(clip) => match bounds.intersect(&clip) {
            Some(b) => b,
            None => return,
        },
        None => bounds,
    };
    out.regions.push(Region { bounds, target, enabled });
}

fn collect(laid: &Laid<'_>, clip: Option<Bounds>, out: &mut Regions) {
    let b = laid.bounds;
    match laid.node {
        Node::Button { id, enabled, submit, .. } => {
            let target = match submit {
                Some(input) => Target::Submit { id: id.clone(), input: input.clone() },
                None => Target::Button { id: id.clone() },
            };
            push(out, clip, b, target, *enabled);
        }
        Node::Tile { id, .. } => push(out, clip, b, Target::Tile { id: id.clone() }, true),
        Node::Toggle { id, value, enabled, .. } => {
            push(out, clip, b, Target::Toggle { id: id.clone(), value: *value }, *enabled);
        }
        Node::Segmented { id, .. } => {
            for (index, part) in laid.parts.iter().enumerate() {
                push(out, clip, *part, Target::Segment { id: id.clone(), index }, true);
            }
        }
        Node::Slider { id, value, .. } => {
            let track = laid.parts.first().copied().unwrap_or(b);
            push(out, clip, track, Target::Slider { id: id.clone(), value: value.0, track }, true);
        }
        Node::Stepper { id, .. } => {
            for (part, delta) in laid.parts.iter().zip([-1i8, 1]) {
                push(out, clip, *part, Target::Step { id: id.clone(), delta }, true);
            }
        }
        Node::List { id, items } => {
            for (item, part) in items.iter().zip(&laid.parts) {
                push(out, clip, *part, Target::Item { list: id.clone(), key: item.key.clone() }, true);
            }
        }
        Node::Input { id, secret, .. } => push(out, clip, b, Target::Input { id: id.clone(), secret: *secret }, true),
        // A graph with an id is a button.
        Node::Graph { id: Some(id), .. } => push(out, clip, b, Target::Button { id: id.clone() }, true),
        Node::Scroll { id, .. } => {
            let viewport = match clip {
                Some(clip) => b.intersect(&clip).unwrap_or(Bounds::new(b.x, b.y, 0.0, 0.0)),
                None => b,
            };
            let content = laid.parts.first().map_or(b.h, |p| p.h);
            out.scrollables.push(Scrollable { id: id.clone(), viewport, content, horizontal: false });
            for child in &laid.children {
                collect(child, Some(viewport), out);
            }
            return;
        }
        Node::Strip { id, .. } => {
            let viewport = match clip {
                Some(clip) => b.intersect(&clip).unwrap_or(Bounds::new(b.x, b.y, 0.0, 0.0)),
                None => b,
            };
            let content = laid.parts.first().map_or(b.w, |p| p.w);
            out.scrollables.push(Scrollable { id: id.clone(), viewport, content, horizontal: true });
            for child in &laid.children {
                collect(child, Some(viewport), out);
            }
            return;
        }
        _ => {}
    }
    for child in &laid.children {
        collect(child, clip, out);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::layout::{LayoutCx, layout};
    use super::super::text::{FixedMeasure, Fonts};
    use super::super::{Item, Num};
    use super::*;
    use crate::config::UiConfig;

    #[test]
    fn regions_follow_the_layout_and_scroll_clips() {
        let items: Vec<Item> = (0..10).map(|i| Item { key: i.to_string(), title: format!("net {i}"), ..Default::default() }).collect();
        let page = Node::column(vec![
            Node::button("scan", "Scan"),
            Node::Scroll {
                id: "list".into(),
                max_height: Num(100.0),
                child: Box::new(Node::List { id: "wifi".into(), items }),
            },
        ]);
        let fonts = Fonts::new(&UiConfig::default());
        let mut scroll = HashMap::new();
        let mut measure = FixedMeasure;
        let laid = layout(&page, 0.0, 0.0, 300.0, &mut LayoutCx { measure: &mut measure, fonts: &fonts, scroll: &scroll });
        let found = regions(&laid);
        assert_eq!(found.at(10.0, 10.0).unwrap().target, Target::Button { id: "scan".into() });
        // Rows below the viewport are cut away.
        let visible = found.regions.iter().filter(|r| matches!(r.target, Target::Item { .. })).count();
        assert_eq!(visible, 3);
        assert_eq!(found.scrollables[0].content, 400.0);

        scroll.insert("list".to_string(), 200.0);
        let laid = layout(&page, 0.0, 0.0, 300.0, &mut LayoutCx { measure: &mut measure, fonts: &fonts, scroll: &scroll });
        let found = regions(&laid);
        let first = found.regions.iter().find(|r| matches!(r.target, Target::Item { .. })).unwrap();
        assert_eq!(first.target, Target::Item { list: "wifi".into(), key: "5".into() });
    }

    #[test]
    fn graphs_with_an_id_are_buttons() {
        let graph = |id: Option<&str>| Node::Graph { values: vec![], color: None, height: None, span: None, id: id.map(str::to_string), active: false };
        let page = Node::column(vec![graph(None), graph(Some("cpu"))]);
        let fonts = Fonts::new(&UiConfig::default());
        let scroll = HashMap::new();
        let mut measure = FixedMeasure;
        let laid = layout(&page, 0.0, 0.0, 300.0, &mut LayoutCx { measure: &mut measure, fonts: &fonts, scroll: &scroll });
        let found = regions(&laid);
        assert_eq!(found.all.len(), 1);
        assert_eq!(found.at(10.0, 64.0 + 8.0 + 10.0).unwrap().target, Target::Button { id: "cpu".into() });
        assert!(found.at(10.0, 10.0).is_none());
    }
}
