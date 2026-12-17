//! UI Automation on the bound target only: ElementFromHandleBuildCache on each
//! of the target's top-level windows with one cache request (control view,
//! subtree), then `uia::to_ax`. Field values are read afterwards for plain
//! text fields only; a password field, and anything under one, is never read.
//!
//! A Store app is read from its CoreWindow (winlist::owner), never from the
//! frame host that draws every Store app.
//!
//! Acting never touches the pointer: InvokePattern, TogglePattern,
//! SelectionItemPattern, ExpandCollapsePattern, ValuePattern.SetValue and
//! SetFocus on the element the session picked from the table, and as the last
//! press choice LegacyIAccessible DoDefaultAction (classic Win32 controls with
//! none of those patterns). One action is chosen in `uia::plan_act`; never a
//! password field.

use freeflow_client_core::backend::{Accessibility, AxAction};
use freeflow_client_core::privacy::{AxNode, TargetBinding};
use freeflow_client_core::protocol::AxElement;
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope_Subtree,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId,
    UIA_ExpandCollapsePatternId, UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsEnabledPropertyId,
    UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId,
    UIA_PROPERTY_ID, UIA_ProcessIdPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows::core::{BSTR, Interface};

use super::probe;
use crate::uia::{self, Patterns, UiaAct, UiaElement, property};
use crate::winlist;

// The pure module's ids are the SDK's: checked when this compiles for Windows.
const _: () = {
    assert!(UIA_BoundingRectanglePropertyId.0 == property::BOUNDING_RECTANGLE);
    assert!(UIA_ProcessIdPropertyId.0 == property::PROCESS_ID);
    assert!(UIA_ControlTypePropertyId.0 == property::CONTROL_TYPE);
    assert!(UIA_NamePropertyId.0 == property::NAME);
    assert!(UIA_IsEnabledPropertyId.0 == property::IS_ENABLED);
    assert!(UIA_AutomationIdPropertyId.0 == property::AUTOMATION_ID);
    assert!(UIA_HelpTextPropertyId.0 == property::HELP_TEXT);
    assert!(UIA_IsPasswordPropertyId.0 == property::IS_PASSWORD);
    assert!(UIA_IsOffscreenPropertyId.0 == property::IS_OFFSCREEN);
};

/// Bounds of one read, so a huge app cannot stall the session.
const MAX_NODES: usize = 3000;
const MAX_DEPTH: usize = 40;

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("uia: {what}: {e}")
}

pub struct WinAx {
    /// Background mode (#747): focus-stealing UIA actions are refused.
    background: bool,
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    /// Live elements of the last read, indexed by `UiaElement::handle`.
    store: Vec<IUIAutomationElement>,
    last: Vec<UiaElement>,
    /// What the window in front held at the last read.
    front: Option<Front>,
}

struct Front {
    /// Its app's windows that were read, the topmost first.
    windows: Vec<isize>,
    target: TargetBinding,
    tree: Vec<AxNode>,
    /// A window that was slow to say is not asked again before this.
    until: Instant,
}

/// An app that does not answer must not hold up the session.
const ANSWER_MS: u32 = 1500;
/// A window that takes longer than this to read is read less often.
const SLOW: Duration = Duration::from_millis(500);

impl WinAx {
    pub fn new(background: bool) -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?;
            if let Ok(uia) = uia.cast::<IUIAutomation2>() {
                let _ = uia.SetConnectionTimeout(ANSWER_MS);
                let _ = uia.SetTransactionTimeout(ANSWER_MS);
            }
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("cache property"))?;
            }
            cache.SetTreeScope(TreeScope_Subtree).map_err(err("tree scope"))?;
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err("control view"))?)
                .map_err(err("tree filter"))?;
            Ok(WinAx {
                background,
                uia,
                cache,
                store: Vec::new(),
                last: Vec::new(),
                front: None,
            })
        }
    }

    /// One cached element to the pure struct; its value read only when allowed.
    fn read(&mut self, e: &IUIAutomationElement, under_password: bool, depth: usize) -> Result<UiaElement, String> {
        // SAFETY: cached reads on an element from this thread's UIA client.
        unsafe {
            // Scrolled out of view: its place is under something else.
            let hidden = e.CachedIsOffscreen().is_ok_and(|b| b.as_bool());
            // Unknown: "group", never listed as a control.
            let control_type = if hidden {
                0
            } else {
                e.CachedControlType().map(|c| c.0).unwrap_or(0)
            };
            let is_password = e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true); // unknown: treat as secret
            let r = e.CachedBoundingRectangle().unwrap_or_default();
            let mut out = UiaElement {
                handle: self.store.len(),
                control_type,
                name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id: e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                help_text: e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default(),
                is_enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                is_password,
                process_id: e.CachedProcessId().unwrap_or(0) as u32,
                // Screen rect for now; mapped to frame pixels by `tree`.
                rect: [
                    r.left as i64,
                    r.top as i64,
                    (r.right - r.left) as i64,
                    (r.bottom - r.top) as i64,
                ],
                ..Default::default()
            };
            self.store.push(e.clone());
            if uia::reads_value(control_type, is_password, under_password)
                && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(v) = p.CurrentValue()
            {
                out.value = Some(uia::clip_value(&v.to_string()));
            }
            if depth < MAX_DEPTH
                && self.store.len() < MAX_NODES
                && let Ok(children) = e.GetCachedChildren()
            {
                let n = children.Length().unwrap_or(0);
                for i in 0..n {
                    if self.store.len() >= MAX_NODES {
                        break;
                    }
                    if let Ok(c) = children.GetElement(i) {
                        let child = self.read(&c, under_password || is_password, depth + 1)?;
                        out.children.push(child);
                    }
                }
            }
            Ok(out)
        }
    }

    fn patterns(e: &IUIAutomationElement) -> Patterns {
        // SAFETY: pattern queries on a live element; failures mean "not supported".
        unsafe {
            Patterns {
                invoke: e
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .is_ok(),
                toggle: e
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .is_ok(),
                selection_item: e
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .is_ok(),
                expand_collapse: e
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .is_ok(),
                value: e
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .is_ok(),
                default_action: e
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.CurrentDefaultAction())
                    .is_ok_and(|a| !a.is_empty()),
            }
        }
    }
}

fn map_rects(e: &mut UiaElement, region: [f64; 4], frame: [u32; 2]) {
    let r = e.rect;
    e.rect = uia::frame_rect([r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64], region, frame);
    for c in &mut e.children {
        map_rects(c, region, frame);
    }
}

impl Accessibility for WinAx {
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.store.clear();
        self.last.clear();
        if probe::start_time(target.pid) != Some(target.start_time) {
            return Err("uia: the target app exited".into());
        }
        // Only the target's own top-level windows: no other process is read.
        let windows = probe::windows();
        let windows = winlist::paint_order(&windows, target).into_iter().rev().map(|(h, _)| h);
        self.read_windows(windows.collect(), target, region, frame)
    }

    fn reads_front(&self) -> bool {
        true
    }

    fn front(&mut self, region: [f64; 4], frame: [u32; 2]) -> Option<(TargetBinding, Vec<AxNode>)> {
        let windows = probe::windows();
        // SAFETY: no arguments.
        let front = unsafe { GetForegroundWindow() }.0 as isize;
        let ours = |pid| probe::image_path(pid).is_some_and(|p| p.to_ascii_lowercase().ends_with("freeflow-app.exe"));
        let at = windows.iter().position(|(h, _)| *h == front)?;
        let at = if ours(windows[at].1.owner.pid) {
            // The bar was used last: the window under it is the one meant.
            windows.iter().position(|(_, w)| w.on_screen && !ours(w.owner.pid))?
        } else {
            at
        };
        let target = windows[at].1.owner;
        // Its app's menus and dialogs lie above it; its other windows, below,
        // may be covered.
        let mine = windows[..=at].iter().filter(|(_, w)| w.owner == target);
        let mine: Vec<isize> = mine.map(|(h, _)| *h).collect();
        let before = self.front.take().filter(|f| f.windows == mine && f.target == target);
        if let Some(f) = before.as_ref().filter(|f| Instant::now() < f.until) {
            let tree = f.tree.clone();
            self.front = before;
            return Some((target, tree));
        }
        let kept = (std::mem::take(&mut self.store), std::mem::take(&mut self.last));
        let start = Instant::now();
        let mut tree = self.read_windows(mine.clone(), target, region, frame).ok()?;
        let took = start.elapsed();
        if let Some(f) = before
            && tree.is_empty()
            && !f.tree.is_empty()
        {
            // It is there and did not answer in time: what it said before.
            (self.store, self.last) = kept;
            tree = f.tree;
        }
        let pause = if took > SLOW { took * 4 } else { Duration::ZERO };
        self.front = Some(Front {
            windows: mine,
            target,
            tree: tree.clone(),
            until: Instant::now() + pause,
        });
        Some((target, tree))
    }

    fn unmoved(&mut self, element: &AxElement, region: [f64; 4], frame: [u32; 2]) -> Option<TargetBinding> {
        let f = self.front.as_ref()?;
        // SAFETY: no arguments.
        let now = unsafe { GetForegroundWindow() }.0 as isize;
        let windows = probe::windows();
        let at = windows.iter().position(|(h, _)| *h == now)?;
        let mine = windows[..=at].iter().filter(|(_, w)| w.owner == f.target);
        if !mine.map(|(h, _)| h).eq(f.windows.iter()) {
            return None; // another window, or a menu or a dialog over it
        }
        let found = uia::locate(&self.last, element, &probe::memo_start_time(), f.target)?;
        let live = self.store.get(found.handle)?;
        // SAFETY: plain reads on a live element; one that is gone fails.
        let (name, r, hidden) = unsafe {
            (
                live.CurrentName().ok()?.to_string(),
                live.CurrentBoundingRectangle().ok()?,
                live.CurrentIsOffscreen().ok()?.as_bool(),
            )
        };
        let rect = [r.left, r.top, r.right - r.left, r.bottom - r.top].map(f64::from);
        let rect = uia::frame_rect(rect, region, frame);
        let near = rect.iter().zip(found.rect).all(|(a, b)| (a - b).abs() <= 1);
        (!hidden && near && name == found.name).then_some(f.target)
    }

    fn forget(&mut self) {
        self.front = None;
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let start = probe::memo_start_time();
        let found = uia::locate(&self.last, element, &start, target)
            .ok_or("stale_target")?
            .clone();
        let live = self.store.get(found.handle).ok_or("stale_target")?.clone();
        let mut e = found;
        e.patterns = Self::patterns(&live);
        // The current text, to append to (never read for a password field:
        // plan_act refuses those before anything is read or written).
        let current = if matches!(action, AxAction::Insert(_)) && !e.is_password {
            // SAFETY: ValuePattern on a live, non-password element of the target.
            unsafe {
                let p = live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok();
                if let Some(p) = &p
                    && p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true)
                {
                    return Err("bad_command: the field is read-only".into());
                }
                p.and_then(|p| p.CurrentValue().ok()).map(|v| v.to_string())
            }
        } else {
            None
        };
        let act = uia::plan_act(&e, action, current.as_deref(), self.background)?;
        // SAFETY: pattern calls on a live element of the bound target.
        unsafe {
            match &act {
                UiaAct::Invoke => live
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .and_then(|p| p.Invoke()),
                UiaAct::Toggle => live
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .and_then(|p| p.Toggle()),
                UiaAct::Select => live
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .and_then(|p| p.Select()),
                UiaAct::Expand => live
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.Expand()),
                UiaAct::DefaultAction => live
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.DoDefaultAction()),
                UiaAct::Focus => live.SetFocus(),
                UiaAct::SetValue(v) => live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.SetValue(&BSTR::from(v.as_str()))),
            }
        }
        .map_err(err("act"))?;
        Ok(act.via())
    }
}

impl WinAx {
    fn read_windows(
        &mut self,
        windows: Vec<isize>,
        target: TargetBinding,
        region: [f64; 4],
        frame: [u32; 2],
    ) -> Result<Vec<AxNode>, String> {
        for hwnd in windows {
            // A Store app is read from its CoreWindow: the frame around it
            // belongs to the frame host, and to_ax drops other processes' nodes.
            let (pid, root) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid {
                continue; // changed owner between the list and the read
            }
            // SAFETY: a window of the target, checked just above.
            let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), &self.cache) } {
                Ok(r) => r,
                Err(_) => continue, // closed between the list and the read
            };
            let mut e = self.read(&root, false, 0)?;
            map_rects(&mut e, region, frame);
            self.last.push(e);
        }
        let start = probe::memo_start_time();
        Ok(self.last.iter().map(|e| uia::to_ax(e, &start)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freeflow_client_core::privacy::front_table;

    #[test]
    fn the_window_in_front_is_listed_by_name_and_place() {
        super::super::init().unwrap();
        let mut ax = WinAx::new(false).unwrap();
        let (region, frame) = ([0.0, 0.0, 1920.0, 1080.0], [1280, 720]);
        for _ in 0..3 {
            let start = Instant::now();
            // Nothing is in front on a locked or headless PC.
            let Some((target, tree)) = ax.front(region, frame) else {
                return;
            };
            let took = start.elapsed();
            let (table, truncated) = front_table(&tree, target, frame);
            println!(
                "{} read, {} listed, cut short: {truncated}, {took:?}",
                ax.store.len(),
                table.len()
            );
            for e in &table {
                let (x, y) = (e.x + e.w / 2, e.y + e.h / 2);
                assert!((0..1280).contains(&x) && (0..720).contains(&y), "{e:?}");
            }
            for role in [
                "button", "field", "document", "menuitem", "row", "cell", "link", "tab", "text",
            ] {
                let named = table.iter().filter(|e| e.role == role && e.title.is_some()).count();
                println!(
                    "  {role}: {} ({named} named)",
                    table.iter().filter(|e| e.role == role).count()
                );
            }
        }
    }
}
