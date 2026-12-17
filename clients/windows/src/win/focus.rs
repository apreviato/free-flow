//! What has the keyboard focus, for the brain's safety gate: it must know
//! what Space or Return would press before it lets them through unasked.
//! Role and names only, never a value. Runs on the session's focus thread.

use freeflow_client_core::privacy::TargetBinding;
use freeflow_client_core::protocol::{AxFocus, Point};
use freeflow_client_core::session::{FocusReader, FocusReport};
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, TreeScope_Descendants, UIA_ControlTypePropertyId,
    UIA_TextControlTypeId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use super::probe;
use crate::uia;

const MAX_PARENTS: usize = 24;
const DIALOG_LINES: i32 = 12;

pub fn reader(target: Option<TargetBinding>) -> FocusReader {
    Box::new(move || {
        // SAFETY: this thread's own COM apartment and UI Automation client.
        let uia: Option<IUIAutomation> = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()
        };
        Box::new(move || {
            let mut p = POINT::default();
            // SAFETY: a valid out pointer; `uia` belongs to this thread.
            unsafe {
                let pointer = GetCursorPos(&mut p).is_ok().then_some(Point {
                    x: p.x as f64,
                    y: p.y as f64,
                });
                FocusReport {
                    focus: uia.as_ref().and_then(|u| read(u, target)),
                    pointer,
                }
            }
        })
    })
}

/// # Safety
/// COM is initialized on this thread.
unsafe fn read(uia: &IUIAutomation, target: Option<TargetBinding>) -> Option<AxFocus> {
    // SAFETY: calls on live elements; one that is gone returns an error.
    unsafe {
        let e = uia.GetFocusedElement().ok()?;
        if let Some(t) = target {
            let pid = e.CurrentProcessId().ok()? as u32;
            if pid != t.pid || probe::start_time(pid) != Some(t.start_time) {
                return None;
            }
        }
        let mut role = uia::role(e.CurrentControlType().ok()?.0);
        if matches!(role, "field" | "combobox")
            && let Some(path) = e.CurrentProcessId().ok().and_then(|pid| probe::image_path(pid as u32))
            && uia::is_start_search(&path, &std::env::var("SystemRoot").unwrap_or_default())
        {
            role = "AXSearchField";
        }
        let mut title = name(&e).or_else(|| text(&e.CurrentHelpText().ok()?.to_string()));
        let mut context = None;
        let walker = uia.ControlViewWalker().ok()?;
        let mut up = e;
        for _ in 0..MAX_PARENTS {
            let Ok(parent) = walker.GetParentElement(&up) else {
                break;
            };
            up = parent;
            if up.CurrentControlType().is_ok_and(|c| c == UIA_WindowControlTypeId) {
                // "#32770" is the class of every classic dialog box.
                if up.CurrentClassName().is_ok_and(|c| c == "#32770") {
                    context = dialog_text(uia, &up);
                }
                break;
            }
            title = title.or_else(|| name(&up));
        }
        Some(AxFocus {
            role: role.into(),
            title: title.unwrap_or_default(),
            context,
            after_cmd: None,
        })
    }
}

/// The dialog's title and the labels in it.
unsafe fn dialog_text(uia: &IUIAutomation, dialog: &IUIAutomationElement) -> Option<String> {
    // SAFETY: as in `read`.
    unsafe {
        let mut lines: Vec<String> = name(dialog).into_iter().collect();
        let labels = uia
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_TextControlTypeId.0))
            .and_then(|c| dialog.FindAll(TreeScope_Descendants, &c));
        if let Ok(labels) = labels {
            for i in 0..labels.Length().unwrap_or(0).min(DIALOG_LINES) {
                lines.extend(labels.GetElement(i).ok().and_then(|l| name(&l)));
            }
        }
        (!lines.is_empty()).then(|| lines.join(" / "))
    }
}

unsafe fn name(e: &IUIAutomationElement) -> Option<String> {
    // SAFETY: as in `read`.
    text(&unsafe { e.CurrentName() }.ok()?.to_string())
}

fn text(s: &str) -> Option<String> {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (!s.is_empty()).then(|| s.chars().take(200).collect())
}
