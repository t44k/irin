//! A small declarative UI: plugins describe a page or a card as a tree of [`Node`]s, which is
//! laid out ([`layout`]), drawn with cairo ([`draw`]) and hit-tested ([`hit`]) by irin.
//!
//! The tree is plain data (serde, tagged by `"type"`), so external plugins send the same JSON
//! the built-in ones build in Rust. Its vocabulary follows noctalia's `ui.*` functions. Colors
//! are Material role names (`"primary"`, `"on_surface/0.5"`) or hex. Text typed into an input
//! is not part of the tree: it lives with the panel and reaches the plugin on submit.

pub mod draw;
pub mod hit;
pub mod layout;
pub mod text;

use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};

use crate::secret::Secret;

/// An `f32` that can be hashed (by its bits) so whole trees can be compared and keyed.

/// The image source of the irin logo (drawn in the theme's accent).
pub const LOGO_IMAGE: &str = "irin:logo";
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Num(pub f32);

impl Eq for Num {}

impl Hash for Num {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

impl From<f32> for Num {
    fn from(value: f32) -> Num {
        Num(if value.is_finite() { value } else { 0.0 })
    }
}

impl Num {
    pub fn get(self) -> f64 {
        f64::from(if self.0.is_finite() { self.0 } else { 0.0 })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Align {
    /// Columns stretch their children to the full width; rows centre them vertically.
    #[default]
    Default,
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextStyle {
    #[default]
    Body,
    /// Bold, a little larger: section headings.
    Title,
    /// Secondary text.
    Dim,
    /// Small secondary text: captions, details.
    Small,
    /// Large and bold: a temperature, a battery level.
    Big,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Variant {
    #[default]
    Normal,
    Primary,
    Danger,
    /// No background until hovered.
    Ghost,
}

/// One row of a list: a network, a device, a player.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    pub key: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub glyph: Option<String>,
    /// Text at the end of the row: a signal strength, a battery level.
    pub trailing: Option<String>,
    /// Highlighted (connected, playing).
    pub active: bool,
    /// Shown under the row: actions, a password field.
    pub expanded: Option<Box<Node>>,
}

fn yes() -> bool {
    true
}

/// A column of a [`Node::Table`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct TableColumn {
    pub title: String,
    /// Logical pixels; without one the column takes what the others leave (the first, usually).
    pub width: Option<Num>,
    /// `end` for numbers; `start` by default.
    pub align: Align,
}

/// A row of a [`Node::Table`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct TableRow {
    /// One text per column.
    pub cells: Vec<String>,
    /// 0..1: a faint bar behind the row, its share of something.
    pub bar: Option<Num>,
    /// Secondary (a total, the rest), with a line above the first such row.
    pub dim: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Node {
    Column {
        #[serde(default)]
        gap: Option<Num>,
        #[serde(default)]
        align: Align,
        children: Vec<Node>,
    },
    Row {
        #[serde(default)]
        gap: Option<Num>,
        #[serde(default)]
        align: Align,
        children: Vec<Node>,
    },
    /// Equal-width columns, filled row by row.
    Grid {
        columns: u8,
        #[serde(default)]
        gap: Option<Num>,
        children: Vec<Node>,
    },
    /// A rounded box around its child.
    Card {
        #[serde(default)]
        fill: Option<String>,
        #[serde(default)]
        padding: Option<Num>,
        child: Box<Node>,
    },
    /// Its child, cut to `max_height` and scrollable with the wheel.
    Scroll { id: String, max_height: Num, child: Box<Node> },
    /// Cells `cell` wide in one row, scrolled sideways (a swipe, or the wheel over it) when
    /// there are more than fit.
    Strip {
        id: String,
        cell: Num,
        #[serde(default)]
        gap: Option<Num>,
        children: Vec<Node>,
    },
    Label {
        text: String,
        #[serde(default)]
        style: TextStyle,
        #[serde(default)]
        color: Option<String>,
        /// Wrap onto more lines instead of ellipsizing.
        #[serde(default)]
        wrap: bool,
    },
    /// A Nerd Font icon.
    Glyph {
        glyph: String,
        #[serde(default)]
        size: Option<Num>,
        #[serde(default)]
        color: Option<String>,
    },
    /// `icon:<name>` (icon theme), `file:<path>` or `url:<https…>`.
    /// `src`: `file:<path>`, `icon:<name>`, `url:<url>`, or the irin logo (`irin:logo`).
    Image {
        src: String,
        size: Num,
        #[serde(default)]
        round: bool,
    },
    Button {
        id: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        glyph: Option<String>,
        #[serde(default)]
        variant: Variant,
        /// The glyph above the label, in a taller button.
        #[serde(default)]
        vertical: bool,
        #[serde(default = "yes")]
        enabled: bool,
        /// 0..1 of a running countdown, drawn as a ring.
        #[serde(default)]
        countdown: Option<Num>,
        /// Submits this input (its typed text) instead of sending a click.
        #[serde(default)]
        submit: Option<String>,
        /// Its fill, in place of the variant's: a role (`primary`), `role/alpha` or `#rrggbb`.
        #[serde(default)]
        color: Option<String>,
        /// Its text and glyph colour; without one, picked to suit the fill.
        #[serde(default)]
        text_color: Option<String>,
    },
    /// A shortcut on the home page: a glyph, a label, a detail line; `active` lights it up.
    Tile {
        id: String,
        glyph: String,
        label: String,
        #[serde(default)]
        detail: Option<String>,
        #[serde(default)]
        active: bool,
    },
    Toggle {
        id: String,
        #[serde(default)]
        label: Option<String>,
        value: bool,
        #[serde(default = "yes")]
        enabled: bool,
    },
    /// One choice out of a few, side by side.
    Segmented {
        id: String,
        options: Vec<String>,
        #[serde(default)]
        selected: Option<usize>,
    },
    Slider {
        id: String,
        /// 0..1.
        value: Num,
        #[serde(default)]
        glyph: Option<String>,
        /// Shown at the end, e.g. "45%".
        #[serde(default)]
        label: Option<String>,
    },
    /// `label        ‹ value ›`: steps through choices.
    Stepper { id: String, label: String, value: String },
    Progress {
        /// 0..1.
        value: Num,
        #[serde(default)]
        color: Option<String>,
    },
    /// Recent values (0..1, oldest first) as a filled line, the newest at the right; `span`
    /// values fill the width (all of them by default).
    Graph {
        values: Vec<Num>,
        #[serde(default)]
        color: Option<String>,
        /// Logical pixels (64 by default).
        #[serde(default)]
        height: Option<Num>,
        #[serde(default)]
        span: Option<u32>,
        /// Makes it clickable: a click sends `UiEvent::Click` with this id.
        #[serde(default)]
        id: Option<String>,
        /// Ringed in its colour (what it opened is showing).
        #[serde(default)]
        active: bool,
    },
    /// Rows of text in columns under a header: names, then figures lined up at the end.
    Table {
        columns: Vec<TableColumn>,
        rows: Vec<TableRow>,
        /// The rows' bars (the accent by default).
        #[serde(default)]
        color: Option<String>,
    },
    List { id: String, items: Vec<Item> },
    /// A text field; its text lives in the panel and arrives with `UiEvent::Submit`.
    Input {
        id: String,
        #[serde(default)]
        placeholder: String,
        #[serde(default)]
        secret: bool,
    },
    Separator,
    /// Fixed space, or (without a size) whatever is left in a row.
    Spacer {
        #[serde(default)]
        size: Option<Num>,
    },
    /// A node type from a newer protocol; takes no space.
    #[serde(other)]
    Unknown,
}

/// What the user did on a node, for the plugin that owns it.
#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    Click { id: String },
    Toggle { id: String, value: bool },
    Select { id: String, index: usize },
    /// `done` once the drag ends (or for a single click or wheel step).
    Slide { id: String, value: f32, done: bool },
    Step { id: String, delta: i8 },
    Item { list: String, key: String },
    Submit { id: String, text: Secret },
}

/// Shorthands for building trees in Rust.
impl Node {
    pub fn column(children: Vec<Node>) -> Node {
        Node::Column { gap: None, align: Align::Default, children }
    }

    pub fn row(children: Vec<Node>) -> Node {
        Node::Row { gap: None, align: Align::Default, children }
    }

    pub fn label(text: impl Into<String>) -> Node {
        Node::Label { text: text.into(), style: TextStyle::Body, color: None, wrap: false }
    }

    pub fn styled(text: impl Into<String>, style: TextStyle) -> Node {
        Node::Label { text: text.into(), style, color: None, wrap: false }
    }

    pub fn card(child: Node) -> Node {
        Node::Card { fill: None, padding: None, child: Box::new(child) }
    }

    pub fn button(id: impl Into<String>, label: impl Into<String>) -> Node {
        Node::Button {
            id: id.into(),
            label: Some(label.into()),
            glyph: None,
            variant: Variant::Normal,
            vertical: false,
            enabled: true,
            countdown: None,
            submit: None,
            color: None,
            text_color: None,
        }
    }

    pub fn spacer() -> Node {
        Node::Spacer { size: None }
    }

    /// Number of nodes in the tree, for limits on plugin input (a table's rows count too).
    pub fn count(&self) -> usize {
        let own = match self {
            Node::Table { rows, .. } => 1 + rows.len(),
            _ => 1,
        };
        own + self.children().map(Node::count).sum::<usize>()
    }

    pub fn depth(&self) -> usize {
        1 + self.children().map(Node::depth).max().unwrap_or(0)
    }

    fn children(&self) -> Box<dyn Iterator<Item = &Node> + '_> {
        match self {
            Node::Column { children, .. }
            | Node::Row { children, .. }
            | Node::Grid { children, .. }
            | Node::Strip { children, .. } => Box::new(children.iter()),
            Node::Card { child, .. } | Node::Scroll { child, .. } => Box::new(std::iter::once(&**child)),
            Node::List { items, .. } => Box::new(items.iter().filter_map(|i| i.expanded.as_deref())),
            _ => Box::new(std::iter::empty()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shape() {
        let json = r#"{"type":"column","gap":8,"children":[
            {"type":"label","text":"Fans","style":"title"},
            {"type":"row","children":[{"type":"glyph","glyph":"x","color":"primary"},{"type":"label","text":"2400 rpm"},
              {"type":"spacer"},{"type":"toggle","id":"auto","label":"Auto","value":true}]},
            {"type":"slider","id":"speed","value":0.4},
            {"type":"hologram","id":"from-the-future"},
            {"type":"list","id":"sensors","items":[{"key":"cpu","title":"CPU","trailing":"61 °C"}]},
            {"type":"graph","values":[0.1,0.5],"id":"load","active":true},
            {"type":"table","columns":[{"title":"Name"},{"title":"CPU","width":48,"align":"end"}],
              "rows":[{"cells":["firefox","12%"],"bar":0.4},{"cells":["all","30%"],"dim":true}]}]}"#;
        let node: Node = serde_json::from_str(json).unwrap();
        let Node::Column { gap, children, .. } = &node else { panic!() };
        assert_eq!(*gap, Some(Num(8.0)));
        assert_eq!(children[3], Node::Unknown);
        assert!(matches!(&children[1], Node::Row { children, .. } if matches!(children[3], Node::Toggle { value: true, enabled: true, .. })));
        assert!(matches!(&children[5], Node::Graph { id: Some(id), active: true, .. } if id == "load"));
        let Node::Table { columns, rows, .. } = &children[6] else { panic!() };
        assert_eq!(columns[1].align, Align::End);
        assert_eq!(columns[0].width, None);
        assert_eq!(rows[0].bar, Some(Num(0.4)));
        assert!(rows[1].dim);
        // The table's two rows count as nodes.
        assert_eq!(node.count(), 14);
        assert_eq!(node.depth(), 3);
        // Round trip.
        let again: Node = serde_json::from_str(&serde_json::to_string(&node).unwrap()).unwrap();
        assert_eq!(node, again);
    }
}
