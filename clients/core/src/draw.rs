//! Drawing lines (`box 10 20 80 30 "Save" @a keep`) to drawings on the screen.
//! The brain checks them and writes them in one form (src/freeflow/draw.py).

use crate::lines;
use crate::plan::Mapping;
use crate::protocol::mark::{DRAW_VERBS, Mark, Shape};

/// The words of a drawing line; a quoted one keeps its spaces and quotes.
fn tokens(mut rest: &str) -> Result<Vec<&str>, String> {
    let mut out = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return Ok(out);
        }
        let end = if rest.starts_with('"') {
            let mut escaped = false;
            let close = rest.char_indices().skip(1).find(|&(_, c)| {
                let end = !escaped && c == '"';
                escaped = !escaped && c == '\\';
                end
            });
            close.ok_or("unterminated string")?.0 + 1
        } else {
            rest.find(char::is_whitespace).unwrap_or(rest.len())
        };
        let (word, tail) = rest.split_at(end);
        out.push(word);
        rest = tail;
    }
}

/// The drawing of a line whose numbers are pixels of the frame `m` maps. None
/// when the line draws nothing.
pub fn parse(line: &str, m: &Mapping) -> Option<Result<Mark, String>> {
    let line = line.trim();
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    DRAW_VERBS.contains(&verb).then(|| read(verb, rest, m))
}

fn read(verb: &str, rest: &str, m: &Mapping) -> Result<Mark, String> {
    let (mut n, mut text, mut mark) = (Vec::new(), String::new(), Mark::from(Shape::Clear));
    for word in tokens(rest)? {
        if word.starts_with('"') {
            text = lines::unquote(word)?;
        } else if let Some(id) = word.strip_prefix('@') {
            mark.id = id.into();
        } else if word.starts_with('#') {
            return Err("draws on places only, not on #N".into());
        } else if let Some(color) = word.strip_prefix("color=") {
            mark.color = color.into();
        } else if let Some(width) = word.strip_prefix("width=") {
            mark.width = Some(number(width)?);
        } else if word == "keep" {
            mark.keep = true;
        } else if !word.contains('=') && word != "straight" {
            n.push(number(word)?);
        }
    }
    let at = |x: f64, y: f64| {
        let (x, y) = m.to_global(x as i64, y as i64)?;
        Ok::<_, String>([x, y])
    };
    let (sx, sy) = (m.region[2] / f64::from(m.frame[0]), m.region[3] / f64::from(m.frame[1]));
    let rect = |x: f64, y: f64, w: f64, h: f64| [m.region[0] + x * sx, m.region[1] + y * sy, w * sx, h * sy];
    // `step K X Y`: the badge's number comes first.
    let k = if verb == "step" && !n.is_empty() {
        n.remove(0)
    } else {
        0.0
    };
    mark.shape = match (verb, n.as_slice()) {
        ("box" | "highlight", &[x, y, w, h]) => Shape::Box { rect: rect(x, y, w, h) },
        ("ellipse", &[x, y, w, h]) => Shape::Ellipse { rect: rect(x, y, w, h) },
        ("circle", &[x, y, r]) => Shape::Ellipse {
            rect: rect(x - r, y - r, 2.0 * r, 2.0 * r),
        },
        ("line" | "arrow" | "stroke", p) if p.len() >= 4 && p.len() % 2 == 0 => Shape::Path {
            points: p.chunks(2).map(|p| at(p[0], p[1])).collect::<Result<_, _>>()?,
            arrow: verb == "arrow",
        },
        ("pen" | "marker", p) if p.len() >= 4 && p.len() % 2 == 0 => {
            let (mut x, mut y) = (0.0, 0.0);
            let moves = p.chunks(2).map(|d| {
                (x, y) = (x + d[0], y + d[1]);
                at(x, y)
            });
            let points = moves.collect::<Result<_, _>>()?;
            if verb == "marker" {
                mark.width.get_or_insert(14.0);
                if mark.color.is_empty() {
                    mark.color = "#ffd60a80".into();
                }
            }
            Shape::Path { points, arrow: false }
        }
        ("step", &[x, y]) => Shape::Step {
            n: k as u32,
            at: at(x, y)?,
        },
        ("label" | "text", &[x, y]) => Shape::Label { at: at(x, y)? },
        ("card" | "answer", &[x, y]) => Shape::Card { at: Some(at(x, y)?) },
        ("answer", &[]) => Shape::Card { at: None },
        ("erase", &[x, y, w, h]) => Shape::Erase {
            rect: Some(rect(x, y, w, h)),
        },
        ("erase", &[]) if !mark.id.is_empty() => Shape::Erase { rect: None },
        ("clear", &[]) => Shape::Clear,
        _ => return Err(format!("{verb} has the wrong numbers")),
    };
    if text.is_empty() && matches!(mark.shape, Shape::Label { .. } | Shape::Card { .. }) {
        return Err(format!("{verb} needs text"));
    }
    mark.text = text;
    Ok(mark)
}

fn number(word: &str) -> Result<f64, String> {
    let n: f64 = word.parse().map_err(|_| format!("unknown option {word}"))?;
    (n.is_finite() && n.abs() < 1e6)
        .then_some(n)
        .ok_or_else(|| "number out of range".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1000x500 frame of a 2000x1000 screen to the right of another.
    const M: Mapping = Mapping {
        region: [1920.0, 0.0, 2000.0, 1000.0],
        frame: [1000, 500],
    };

    fn mark(line: &str) -> Mark {
        parse(line, &M).unwrap().unwrap()
    }

    #[test]
    fn places_and_sizes_are_those_of_the_screen() {
        let b = mark(r#"box 10 20 80 30 "Save \"all\"" @a color=red width=3 keep"#);
        assert_eq!(
            b.shape,
            Shape::Box {
                rect: [1940.0, 40.0, 160.0, 60.0]
            }
        );
        assert_eq!(
            (b.text.as_str(), b.id.as_str(), b.color.as_str()),
            ("Save \"all\"", "a", "red")
        );
        assert_eq!((b.width, b.keep), (Some(3.0), true));
        assert_eq!(
            mark("circle 100 100 10").shape,
            Shape::Ellipse {
                rect: [2100.0, 180.0, 40.0, 40.0]
            }
        );
        assert_eq!(
            mark(r#"step 2 0 0 "Then this""#).shape,
            Shape::Step {
                n: 2,
                at: [1921.0, 1.0]
            }
        );
        assert_eq!(
            mark("arrow 0 0 10 10 straight").shape,
            Shape::Path {
                points: vec![[1921.0, 1.0], [1941.0, 21.0]],
                arrow: true
            }
        );
        assert_eq!(
            mark("pen 0 0 10 0 0 10 speed=700").shape,
            Shape::Path {
                points: vec![[1921.0, 1.0], [1941.0, 1.0], [1941.0, 21.0]],
                arrow: false
            }
        );
    }

    #[test]
    fn text_keeps_its_lines_and_answers_need_no_place() {
        let a = mark("answer \"## Print\\n1. Press Ctrl+P\"");
        assert_eq!(a.shape, Shape::Card { at: None });
        assert_eq!(a.text, "## Print\n1. Press Ctrl+P");
        assert_eq!(mark("erase @a").shape, Shape::Erase { rect: None });
        assert_eq!(mark("clear").shape, Shape::Clear);
    }

    #[test]
    fn what_is_not_a_drawing_is_left_alone_and_bad_ones_are_refused() {
        assert!(parse("click 10 10", &M).is_none());
        for bad in [
            "box 1 2 3",
            "label 1 2",
            r#"label 1 2 "open"#,
            "box #3",
            "arrow 0 0 5000 10",
            "erase",
            "circle 1 2 nan",
        ] {
            assert!(parse(bad, &M).unwrap().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_drawing_survives_the_trip_to_the_app() {
        for line in [r#"step 1 5 5 "One" keep"#, "clear", r#"answer "Hi""#, "line 0 0 9 9"] {
            let m = mark(line);
            let json = serde_json::to_string(&m).unwrap();
            assert_eq!(serde_json::from_str::<Mark>(&json).unwrap(), m, "{json}");
        }
    }
}
