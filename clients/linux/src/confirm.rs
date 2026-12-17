//! "May FreeFlow do this?" in a desktop dialog (zenity or kdialog).
//!
//! Not in the terminal: answering there would leave it in front, and the step
//! just allowed would type into it. The dialog runs as its own process, so
//! Esc twice and the brain's connection keep working while it is open. On X11
//! a yes counts only when the window that had the focus has it again.

use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use freeflow_client_core::session::{CONFIRM_WAIT, Confirmer};

const TITLE: &str = "FreeFlow: allow this step?";
const REFOCUS: Duration = Duration::from_millis(1500);

/// The dialog programs, in the order they are tried. Exit status 0 is a yes.
pub fn dialogs(text: &str) -> Vec<(&'static str, Vec<String>)> {
    let own = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    let timeout = format!("--timeout={}", CONFIRM_WAIT.as_secs());
    vec![
        (
            "zenity",
            own(&[
                "--question",
                "--no-markup",
                "--default-cancel",
                "--icon=dialog-warning",
                "--ok-label=Allow",
                "--cancel-label=Don't allow",
                "--title",
                TITLE,
                &timeout,
                "--text",
                text,
            ]),
        ),
        (
            // Qt reads text that looks like HTML as markup: take its `<` away.
            "kdialog",
            own(&["--title", TITLE, "--warningyesno", &text.replace('<', "\u{2039}")]),
        ),
    ]
}

/// What has the keyboard focus, when the display server says; None otherwise.
pub type Focus = fn() -> Option<u32>;

pub fn confirmer(focus: Focus) -> Confirmer {
    Box::new(move |summary| {
        let (tx, rx) = channel();
        let text = freeflow_client_core::runner::confirm_text(summary);
        std::thread::spawn(move || {
            let before = focus();
            let _ = tx.send(ask(dialogs(&text), CONFIRM_WAIT) && refocused(before, focus));
        });
        rx
    })
}

/// Run the first dialog program there is; no program counts as no.
fn ask(dialogs: Vec<(&'static str, Vec<String>)>, wait: Duration) -> bool {
    for (program, args) in dialogs {
        let started = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = started else { continue };
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) if start.elapsed() < wait => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
            }
        }
    }
    eprintln!("FreeFlow cannot ask about this step, so it does not run: install zenity or kdialog");
    false
}

fn refocused(before: Option<u32>, focus: Focus) -> bool {
    if before.is_none() {
        // Wayland does not tell: give the compositor time to hand it back.
        std::thread::sleep(Duration::from_millis(300));
        return true;
    }
    let start = Instant::now();
    while start.elapsed() < REFOCUS {
        if focus() == before {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    eprintln!("the window in front changed while FreeFlow asked, so the step does not run");
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog_shows_the_step_as_plain_text_and_defaults_to_no() {
        let all = dialogs("press return <b>Send</b>");
        let (zenity, args) = &all[0];
        assert_eq!(*zenity, "zenity");
        assert!(args.iter().any(|a| a == "--default-cancel") && args.iter().any(|a| a == "--no-markup"));
        assert_eq!(args.last().unwrap(), "press return <b>Send</b>");
        assert!(!all[1].1.last().unwrap().contains('<'));
    }

    #[cfg(unix)]
    #[test]
    fn only_a_yes_in_time_is_a_yes() {
        let sh = |script: &str| vec![("sh", vec!["-c".to_string(), script.to_string()])];
        assert!(ask(sh("exit 0"), CONFIRM_WAIT));
        assert!(!ask(sh("exit 1"), CONFIRM_WAIT));
        assert!(!ask(sh("exec sleep 30"), Duration::from_millis(100)));
        assert!(!ask(vec![("freeflow-no-such-dialog", vec![])], CONFIRM_WAIT));
        let mut two = vec![("freeflow-no-such-dialog", vec![])];
        two.extend(sh("exit 0"));
        assert!(ask(two, CONFIRM_WAIT), "the next program is tried");
    }

    #[test]
    fn a_yes_needs_the_same_window_in_front() {
        assert!(refocused(Some(7), || Some(7)));
        assert!(!refocused(Some(7), || Some(8)));
        assert!(refocused(None, || None));
    }
}
