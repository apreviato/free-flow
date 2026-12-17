//! A drawing on the user's screen: what the client makes of a drawing line,
//! and the desktop app shows (`draw: {json}` on the client's output).

use serde::{Deserialize, Serialize};

/// Verbs of the drawing lines (`x-draw` in the protocol).
pub const DRAW_VERBS: [&str; 16] = [
    "box",
    "highlight",
    "circle",
    "ellipse",
    "line",
    "arrow",
    "stroke",
    "step",
    "label",
    "card",
    "text",
    "pen",
    "marker",
    "erase",
    "answer",
    "clear",
];

/// Whether `line` draws on the screen.
pub fn is_drawing(line: &str) -> bool {
    line.split_whitespace().next().is_some_and(|v| DRAW_VERBS.contains(&v))
}

/// Places are in the client's screen coordinates: pixels of the desktop.
/// Rectangles are `[x, y, w, h]`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Shape {
    /// Not a drawing: the screen that the drawings are on.
    Screen {
        rect: [f64; 4],
    },
    Box {
        rect: [f64; 4],
    },
    Ellipse {
        rect: [f64; 4],
    },
    Path {
        points: Vec<[f64; 2]>,
        #[serde(default)]
        arrow: bool,
    },
    /// A numbered badge.
    Step {
        n: u32,
        at: [f64; 2],
    },
    /// A short tag beside a place.
    Label {
        at: [f64; 2],
    },
    /// Longer text, at a place or at the bottom of the screen.
    Card {
        at: Option<[f64; 2]>,
    },
    /// Where the agent clicks, or would.
    Click {
        at: [f64; 2],
    },
    /// The drawing called `id`, or the ones that touch `rect`.
    Erase {
        rect: Option<[f64; 4]>,
    },
    Clear,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Mark {
    #[serde(flatten)]
    pub shape: Shape,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// A later drawing with the same id takes its place.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// A color name or `#RRGGBB[AA]`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    /// Of its lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    /// It stays until it is erased; others fade after a few seconds.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep: bool,
}

impl From<Shape> for Mark {
    fn from(shape: Shape) -> Mark {
        Mark {
            shape,
            text: String::new(),
            id: String::new(),
            color: String::new(),
            width: None,
            keep: false,
        }
    }
}
