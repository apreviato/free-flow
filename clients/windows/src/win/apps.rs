//! The apps in the Start menu, by the names this Windows shows, and opening
//! one of them as choosing it there does.

use std::thread;
use std::time::{Duration, Instant};

use freeflow_client_core::apps::{App, Apps};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DONT_VERIFY, SEE_MASK_FLAG_NO_UI,
    SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SW_SHOWNORMAL, SetForegroundWindow};
use windows::core::{HSTRING, PCWSTR, w};

use super::probe;
use crate::keys::EXTRA_INFO;

const STEP: Duration = Duration::from_millis(50);
/// How long an app may take to show its window.
const SHOW_MAX: Duration = Duration::from_secs(6);
/// A new window that is not in front by now is brought there.
const RAISE_AFTER: Duration = Duration::from_millis(400);
/// A window already in front that nothing else joined by now is the one that
/// was asked for: a page opened in the browser in front, an app used already.
const SAME_AFTER: Duration = Duration::from_millis(1200);
/// What a window in front needs until it takes typing.
const READY: Duration = Duration::from_millis(500);

pub struct WinApps;

impl Apps for WinApps {
    fn list(&mut self) -> Vec<App> {
        on_shell_thread(|| unsafe { list() }.unwrap_or_default()).unwrap_or_default()
    }

    fn open(&mut self, id: &str) -> Result<(), String> {
        let before: Vec<isize> = probe::windows().into_iter().map(|(h, _)| h).collect();
        // SAFETY: no arguments.
        let front = unsafe { GetForegroundWindow() }.0 as isize;
        let target = if id.contains("://") {
            id.to_string()
        } else {
            format!(r"shell:AppsFolder\{id}")
        };
        allow_front();
        let launch = thread::spawn(move || with_com(|| unsafe { execute(&target) }));
        let start = Instant::now();
        while start.elapsed() < SHOW_MAX {
            thread::sleep(STEP);
            if launch.is_finished() {
                break;
            }
        }
        let launched = Instant::now();
        let done = launch.is_finished();
        if done {
            launch.join().map_err(|_| "open failed".to_string())??;
        }
        while start.elapsed() < SHOW_MAX {
            // SAFETY: as above.
            let now = unsafe { GetForegroundWindow() }.0 as isize;
            let windows = probe::windows();
            // In front: a window that was not there, or another one the app
            // brought forward instead of opening a second.
            if now != 0 && now != front && windows.iter().any(|(h, _)| *h == now) {
                thread::sleep(READY);
                return Ok(());
            }
            if start.elapsed() > RAISE_AFTER
                && let Some((h, _)) = windows.iter().find(|(h, _)| !before.contains(h))
            {
                allow_front();
                // SAFETY: a window handle; one that is gone fails harmlessly.
                let _ = unsafe { SetForegroundWindow(probe::hwnd(*h)) };
            } else if done && now == front && front != 0 && launched.elapsed() > SAME_AFTER {
                return Ok(());
            }
            thread::sleep(STEP);
        }
        Ok(()) // opened; the next screenshot shows what came of it
    }
}

/// Windows lets only the process that sent the last input choose the window
/// in front. An empty mouse event moves and presses nothing.
fn allow_front() {
    let nothing = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: MOUSE_EVENT_FLAGS(0),
                time: 0,
                dwExtraInfo: EXTRA_INFO,
            },
        },
    };
    // SAFETY: one initialized record of the size given.
    unsafe { SendInput(&[nothing], size_of::<INPUT>() as i32) };
}

/// The shell wants an apartment of its own; the session's thread has another.
fn on_shell_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    thread::spawn(move || with_com(f)).join().ok()
}

fn with_com<T>(f: impl FnOnce() -> T) -> T {
    // SAFETY: balanced on this thread; nothing made by `f` outlives it.
    unsafe {
        let ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let out = f();
        if ok {
            CoUninitialize();
        }
        out
    }
}

/// # Safety
/// COM is initialized on this thread.
unsafe fn list() -> windows::core::Result<Vec<App>> {
    // SAFETY: calls on live objects this function made.
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DONT_VERIFY, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        let mut apps: Vec<App> = Vec::new();
        loop {
            let mut next = [None];
            if items.Next(&mut next, None).is_err() {
                break;
            }
            let [Some(item)] = next else { break };
            let (Some(name), Some(id)) = (
                text(&item, SIGDN_NORMALDISPLAY),
                text(&item, SIGDN_PARENTRELATIVEPARSING),
            ) else {
                continue;
            };
            // Links to web pages and manuals are in the Start menu as well.
            if !id.contains("://") && !id.to_ascii_lowercase().contains(".htm") {
                apps.push(App { name, id });
            }
        }
        apps.sort_by_key(|a| a.name.to_lowercase());
        Ok(apps)
    }
}

unsafe fn text(item: &IShellItem, kind: SIGDN) -> Option<String> {
    // SAFETY: the string is copied, then freed as the call asks.
    unsafe {
        let raw = item.GetDisplayName(kind).ok()?;
        let s = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const _));
        s.filter(|s| !s.trim().is_empty())
    }
}

/// # Safety
/// COM is initialized on this thread.
unsafe fn execute(target: &str) -> Result<(), String> {
    let file = HSTRING::from(target);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `file` outlives the call.
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| format!("open failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_menu_has_apps() {
        let start = Instant::now();
        let apps = WinApps.list();
        println!("{} apps in {:?}", apps.len(), start.elapsed());
        assert!(apps.iter().all(|a| !a.name.is_empty() && !a.id.is_empty()));
        for said in std::env::var("FREEFLOW_FIND").unwrap_or_default().split(';') {
            println!("{said:?} -> {:?}", freeflow_client_core::apps::find(&apps, said));
        }
    }
}
