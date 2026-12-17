//! What has the keyboard focus, for the brain's safety gate: it must know
//! what Space or Return would press before it lets them through unasked.
//!
//! Only the active window is walked, and only shown nodes. Password text is
//! never read, and no field value is: just the role and names.

use std::time::{Duration, Instant};

use freeflow_client_core::privacy::TargetBinding;
use freeflow_client_core::protocol::AxFocus;

use crate::atspi::{self, ObjRef, Source, has_state, state};

/// A slow application must not delay the next report for long.
const BUDGET: Duration = Duration::from_millis(1200);
const MAX_NODES: usize = 1500;
const DIALOG_LINES: usize = 12;

struct Search<'a> {
    src: &'a mut dyn Source,
    start: Instant,
    nodes: usize,
}

/// The focused element of the active window; `target`: only in that process.
/// None when nothing has focus, several windows claim it, or it takes long:
/// the gate then asks the user.
pub fn read(src: &mut dyn Source, target: Option<TargetBinding>) -> Option<AxFocus> {
    let mut active = Vec::new();
    for app in src.apps().ok()? {
        if target.is_some_and(|t| src.pid(&app.bus) != Some(t.pid)) {
            continue;
        }
        for window in src.children(&app).unwrap_or_default() {
            if src.states(&window).is_some_and(|s| has_state(&s, state::ACTIVE)) {
                active.push(window);
            }
        }
    }
    let [window] = active.as_slice() else {
        return None;
    };
    let mut s = Search {
        src,
        start: Instant::now(),
        nodes: 0,
    };
    let mut path = Vec::new();
    if !s.find(window, &mut path, 0) {
        return None;
    }
    s.describe(&path)
}

impl Search<'_> {
    /// Depth first to the innermost focused node; `path` ends with it.
    fn find(&mut self, obj: &ObjRef, path: &mut Vec<ObjRef>, depth: usize) -> bool {
        self.nodes += 1;
        if depth > atspi::MAX_DEPTH || self.nodes > MAX_NODES || self.start.elapsed() > BUDGET {
            return false;
        }
        let Some(states) = self.src.states(obj) else {
            return false;
        };
        if !has_state(&states, state::SHOWING) {
            return false;
        }
        path.push(obj.clone());
        for child in self.src.children(obj).unwrap_or_default() {
            // Same connection only: an embedded part of another app is not ours.
            if child.bus == obj.bus && self.find(&child, path, depth + 1) {
                return true;
            }
        }
        if has_state(&states, state::FOCUSED) {
            return true;
        }
        path.pop();
        false
    }

    fn describe(&mut self, path: &[ObjRef]) -> Option<AxFocus> {
        let info = self.src.info(path.last()?).ok()?;
        let role = if info.secure() {
            "field"
        } else {
            atspi::role(&info.role_name).0
        };
        let mut title = first_text(&[&info.name, &info.description]);
        let mut context = None;
        for (i, obj) in path.iter().enumerate().rev().skip(1) {
            if title.is_some() && context.is_some() {
                break;
            }
            let Ok(up) = self.src.info(obj) else { continue };
            if matches!(up.role_name.as_str(), "dialog" | "alert" | "file chooser") {
                context = context.or(Some(self.dialog_text(obj, &up.name)));
            } else if title.is_none() && i > 0 {
                title = first_text(&[&up.name]); // the window's own title names nothing
            }
        }
        Some(AxFocus {
            role: role.into(),
            title: title.unwrap_or_default(),
            context: context.filter(|c| !c.is_empty()),
            after_cmd: None,
        })
    }

    /// The dialog's title and the labels in it.
    fn dialog_text(&mut self, dialog: &ObjRef, title: &str) -> String {
        let mut lines: Vec<String> = first_text(&[title]).into_iter().collect();
        let mut open = vec![dialog.clone()];
        while let Some(obj) = open.pop() {
            self.nodes += 1;
            if lines.len() >= DIALOG_LINES || self.nodes > MAX_NODES || self.start.elapsed() > BUDGET {
                break;
            }
            let Ok(info) = self.src.info(&obj) else { continue };
            if info.secure() {
                continue;
            }
            if atspi::role(&info.role_name).0 == "text" {
                lines.extend(first_text(&[&info.name]));
            }
            let kids = self.src.children(&obj).unwrap_or_default();
            open.extend(kids.into_iter().filter(|k| k.bus == dialog.bus).rev());
        }
        lines.join(" / ")
    }
}

fn first_text(names: &[&str]) -> Option<String> {
    names
        .iter()
        .map(|n| n.split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|n| !n.is_empty())
        .map(|n| n.chars().take(200).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atspi::NodeInfo;
    use std::collections::HashMap;

    /// Role, name, states, children. Texts are never asked for.
    type Node = (&'static str, &'static str, Vec<u32>, Vec<&'static str>);
    #[derive(Default)]
    struct Tree(HashMap<&'static str, Node>);

    fn obj(path: &str) -> ObjRef {
        ObjRef {
            bus: format!(":{}", path.split('/').next().unwrap()),
            path: path.into(),
        }
    }

    impl Tree {
        fn add(
            mut self,
            path: &'static str,
            role: &'static str,
            name: &'static str,
            s: &[u32],
            kids: &[&'static str],
        ) -> Self {
            self.0.insert(path, (role, name, s.to_vec(), kids.to_vec()));
            self
        }
    }

    impl Source for Tree {
        fn apps(&mut self) -> Result<Vec<ObjRef>, String> {
            let mut apps: Vec<_> = self.0.keys().filter(|p| !p.contains('/')).map(|p| obj(p)).collect();
            apps.sort_by(|a, b| a.path.cmp(&b.path));
            Ok(apps)
        }
        fn pid(&mut self, bus: &str) -> Option<u32> {
            bus.trim_start_matches(':').parse().ok()
        }
        fn info(&mut self, o: &ObjRef) -> Result<NodeInfo, String> {
            let (role, name, _, _) = self.0.get(o.path.as_str()).ok_or("gone")?;
            Ok(NodeInfo {
                role_name: role.to_string(),
                name: name.to_string(),
                states: self.states(o).unwrap(),
                ..Default::default()
            })
        }
        fn states(&mut self, o: &ObjRef) -> Option<Vec<u32>> {
            let mut bits = [0u32; 2];
            for s in &self.0.get(o.path.as_str())?.2 {
                bits[(s / 32) as usize] |= 1 << (s % 32);
            }
            Some(bits.to_vec())
        }
        fn children(&mut self, o: &ObjRef) -> Result<Vec<ObjRef>, String> {
            Ok(self
                .0
                .get(o.path.as_str())
                .ok_or("gone")?
                .3
                .iter()
                .map(|p| obj(p))
                .collect())
        }
        fn text(&mut self, _: &ObjRef, _: i32) -> Option<String> {
            panic!("the focus report never reads a value")
        }
        fn do_action(&mut self, _: &ObjRef, _: &[&str]) -> Result<(), String> {
            unreachable!()
        }
        fn grab_focus(&mut self, _: &ObjRef) -> Result<(), String> {
            unreachable!()
        }
        fn insert_text(&mut self, _: &ObjRef, _: &str) -> Result<(), String> {
            unreachable!()
        }
    }

    const SHOWN: &[u32] = &[state::SHOWING];
    const FOCUS: &[u32] = &[state::SHOWING, state::FOCUSED];
    const FRONT: &[u32] = &[state::SHOWING, state::ACTIVE];

    fn desktop() -> Tree {
        Tree::default()
            .add("1", "application", "Mail", &[], &["1/w", "1/d"])
            .add("1/w", "frame", "Inbox", SHOWN, &["1/w/f"])
            .add("1/w/f", "entry", "Search", FOCUS, &[])
            .add("1/d", "dialog", "Delete", FRONT, &["1/d/t", "1/d/p", "1/d/b"])
            .add("1/d/t", "label", "Delete  selected\nmail?", SHOWN, &[])
            .add("1/d/p", "password text", "Password", SHOWN, &[])
            .add("1/d/b", "push button", "OK", FOCUS, &[])
            .add("2", "application", "Notes", &[], &["2/w"])
            .add("2/w", "frame", "Notes", SHOWN, &["2/w/f"])
            .add("2/w/f", "text", "Body", FOCUS, &[])
    }

    #[test]
    fn names_the_focused_element_of_the_active_window_and_its_dialog() {
        let f = read(&mut desktop(), None).unwrap();
        assert_eq!((f.role.as_str(), f.title.as_str()), ("button", "OK"));
        assert_eq!(f.context.as_deref(), Some("Delete / Delete selected mail?"));
    }

    #[test]
    fn a_target_hides_every_other_app() {
        let target = |pid| Some(TargetBinding { pid, start_time: 1 });
        assert!(read(&mut desktop(), target(2)).is_none(), "Notes is not in front");
        assert!(read(&mut desktop(), target(1)).is_some());
    }

    #[test]
    fn two_active_windows_or_no_focus_say_nothing() {
        let two = desktop().add("2/w", "frame", "Notes", FRONT, &["2/w/f"]);
        assert!(read(&mut { two }, None).is_none());
        let none = desktop().add("1/d/b", "push button", "OK", SHOWN, &[]);
        assert!(read(&mut { none }, None).is_none());
    }

    #[test]
    fn an_unnamed_element_takes_its_nearest_name_and_a_password_field_is_a_field() {
        let t = desktop()
            .add("1/d", "frame", "Window", FRONT, &["1/d/g"])
            .add("1/d/g", "panel", "Sign in", SHOWN, &["1/d/p"])
            .add("1/d/p", "password text", "", FOCUS, &[]);
        let f = read(&mut { t }, None).unwrap();
        assert_eq!(
            (f.role.as_str(), f.title.as_str(), f.context),
            ("field", "Sign in", None)
        );
    }
}
