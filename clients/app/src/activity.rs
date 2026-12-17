//! What a run prints, turned into lines for the window.

use freeflow_protocol::mark::{Mark, is_drawing};

use crate::brain::Line;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// What the user asked for.
    Task,
    /// Done on the real desktop.
    Did,
    /// Only shown: a preview run.
    Would,
    Failed,
    /// The model's words.
    Said,
    Note,
    /// The task ended well.
    Done,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub text: String,
}

impl Entry {
    pub fn new(kind: Kind, text: impl Into<String>) -> Entry {
        Entry {
            kind,
            text: text.into(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Heard {
    Entry(Entry),
    /// For the screen.
    Draw(Mark),
    /// What the brain is doing now, in words for the status line.
    Status(&'static str),
    /// The user stopped it: Esc twice, or the app's own button.
    Stopped,
    /// Worth showing only when the run fails.
    Detail(String),
    Nothing,
}

/// `say` and `done` are not steps: what was said has its own line, and the end
/// is told at the end. `done "..."` carries the model's last words.
fn words(step: &str) -> Option<Heard> {
    if is_drawing(step) {
        return Some(Heard::Nothing); // it came as a drawing already
    }
    let (verb, rest) = step.split_once(' ').unwrap_or((step, ""));
    let rest = rest.trim().trim_matches('"');
    match verb {
        "done" if !rest.is_empty() => Some(Heard::Entry(Entry::new(Kind::Said, rest))),
        "say" | "done" => Some(Heard::Nothing),
        _ => None,
    }
}

/// One line of a run (clients/core/src/runner.rs prints them).
pub fn read(line: &Line) -> Heard {
    let entry = |kind, text: &str| Heard::Entry(Entry::new(kind, text));
    match line {
        Line::Out(text) => {
            let part = |prefix| text.strip_prefix(prefix);
            if let Some(label) = part("status: ") {
                Heard::Status(match label {
                    "Thinking" => "Looking at the screen",
                    "Working" => "Working",
                    "Waiting for you" => "Waiting for your answer",
                    _ => return Heard::Nothing,
                })
            } else if let Some(mark) = part("draw: ") {
                serde_json::from_str(mark).map_or(Heard::Nothing, Heard::Draw)
            } else if let Some(heard) = words(part("would ").unwrap_or(text)) {
                heard
            } else if let Some(t) = part("would ") {
                entry(Kind::Would, t)
            } else if let Some(t) = part("failed: ") {
                entry(Kind::Failed, t)
            } else if let Some(t) = part("say: ") {
                entry(Kind::Said, t)
            } else if part("stopped: ").is_some() {
                Heard::Stopped
            } else if let Some(t) = part("log: ") {
                entry(Kind::Note, t)
            } else {
                entry(Kind::Did, text)
            }
        }
        Line::Err(text) => match text.strip_prefix("error: ") {
            Some(t) => entry(Kind::Error, t),
            None => Heard::Detail(text.clone()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_is_read_as_what_it_is() {
        let out = |t: &str| read(&Line::Out(t.into()));
        let is = |kind, t: &str| Heard::Entry(Entry::new(kind, t));
        assert_eq!(out("would click 10 20"), is(Kind::Would, "click 10 20"));
        assert_eq!(out("click 10 20"), is(Kind::Did, "click 10 20"));
        assert_eq!(out("failed: press win (no)"), is(Kind::Failed, "press win (no)"));
        assert_eq!(out("say: hello"), is(Kind::Said, "hello"));
        assert_eq!(out("status: Thinking"), Heard::Status("Looking at the screen"));
        assert_eq!(out("status: Listening"), Heard::Nothing);
        assert_eq!(read(&Line::Err("error: no model".into())), is(Kind::Error, "no model"));
        assert_eq!(out("would say hello"), Heard::Nothing);
        assert_eq!(out("box 1 2 3 4 \"Here\""), Heard::Nothing);
        assert!(matches!(out("draw: {\"kind\":\"clear\"}"), Heard::Draw(_)));
        assert_eq!(out("done"), Heard::Nothing);
        assert_eq!(out("stopped: Esc pressed twice"), Heard::Stopped);
        assert_eq!(out("would done \"All set\""), is(Kind::Said, "All set"));
        assert_eq!(read(&Line::Err("note: x".into())), Heard::Detail("note: x".into()));
    }
}
