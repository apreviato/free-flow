//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI, Esc twice stops everything.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::apps::{self, App};
use crate::backend::{AxAction, Backends};
use crate::draw;
use crate::lines::{self, Line};
use crate::media::{self, MediaKind};
use crate::plan::{self, Mapping};
use crate::privacy::{self, CaptureScope, FrameGuard, TargetBinding};
use crate::protocol::mark::{Mark, Shape, is_drawing};
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, UserEvent, UserEventKind};
use crate::scale;
use crate::transport::{Incoming, Transport};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "freeflow-windows/0.2".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// `platform` in session.create (macos, windows, linux): the brain plans
    /// ctrl shortcuts on Windows and Linux. From the client name by default.
    pub platform: Option<String>,
    /// The task comes later (capability `waits`): a model on this computer may
    /// read the screen until then.
    pub waits: bool,
    /// Somebody shows [`Client::marks`] on the screen (capability `draw`).
    pub draws: bool,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            platform: platform_of(client_name).map(str::to_string),
            waits: false,
            draws: false,
        }
    }

    /// The drawings are in the pictures the model gets: only Windows leaves
    /// the window that shows them out.
    fn sees_marks(&self) -> bool {
        self.platform.as_deref() != Some("windows")
    }
}

/// Drains the user's input since the last call (the OS monitor).
pub type UserMonitor = Box<dyn FnMut() -> Vec<UserEvent>>;

/// Asks the user one yes/no question without blocking the session: it shows
/// the summary and answers on the channel. A dropped sender counts as no.
pub type Confirmer = Box<dyn FnMut(&str) -> Receiver<bool>>;

/// How long a question stays open. Below the brain's own 60 s, so a yes
/// never arrives after the brain gave up.
pub const CONFIRM_WAIT: Duration = Duration::from_secs(55);
/// After a yes, the user's hand is still on the mouse or keyboard: the answer
/// waits until their input pauses, or the step it allows would be taken for
/// a takeover.
const CONFIRM_QUIET: Duration = Duration::from_millis(400);
const CONFIRM_QUIET_MAX: Duration = Duration::from_secs(3);

/// What the client saw of the keyboard focus and the pointer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FocusReport {
    pub focus: Option<AxFocus>,
    pub pointer: Option<Point>,
}

/// Opens the reader of the focused element, on the thread that then uses it:
/// a thread of its own, so an app that hangs cannot stall the session.
pub type FocusReader = Box<dyn FnOnce() -> ReadFocus + Send>;
pub type ReadFocus = Box<dyn FnMut() -> FocusReport>;

/// How often the focus is read while the client acts.
const FOCUS_EVERY: Duration = Duration::from_millis(400);

struct FocusWatch {
    ask: Sender<()>,
    seen: Receiver<FocusReport>,
    /// The read under way: the last command that had run when it started.
    reading: Option<Option<String>>,
    last: Option<Instant>,
}

struct Asking {
    confirm_id: String,
    answer: Receiver<bool>,
    asked: Instant,
    approved: Option<Instant>,
}

// A command names the frame the model was looking at, and a model on this
// computer may look for a minute or more while a new frame goes out every
// second. A mapping is a few numbers: keep 20 minutes of them.
const KEEP_FRAMES: usize = 1200;
const KEEP_TABLES: usize = 64;

const POINTER_REFUSAL_HINT: &str =
    "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
const MAX_APPS: usize = 300;
const KEYBOARD_REFUSAL_HINT: &str = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";

struct InputRefusal {
    cmd_id: String,
    hint: &'static str,
}

/// Only attribute refusals when the plan identifies exactly one input family.
fn refusal_hint(events: &[plan::PlannedEvent]) -> Option<&'static str> {
    let (mut pointer, mut keys) = (false, false);
    for e in events {
        match e {
            plan::PlannedEvent::MouseMove { .. }
            | plan::PlannedEvent::MouseDown { .. }
            | plan::PlannedEvent::MouseUp { .. }
            | plan::PlannedEvent::Scroll { .. } => pointer = true,
            plan::PlannedEvent::KeyDown { .. }
            | plan::PlannedEvent::KeyUp { .. }
            | plan::PlannedEvent::Unicode { .. } => keys = true,
            plan::PlannedEvent::Sleep { .. } => {}
        }
    }
    match (pointer, keys) {
        (true, false) => Some(POINTER_REFUSAL_HINT),
        (false, true) => Some(KEYBOARD_REFUSAL_HINT),
        _ => None,
    }
}

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    pub session: Option<String>,
    seq: u32,
    frames: VecDeque<(u32, Mapping)>,
    guard: FrameGuard,
    /// What `open` can open; empty when the client cannot.
    apps: Vec<App>,
    tables: VecDeque<(String, Vec<AxElement>)>,
    last_table: Option<(Vec<AxElement>, [u32; 2])>,
    table_serial: u32,
    arbiter: InputArbiter,
    /// Commands not finished yet, the running one first.
    queue: VecDeque<WireCommand>,
    /// When the `wait` at the front of the queue is over.
    wake: Option<Instant>,
    /// Results not sent yet.
    finished: Vec<CommandResult>,
    stopped: bool,
    acted: usize,
    /// The OS user-input monitor (low-level hooks on Windows), polled between
    /// brain messages and before every command, so takeover and Esc twice
    /// fire while a batch runs.
    monitor: Option<UserMonitor>,
    /// How to ask the user; None answers every question with `cfg.confirm`.
    confirmer: Option<Confirmer>,
    /// Reads the keyboard focus for the brain's safety gate.
    focus: Option<FocusWatch>,
    /// The question on screen now.
    asking: Option<Asking>,
    /// When the user last touched the mouse or keyboard.
    last_input: Option<Instant>,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    /// The brain's last error, in words for the user.
    pub failure: Option<String>,
    pub said: Vec<String>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
    /// Drawings to show, in order. Whoever shows them takes them out.
    pub marks: Vec<Mark>,
    /// The model drew something since the user last cleared the screen.
    drew: bool,
    /// The screen the drawings are on.
    shown_on: Option<[f64; 4]>,
    /// The line of each command, by id, for the terminal.
    pub lines: HashMap<String, String>,
    /// Local Windows diagnostics, kept separate from the session log and wire results.
    refusals: Vec<InputRefusal>,
}

impl<T: Transport> Client<T> {
    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            frames: VecDeque::new(),
            guard,
            apps: Vec::new(),
            tables: VecDeque::new(),
            last_table: None,
            table_serial: 0,
            arbiter: InputArbiter::new(),
            queue: VecDeque::new(),
            wake: None,
            finished: Vec::new(),
            stopped: false,
            acted: 0,
            monitor: None,
            confirmer: None,
            focus: None,
            asking: None,
            last_input: None,
            log: Vec::new(),
            failure: None,
            said: Vec::new(),
            labels: Vec::new(),
            results: Vec::new(),
            marks: Vec::new(),
            drew: false,
            shown_on: None,
            lines: HashMap::new(),
            refusals: Vec::new(),
        }
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// How many commands posted input or opened something.
    pub fn acted(&self) -> usize {
        self.acted
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let target_app = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => Some(name.clone()),
            CaptureScope::FullScreen { .. } => None,
        };
        let mut capabilities = vec![CAPABILITIES[0].to_string()];
        if target_app.is_some() || self.lists_front() {
            capabilities.push(CAPABILITIES[1].to_string()); // element tables need a bound target
        }
        if self.cfg.waits {
            capabilities.push(CAPABILITIES[2].to_string());
        }
        if self.cfg.draws {
            let some = if self.cfg.sees_marks() { 5 } else { 4 };
            capabilities.extend(CAPABILITIES[3..some].iter().map(|c| c.to_string()));
        }
        // Private mode stays in one app, and tells nothing about the others.
        if target_app.is_none()
            && let Some(apps) = &mut self.b.apps
        {
            self.apps = apps.list();
        }
        if !self.apps.is_empty() {
            capabilities.push(CAPABILITIES[5].to_string());
        }
        // The brain uses the first display until the frame metadata arrives.
        let mut displays = self.b.capture.displays();
        if self.cfg.platform.as_deref() == Some("windows")
            && let CaptureScope::Private { display, .. } = self.cfg.scope
            && let Some(index) = displays.iter().position(|d| d.id == display)
        {
            displays[..=index].rotate_right(1);
        }
        let create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays,
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode.posts_nothing() {
                "dry-run".into()
            } else {
                self.b.input.name().into()
            },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            platform: self.cfg.platform.clone(),
            apps: (!self.apps.is_empty()).then(|| {
                self.apps
                    .iter()
                    .take(MAX_APPS)
                    .map(|a| a.name.chars().take(80).collect())
                    .collect()
            }),
        };
        self.send(ev::SESSION_CREATE, &create)?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(BrainEvent::SessionCreated(c)) = self.pump(deadline - Instant::now())? {
                let (least, most) = scale::MAX_EDGE_RANGE;
                let edge = c.max_edge.unwrap_or(scale::DEFAULT_MAX_EDGE).clamp(least, most);
                self.b.capture.set_max_edge(edge);
                return Ok(c);
            }
        }
        Err("no session.created from the brain".into())
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_spoken(text, None)
    }

    /// A task the user dictates, as far as it goes: `more` is true until the
    /// last words.
    pub fn send_spoken(&mut self, text: &str, more: Option<bool>) -> Result<(), String> {
        let mut data = json!({ "text": text });
        if let Some(more) = more {
            data["more"] = more.into();
        }
        self.send(ev::INPUT_TEXT_APPEND, &data)
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        // Live layout first (#748): bounds, windows and input must agree
        // with the OS right now, not with startup coordinates.
        self.b.capture.refresh();
        let display = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(display).ok_or("unknown display")?;
        let windows = self.b.capture.windows();
        let plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                return Ok(false);
            }
        };
        // Commands run in this same loop, so every input acknowledged so far
        // was posted before this instant and none during the grab.
        let captured = self.now();
        let frame = self.b.capture.grab(display, &plan)?;
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log
                .push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            return Ok(false);
        }
        self.seq += 1;
        let seq = self.seq;
        let size = [frame.width, frame.height];
        self.t
            .send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
            captured: Some(captured),
        };
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back((
            seq,
            Mapping {
                region: plan.region,
                frame: size,
            },
        ));
        if self.cfg.draws && self.shown_on != Some(plan.region) {
            self.shown_on = Some(plan.region);
            self.marks.push(Shape::Screen { rect: plan.region }.into());
        }
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if let Some(target) = self.binding() {
            let tree = self.b.ax.tree(target, plan.region, size)?;
            self.send_table(privacy::element_table(&tree, target, size), seq, size)?;
        } else if self.lists_front() {
            // An empty table as well: the last one is about another window.
            let front = self.b.ax.front(plan.region, size);
            let table = front.map(|(target, tree)| privacy::front_table(&tree, target, size));
            self.send_table(table.unwrap_or_default(), seq, size)?;
        }
        Ok(true)
    }

    /// The full screen is shared and the agent acts on it: the model gets the
    /// controls of the window in front by name and place, so that it does not
    /// have to aim at them in the picture.
    fn lists_front(&self) -> bool {
        self.binding().is_none() && matches!(self.cfg.mode, Mode::Drive | Mode::DryRun) && self.b.ax.reads_front()
    }

    fn send_table(
        &mut self,
        (elements, truncated): (Vec<AxElement>, bool),
        seq: u32,
        size: [u32; 2],
    ) -> Result<(), String> {
        if self.last_table.as_ref() == Some(&(elements.clone(), size))
            && let Some((table, _)) = self.tables.back()
        {
            let table = table.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: size,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                },
            );
        }
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back((table.clone(), elements.clone()));
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some((elements.clone(), size));
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
            },
        )
    }

    /// Receive and handle at most one message, and carry on after a `wait`
    /// that is over. Returns early when a `wait` ends before `timeout`.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        self.poll_confirm()?;
        self.poll_focus()?;
        let left = |t: Instant| t.saturating_duration_since(Instant::now());
        let timeout = self.wake.map_or(timeout, |t| timeout.min(left(t)));
        let text = match self.t.recv(timeout)? {
            // Only when nothing has arrived: a stop already sent comes first.
            None => return self.run_queue().map(|_| None),
            Some(Incoming::Binary(_)) => return Ok(None), // agent voice: not in this skeleton
            Some(Incoming::Closed) => return Err("brain closed the session".into()),
            Some(Incoming::Text(t)) => t,
        };
        let event = BrainEvent::parse(&text)?;
        self.handle(&event)?;
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => self.session = Some(c.session.clone()),
            BrainEvent::Label(l) => {
                if matches!(l.label.as_str(), "Paused" | "Listening") {
                    // The task ended. As on macOS, what is left never runs and
                    // nothing stays held; the brain forgets its holds here too.
                    self.queue.clear();
                    self.wake = None;
                    self.release_input();
                }
                self.labels.push(l.label.clone());
            }
            BrainEvent::Say(s) => self.said.push(s.text.clone()),
            BrainEvent::Error(e) => {
                self.log.push(format!("brain error {}: {}", e.code, e.message));
                self.failure = Some(e.message.clone());
            }
            BrainEvent::Commands(c) => {
                self.lines
                    .extend(c.cmds.iter().map(|c| (c.cmd_id.clone(), c.line.clone())));
                self.queue.extend(c.cmds.iter().cloned());
                self.run_queue()?;
            }
            BrainEvent::ConfirmRequest(r) => {
                // One question at a time, and none once the user stopped it.
                if let (Some(ask), false, None) = (self.confirmer.as_mut(), self.stopped, &self.asking) {
                    self.log.push(format!("asked: {}", r.summary));
                    self.asking = Some(Asking {
                        confirm_id: r.confirm_id.clone(),
                        answer: ask(&r.summary),
                        asked: Instant::now(),
                        approved: None,
                    });
                } else {
                    let approved =
                        self.confirmer.is_none() && self.cfg.confirm == ConfirmPolicy::Approve && !self.stopped;
                    self.log.push(format!("confirm {:?}: {}", approved, r.summary));
                    self.reply(r.confirm_id.clone(), approved)?;
                }
            }
            BrainEvent::AxQuery(q) => {
                // Only the bound target's elements; without one, nothing (no other app is read).
                let (elements, frame) = match (self.binding(), self.frames.back().map(|(_, m)| *m)) {
                    (Some(target), Some(m)) => {
                        let tree = self.b.ax.tree(target, m.region, m.frame)?;
                        (privacy::element_table(&tree, target, m.frame).0, Some(m.frame))
                    }
                    _ => (Vec::new(), None),
                };
                let app = match &self.cfg.scope {
                    CaptureScope::Private { name, .. } => Some(name.clone()),
                    CaptureScope::FullScreen { .. } => None,
                };
                self.send(
                    ev::AX_RESULT,
                    &AxResult {
                        query_id: q.query_id.clone(),
                        app,
                        elements,
                        frame,
                    },
                )?;
            }
            BrainEvent::TaskUpdated(_) | BrainEvent::Other(_) => {}
        }
        Ok(())
    }

    fn reply(&mut self, confirm_id: String, approved: bool) -> Result<(), String> {
        self.send(ev::CONFIRM_REPLY, &ConfirmReply { confirm_id, approved })
    }

    /// Send the user's answer once there is one. No answer in time, a closed
    /// dialog or a stop counts as no.
    fn poll_confirm(&mut self) -> Result<(), String> {
        let Some(asking) = self.asking.as_mut() else {
            return Ok(());
        };
        let approved = if self.stopped || asking.asked.elapsed() >= CONFIRM_WAIT {
            false
        } else if let Some(at) = asking.approved {
            let quiet = self.last_input.map_or(at, |t| t.max(at)).elapsed() >= CONFIRM_QUIET;
            if !quiet && at.elapsed() < CONFIRM_QUIET_MAX {
                return Ok(());
            }
            true
        } else {
            match asking.answer.try_recv() {
                Ok(true) => {
                    asking.approved = Some(Instant::now());
                    return Ok(());
                }
                Err(TryRecvError::Empty) => return Ok(()),
                Ok(false) | Err(TryRecvError::Disconnected) => false,
            }
        };
        let confirm_id = std::mem::take(&mut asking.confirm_id);
        self.asking = None;
        self.log
            .push(format!("answer: {}", if approved { "yes" } else { "no" }));
        self.reply(confirm_id, approved)
    }

    /// Run queued commands up to a `wait` that is not over, and send their
    /// results. It never sleeps: frames, queries and stop go on meanwhile.
    fn run_queue(&mut self) -> Result<(), String> {
        while let Some(c) = self.queue.front().cloned() {
            // The user moves first: a takeover or Esc twice since the last
            // command NACKs the rest, which then never run.
            if self.poll_user()? != Decision::Ignore {
                break;
            }
            if let Ok(Line::Wait { ms }) = lines::parse(&c.line)
                && !self.stopped
            {
                let now = Instant::now();
                if now < *self.wake.get_or_insert(now + Duration::from_millis(ms)) {
                    break;
                }
                self.wake = None;
            }
            let result = self.execute(&c);
            self.finished.push(result);
            self.queue.pop_front();
        }
        self.send_results()
    }

    fn send_results(&mut self) -> Result<(), String> {
        if self.finished.is_empty() {
            return Ok(());
        }
        let results = std::mem::take(&mut self.finished);
        self.results.extend(results.iter().cloned());
        self.send(ev::COMMAND_RESULTS, &CommandResults { results })
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        let outcome = self.run(c);
        let at = self.now();
        match outcome {
            Ok(observed) => {
                let via = observed["via"].as_str().unwrap_or_default();
                if !matches!(via, "noop" | "dry-run" | "overlay") {
                    self.acted += 1;
                }
                CommandResult {
                    cmd_id: c.cmd_id.clone(),
                    ok: true,
                    at,
                    error: None,
                    observed: Some(observed),
                }
            }
            Err(error) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(error),
                observed: None,
            },
        }
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        if is_drawing(&c.line) {
            return self.draw(c);
        }
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if !line.posts_input() {
            return Ok(json!({ "via": "noop" }));
        }
        let target = self.binding();
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, target.is_some())?;
        if line.is_element() {
            return self.run_element(c, &line);
        }
        if matches!(&line, Line::Release { key } if key == "all") {
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["release all"] }));
            }
            // The brain's own `release all` ends a drag where the pointer is.
            let released = self.release(false);
            return Ok(json!({ "via": "hid-events", "released": released }));
        }
        if let Line::Open { target } = &line {
            return self.open(target);
        }
        let mapping = self.mapping(c)?;
        let events = plan::plan(&line, &mapping)?;
        self.show_place(&line, &mapping);
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        match self.b.input.post(&events, self.cfg.mode, target) {
            Ok(via) => Ok(json!({ "via": via })),
            Err(e) => {
                // Part of the events may have gone out: let go of anything
                // the agent still holds before reporting the failure.
                let released = self.release_input();
                if !released.is_empty() {
                    self.log.push(format!("released after a failed post: {released:?}"));
                }
                if self.cfg.platform.as_deref() == Some("windows")
                    && self.cfg.mode == Mode::Background
                    && e == "off_target_window"
                    && let Some(hint) = refusal_hint(&events)
                {
                    self.refusals.push(InputRefusal {
                        cmd_id: c.cmd_id.clone(),
                        hint,
                    });
                }
                Err(e)
            }
        }
    }

    /// The frame the model was looking at when it wrote `c`.
    fn mapping(&self, c: &WireCommand) -> Result<Mapping, String> {
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let frame = self.frames.iter().find(|(s, _)| *s == seq);
        Ok(frame.ok_or("no_frame_mapping")?.1)
    }

    /// A drawing line. Without somebody to show it, it does nothing.
    fn draw(&mut self, c: &WireCommand) -> Result<Value, String> {
        if !self.cfg.draws {
            return Ok(json!({ "via": "noop" }));
        }
        let mapping = self.mapping(c)?;
        if let Some(mark) = draw::parse(&c.line, &mapping) {
            self.marks.push(mark.map_err(|e| format!("bad_command: {e}"))?);
            self.drew = true;
        }
        Ok(json!({ "via": "overlay" }))
    }

    /// Show where a pointer line acts, or would. Not where the model would see
    /// it in the pictures of a live task.
    fn show_place(&mut self, line: &Line, m: &Mapping) {
        if !self.cfg.draws || (self.cfg.sees_marks() && self.cfg.mode != Mode::DryRun) {
            return;
        }
        let at = |x, y| m.to_global(x, y).map(|(x, y)| [x, y]);
        let shape = match *line {
            Line::Click { x, y, .. } | Line::Double { x, y } => at(x, y).map(|at| Shape::Click { at }),
            Line::Drag { x1, y1, x2, y2 } => at(x1, y1).and_then(|a| {
                let points = vec![a, at(x2, y2)?];
                Ok(Shape::Path { points, arrow: true })
            }),
            _ => return,
        };
        if let Ok(shape) = shape {
            self.marks.push(shape.into());
        }
    }

    /// Esc also takes the model's drawings away, and the model is told.
    fn clear_marks(&mut self) -> Result<(), String> {
        if !std::mem::take(&mut self.drew) {
            return Ok(());
        }
        self.marks.push(Shape::Clear.into());
        self.send(ev::DRAW_EVENT, &json!({ "kind": "cleared", "by": "user" }))
    }

    /// Let go of every key and button the agent holds (drive mode), as a stop
    /// does: a held mouse button goes back to where it went down first.
    /// Returns the names released; a failure is logged, never fatal.
    pub fn release_input(&mut self) -> Vec<String> {
        self.release(true)
    }

    fn release(&mut self, back: bool) -> Vec<String> {
        if self.cfg.mode.posts_nothing() {
            return Vec::new();
        }
        let res = if back {
            self.b.input.let_go()
        } else {
            self.b.input.release_all()
        };
        match res {
            Ok(names) => names,
            Err(e) => {
                self.log.push(format!("release failed: {e}"));
                Vec::new()
            }
        }
    }

    /// The OS user-input monitor, polled between brain messages and before
    /// every command.
    pub fn set_user_monitor(&mut self, monitor: UserMonitor) {
        self.monitor = Some(monitor);
    }

    /// Report the keyboard focus while the client acts. Without it the brain
    /// cannot tell a text field from a Send button, and asks the user before
    /// every space and Return.
    pub fn set_focus_reader(&mut self, open: FocusReader) {
        let (ask, asked) = channel();
        let (tell, seen) = channel();
        std::thread::spawn(move || {
            let mut read = open();
            while asked.recv().is_ok() {
                if tell.send(read()).is_err() {
                    break;
                }
            }
        });
        self.focus = Some(FocusWatch {
            ask,
            seen,
            reading: None,
            last: None,
        });
    }

    /// Send a finished focus read as `client.state`, and start the next.
    fn poll_focus(&mut self) -> Result<(), String> {
        if self.cfg.mode.posts_nothing() || self.session.is_none() || self.stopped {
            return Ok(());
        }
        let after = self.results.last().map(|r| r.cmd_id.clone());
        let Some(w) = self.focus.as_mut() else {
            return Ok(());
        };
        let mut report = None;
        if let Some(started_after) = &w.reading {
            match w.seen.try_recv() {
                Ok(mut r) => {
                    // The brain drops a read that a later command made stale.
                    if let Some(f) = r.focus.as_mut() {
                        f.after_cmd = started_after.clone();
                    }
                    w.reading = None;
                    report = Some(r);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.focus = None;
                    return Ok(());
                }
            }
        } else if w.last.is_none_or(|t| t.elapsed() >= FOCUS_EVERY) && w.ask.send(()).is_ok() {
            w.last = Some(Instant::now());
            w.reading = Some(after);
        }
        match report {
            Some(r) => {
                let held = self.b.input.held();
                self.report_state(held, r.pointer.unwrap_or(Point { x: 0.0, y: 0.0 }), None, r.focus)
            }
            None => Ok(()),
        }
    }

    /// Ask the user about risky steps instead of answering with `cfg.confirm`.
    pub fn set_confirmer(&mut self, confirmer: Confirmer) {
        self.confirmer = Some(confirmer);
    }

    /// Feed everything the user did since the last poll to the session.
    /// Returns the strongest decision (KillAll over Interrupt over Ignore).
    pub fn poll_user(&mut self) -> Result<Decision, String> {
        let events = match self.monitor.as_mut() {
            Some(m) => m(),
            None => return Ok(Decision::Ignore),
        };
        let mut strongest = Decision::Ignore;
        if events.iter().any(|e| e.tag != safety::EVENT_TAG) {
            self.last_input = Some(Instant::now());
        }
        for e in events {
            if e.tag != safety::EVENT_TAG && e.kind == (UserEventKind::KeyDown { escape: true }) {
                self.clear_marks()?;
            }
            match self.on_user_event(e)? {
                Decision::KillAll => strongest = Decision::KillAll,
                Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                _ => {}
            }
        }
        Ok(strongest)
    }

    /// `open "name"`: no input events. A session with a target app opens only
    /// that app (`Notepad` is `notepad.exe`). Dry-run plans it; a client
    /// without a launcher says so instead of acknowledging it.
    fn open(&mut self, name: &str) -> Result<Value, String> {
        let app = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
        if let CaptureScope::Private { name: target, .. } = &self.cfg.scope
            && app(name) != app(target)
        {
            return Err("off_target_app".into());
        }
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        let Some(launcher) = self.b.apps.as_mut().filter(|_| !self.apps.is_empty()) else {
            return Err("bad_command: this client cannot open apps or folders yet".into());
        };
        if apps::is_web_link(name) {
            launcher.open(name)?;
            return Ok(json!({ "via": "shell" }));
        }
        let app = apps::find(&self.apps, name).map_err(|close| format!("open_not_found: {}", close.join(", ")))?;
        launcher.open(&app.id)?;
        Ok(json!({ "via": "shell", "opened_app": app.name }))
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let bound = self.binding();
        if bound.is_none() && !self.lists_front() {
            return Err("no_target_app".into());
        }
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        let (_, table) = self.tables.iter().find(|(t, _)| *t == r.table).ok_or("stale_target")?;
        let el = table.iter().find(|e| e.n == Some(n)).cloned().ok_or("stale_target")?;
        // Re-read: the element must still be there with the same role, name and frame.
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let (target, now) = if bound.is_none()
            && let Some(target) = self.b.ax.unmoved(&el, m.region, m.frame)
        {
            (target, vec![el.clone()])
        } else {
            let (target, tree) = match bound {
                Some(target) => (target, self.b.ax.tree(target, m.region, m.frame)?),
                None => {
                    self.b.ax.forget();
                    self.b.ax.front(m.region, m.frame).ok_or("stale_target")?
                }
            };
            (target, privacy::element_table(&tree, target, m.frame).0)
        };
        let same = |e: &AxElement| {
            e.role == el.role
                && (
                    e.title.as_ref(),
                    e.label.as_ref(),
                    e.placeholder.as_ref(),
                    e.id.as_ref(),
                ) == (
                    el.title.as_ref(),
                    el.label.as_ref(),
                    el.placeholder.as_ref(),
                    el.id.as_ref(),
                )
                && (e.x - el.x).abs() <= 1
                && (e.y - el.y).abs() <= 1
                && (e.w - el.w).abs() <= 1
                && (e.h - el.h).abs() <= 1
        };
        let current = now.into_iter().find(same).ok_or("stale_target")?;
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        // Background mode must not steal foreground focus (#747): a Focus
        // action (or Press on a text field, which focuses) is refused
        // recoverably so the planner can use coordinates or ask for Drive.
        // Dry-run above already planned it without posting anything.
        if self.cfg.mode == Mode::Background
            && (matches!(action, AxAction::Focus)
                || (matches!(action, AxAction::Press)
                    && matches!(current.role.as_str(), "field" | "combobox" | "document")))
        {
            return Err(
                "background_focus: focusing would steal the foreground in Background mode; use coordinates or Drive mode"
                    .into(),
            );
        }
        if bound.is_none() {
            return self.click_element(&current, line, &m);
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        let via = self.b.ax.act(target, &current, &action)?;
        Ok(json!({ "via": via, "element": read_back }))
    }

    /// With the whole desktop at hand an element is used as a person would: a
    /// real click in its middle, then the keys. Every app understands that,
    /// also where its accessibility actions do nothing.
    fn click_element(&mut self, el: &AxElement, line: &Line, m: &Mapping) -> Result<Value, String> {
        let click = Line::Click {
            x: el.x + el.w / 2,
            y: el.y + el.h / 2,
            button: lines::Button::Left,
            count: 1,
        };
        let mut events = plan::plan(&click, m)?;
        if let Line::TypeElement { text, .. } = line {
            events.extend(plan::plan(&Line::Type { text: text.clone() }, m)?);
        }
        self.show_place(&click, m);
        let element = json!({ "role": el.role, "title": el.title, "label": el.label });
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned, "element": element }));
        }
        match self.b.input.post(&events, self.cfg.mode, None) {
            Ok(via) => Ok(json!({ "via": via, "element": element })),
            Err(e) => {
                self.release_input();
                Err(e)
            }
        }
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight.
    ///
    /// Takeover follows the macOS client: it applies while commands are in
    /// flight or the agent holds a key or button, and not in background or
    /// guide mode (the user keeps working elsewhere there). Esc twice applies
    /// in every mode. Both let go of whatever the agent holds.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        let interrupts = !matches!(self.cfg.mode, Mode::Background | Mode::Guide);
        let busy = interrupts && (!self.queue.is_empty() || !self.b.input.held().is_empty());
        let d = self.arbiter.observe(e, busy);
        let scope = match d {
            Decision::Ignore => return Ok(d),
            Decision::Interrupt => NackScope::UserInput,
            Decision::KillAll => {
                self.stopped = true;
                NackScope::Escape
            }
        };
        let released = self.release_input();
        self.wake = None;
        let cmd_ids: Vec<String> = self.queue.drain(..).map(|c| c.cmd_id).collect();
        let at = self.now();
        self.finished.extend(cmd_ids.iter().map(|id| CommandResult {
            cmd_id: id.clone(),
            ok: false,
            at,
            error: Some("bad_command: interrupted by the user".into()),
            observed: None,
        }));
        let nack = InputNack {
            scope,
            cmd_ids,
            released,
        };
        self.send(ev::INPUT_NACK, &nack)?;
        self.send_results()?;
        Ok(d)
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
    ) -> Result<(), String> {
        self.report_state(held, pointer, frontmost, None)
    }

    fn report_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
        ax_focus: Option<AxFocus>,
    ) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            ax_focus,
        };
        self.send(ev::CLIENT_STATE, &state)
    }

    /// The CLI prints these once at exit, after releasing input.
    pub fn refusal_hints(&self) -> impl Iterator<Item = String> + '_ {
        self.refusals.iter().map(|r| format!("{}: {}", r.cmd_id, r.hint))
    }
}

/// Exit, an error or a panic: never leave a key or button down.
impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        let _ = self.release_input();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_hint_needs_one_unambiguous_input_family() {
        use crate::lines::parse;
        use crate::plan::plan;
        let m = Mapping {
            region: [0.0, 0.0, 10.0, 10.0],
            frame: [10, 10],
        };
        let planned = |l: &str| plan(&parse(l).unwrap(), &m).unwrap();
        assert_eq!(refusal_hint(&planned("click 1 1")), Some(POINTER_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned(r#"type "x""#)), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("press a")), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("wait 10")), None, "sleeps only");
        assert_eq!(refusal_hint(&[]), None, "nothing to post");
        let mixed = [planned("click 1 1"), planned("press a")].concat();
        assert_eq!(refusal_hint(&mixed), None, "both families: no guess");
    }
}
