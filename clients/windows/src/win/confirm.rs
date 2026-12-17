//! "May FreeFlow do this?" in a message box on top of everything.
//!
//! A dialog, not the terminal: answering in the terminal would leave it in
//! front, and the step just allowed would type there. The box runs on its own
//! thread, so Esc twice and the brain's connection keep working while it is
//! open. Cancel is the default button, so a stray Enter or Space says no, and
//! a yes counts only when the window that was in front is in front again.

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use freeflow_client_core::session::{CONFIRM_WAIT, Confirmer};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetForegroundWindow, IDOK, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL, MB_SETFOREGROUND, MB_TOPMOST,
    MessageBoxW, PostMessageW, SetForegroundWindow, WM_CLOSE,
};
use windows::core::{HSTRING, PCWSTR, w};

const TITLE: PCWSTR = w!("FreeFlow: allow this step?");
/// How long the window that was in front gets to come back.
const REFOCUS: Duration = Duration::from_millis(1500);

pub fn confirmer() -> Confirmer {
    Box::new(|summary| {
        let (tx, rx) = channel();
        let text = HSTRING::from(freeflow_client_core::runner::confirm_text(summary));
        std::thread::spawn(move || {
            let _ = tx.send(ask(&text));
        });
        rx
    })
}

fn ask(text: &HSTRING) -> bool {
    // SAFETY: plain calls; `before` is only compared and handed back to Windows.
    let before = unsafe { GetForegroundWindow() };
    let (done, over) = channel::<()>();
    let closer = std::thread::spawn(move || {
        // Nobody answered: close the box (which is Cancel), so it cannot be
        // answered after the brain gave up.
        if over.recv_timeout(CONFIRM_WAIT).is_err() {
            // SAFETY: "#32770" is the class of every dialog box; the title is ours.
            unsafe {
                if let Ok(dialog) = FindWindowW(w!("#32770"), TITLE) {
                    let _ = PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
    });
    // SAFETY: no owner window; both strings outlive the call.
    let answer = unsafe {
        MessageBoxW(
            None,
            text,
            TITLE,
            MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND,
        )
    };
    let _ = done.send(());
    let _ = closer.join();
    answer == IDOK && refocus(before)
}

/// Put `window` back in front; false when Windows does not.
fn refocus(window: HWND) -> bool {
    let start = Instant::now();
    loop {
        // SAFETY: a window that is gone only makes the calls fail.
        unsafe {
            if GetForegroundWindow() == window {
                return true;
            }
            let _ = SetForegroundWindow(window);
        }
        if start.elapsed() >= REFOCUS {
            eprintln!("the window in front changed while FreeFlow asked, so the step does not run");
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
