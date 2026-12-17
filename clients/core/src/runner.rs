//! The command line both client binaries share.
//!
//! ```text
//! freeflow-windows --fake [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
//!                  [--live [--yes-live]] [--mode dry-run|background|guide|drive]
//!                  [--private NAME] [--seconds N]
//! ```
//!
//! Dry-run is the default: it shows what it would do. `--live` (`--mode drive`)
//! moves the real mouse and types, after the user types "live" in the terminal
//! or passes `--yes-live`. `--fake` uses the fake backends (fixture frame,
//! scripted accessibility tree, input recorder): nothing on this machine is
//! captured or touched. A risky step (send, delete, pay, credentials) asks the
//! user in a dialog (`RunHooks::confirm`); without one the answer is no.

use std::cell::RefCell;
use std::io::BufRead;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::backend::Backends;
use crate::privacy::{CaptureScope, TargetBinding, private_display};
use crate::protocol::{BrainEvent, CommandResult, DEFAULT_BRAIN_URL, Mode};
use crate::safety::{UserEvent, UserEventKind};
use crate::session::{Client, ClientConfig, Confirmer, FocusReader, UserMonitor};
use crate::transport::{Transport, WsTransport};

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub brain: String,
    pub text: Option<String>,
    pub mode: Mode,
    pub private: Option<String>,
    pub fake: bool,
    /// Skip the typed confirmation of a live run.
    pub yes_live: bool,
    pub seconds: u64,
    /// Run by the desktop app: print status lines, take the task from standard
    /// input ([`Words`], unless there is a `text`), and stop when it closes, so
    /// a run never outlives the window that started it.
    pub app: bool,
}

impl Args {
    /// Moves the real mouse and types.
    pub fn live(&self) -> bool {
        self.mode == Mode::Drive
    }
}

/// Long enough for a model on this computer, which may first load from disk.
pub const DEFAULT_SECONDS: u64 = 300;

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        brain: DEFAULT_BRAIN_URL.into(),
        text: None,
        mode: Mode::DryRun,
        private: None,
        fake: false,
        yes_live: false,
        seconds: DEFAULT_SECONDS,
        app: false,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--brain" => a.brain = value()?,
            "--text" => a.text = Some(value()?),
            "--mode" => a.mode = Mode::parse(&value()?).ok_or("mode is dry-run, background, guide or drive")?,
            "--live" => a.mode = Mode::Drive,
            "--yes-live" => a.yes_live = true,
            "--private" => a.private = Some(value()?),
            "--seconds" => a.seconds = value()?.parse().map_err(|_| "seconds must be a number")?,
            "--fake" => a.fake = true,
            "--app" => a.app = true,
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    if a.text.as_ref().is_some_and(|text| text.trim().is_empty()) {
        return Err("--text needs a non-empty request".into());
    }
    Ok(a)
}

pub const USAGE: &str = "\
usage: [--text TEXT] [--live [--yes-live]] [--private NAME] [--seconds N] [--brain URL]
       [--mode dry-run|background|guide|drive] [--fake] [--app]

  --text TEXT     what to do; without it only the connection is checked
  --live          move the real mouse and type (--mode drive). Default: dry-run, which only shows the plan
  --yes-live      do not ask for the typed confirmation of --live
  --private NAME  see and use only this app
  --seconds N     give up after N seconds (default 300)
  --brain URL     default ws://127.0.0.1:8765/v1/session
  --mode MODE     dry-run, background (act inside the --private app without the mouse), guide (answer only), drive
  --fake          test backends: nothing on this computer is captured or touched
  --app           for the desktop app: status lines, the task as JSON on standard input, and closing that
                  stops the run";

/// Live mode needs a yes from a person: `--yes-live`, or "live" typed in the
/// terminal. `ask` prints the question and reads one line; None without a
/// terminal.
pub fn consent(a: &Args, ask: impl FnOnce(&str) -> Option<String>) -> Result<(), String> {
    if !a.live() || a.yes_live || a.text.is_none() {
        return Ok(());
    }
    let question = "LIVE mode moves your mouse and types on this computer. Esc twice stops it, and it asks before \
                    it sends, deletes or pays.\nType 'live' to continue: ";
    match ask(question) {
        None => Err("no terminal to confirm the live run in; add --yes-live to skip the question".into()),
        Some(answer) if answer.trim() == "live" => Ok(()),
        Some(_) => Err("aborted: live mode was not confirmed".into()),
    }
}

/// [`consent`] with the real terminal.
pub fn ask_terminal(question: &str) -> Option<String> {
    use std::io::{IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        return None;
    }
    eprint!("{question}");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(n) if n > 0 => Some(line),
        _ => None,
    }
}

/// The fake app instance `--private` binds to in fake runs.
pub const FAKE_TARGET: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
/// A brain that was already running decides itself whether it allows live runs.
const LIVE_REFUSED_HINT: &str = "\nA live run needs a brain that allows it. Stop the one that is running and try again, \
     or start it with: freeflow serve --allow-live";
const TASK_TIMEOUT: &str = "timed out before the task ended";

/// The binaries' exit code for a run: 0 when the task finished (or there was
/// no task, only a connection check), 1 with the reason on stderr otherwise.
/// Lines already went to stdout, so a failed task still shows its results.
pub fn exit_code(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// The question a confirmation dialog shows. The summary quotes what is on
/// the screen, so it is cut and has no control characters.
pub fn confirm_text(summary: &str) -> String {
    let step: String = summary.chars().filter(|c| !c.is_control()).take(400).collect();
    format!("FreeFlow wants to do this:\n\n{step}\n\nAllow it?")
}

/// What an OS binary adds to [`run`]: the real Private-mode target and the
/// user-input monitor (low-level hooks on Windows).
pub struct RunHooks {
    /// The app instance `--private NAME` binds to.
    pub target: TargetBinding,
    /// User input from the OS monitor. The session owns it and polls it
    /// between brain messages and before every command (Esc twice stops
    /// everything, other input takes over).
    pub user_events: UserMonitor,
    /// Asks the user about a risky step; None says no to each.
    pub confirm: Option<Confirmer>,
    /// Reads the keyboard focus, so the brain knows what Space would press.
    pub focus: Option<FocusReader>,
    /// The desktop app can draw on this screen.
    pub draws: bool,
}

impl RunHooks {
    /// The hooks of a `--fake` run: the fake target and no user input.
    pub fn fake() -> Self {
        RunHooks {
            target: FAKE_TARGET,
            user_events: Box::new(Vec::new),
            confirm: None,
            focus: None,
            draws: true,
        }
    }
}

/// Connect, send one request, answer the brain until the task ends or time is up.
/// A timeout or a task the brain stopped is an error; its lines are dropped
/// (the binaries use [`run_with_output`], which prints them first).
pub fn run(client_name: &str, a: &Args, backends: Backends) -> Result<Vec<String>, String> {
    run_with(client_name, a, backends, RunHooks::fake())
}

/// [`run`] with a real target and a user-input monitor.
pub fn run_with(client_name: &str, a: &Args, backends: Backends, hooks: RunHooks) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    run_with_output(client_name, a, backends, hooks, |line| lines.push(line))?;
    Ok(lines)
}

/// [`run_with`] that hands each line to `output` as it comes, so command
/// results and replies stay visible even when the task fails.
pub fn run_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    // Don't submit a task the client would abandon at once.
    if a.text.is_some() && a.seconds == 0 {
        return Err(TASK_TIMEOUT.into());
    }
    let mut cfg = ClientConfig::new(client_name);
    cfg.mode = a.mode;
    cfg.drive_consent = a.live(); // the binaries call consent() first
    if let Some(name) = &a.private {
        // Select once. Capture still checks the bound instance on every frame.
        let display = if cfg.platform.as_deref() == Some("windows") {
            match backends.capture.displays().as_slice() {
                [] => return Err("no display".into()),
                [only] => only.id,
                displays => private_display(hooks.target, displays, &backends.capture.windows())
                    .ok_or_else(|| format!("no visible window of {name:?} on any display"))?,
            }
        } else {
            1
        };
        cfg.scope = CaptureScope::Private {
            display,
            binding: hooks.target,
            name: name.clone(),
        };
    }
    cfg.waits = a.app && a.text.is_none();
    cfg.draws = a.app && hooks.draws;
    let waits = cfg.waits;
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    let mut user_events = hooks.user_events;
    if let Some(confirm) = hooks.confirm {
        c.set_confirmer(confirm);
    }
    if let Some(focus) = hooks.focus {
        c.set_focus_reader(focus);
    }
    let created = c.start(Duration::from_secs(5)).map_err(|e| {
        // The brain says why it refused a session before it closes it.
        let why = log_lines("", c.log.drain(..)).concat();
        let hint = if a.live() { LIVE_REFUSED_HINT } else { "" };
        format!("{e}{why}{hint}")
    })?;
    if !a.app {
        output(format!("session {} with {}", created.session, created.brain));
    }
    let sent = c.capture_once()?;
    for line in log_lines("capture", c.log.drain(..)) {
        output(line);
    }
    if !sent {
        // A refused first capture (Private-mode plan or guard) used to leave
        // no trace: the run exited 0 with nothing on screen (#793).
        output("first capture sent no frame".into());
    }
    let mut task = a.text.clone().map(Words::typed);
    let later = Rc::default();
    if a.app {
        let input = app_input();
        if waits {
            task = wait_for_words(&mut c, &input, &mut user_events)?;
            if task.is_none() {
                return Ok(()); // the app did not need this run
            }
            c.capture_once()?;
        }
        user_events = with_app(user_events, input, Rc::clone(&later));
    }
    c.set_user_monitor(user_events);
    let mut shown = Shown {
        status: a.app,
        ..Shown::default()
    };
    let outcome = match &task {
        None => {
            output("no --text: connection check only".into());
            Ok(())
        }
        Some(words) => {
            c.send_spoken(&words.text, words.more)?;
            let start = Instant::now();
            let outcome = wait_for_task(
                &mut c,
                Duration::from_secs(a.seconds),
                || start.elapsed(),
                |c| {
                    shown.show(c, &mut output);
                    for words in later.borrow_mut().drain(..) {
                        c.send_spoken(&words.text, words.more)?;
                    }
                    Ok(())
                },
            );
            shown.show(&mut c, &mut output);
            outcome
        }
    };
    // Exit: let go of anything the agent still holds (the Drop does it too,
    // for error paths; this one reports what was released).
    let released = c.release_input();
    shown.show(&mut c, &mut output);
    if c.stopped() {
        output("stopped: Esc pressed twice".into());
    }
    if !released.is_empty() {
        output(format!("released: {}", released.join(", ")));
    }
    // Windows Background input refusals, one hint per command (public #900).
    for hint in c.refusal_hints() {
        output(hint);
    }
    // The rest of the session log: capture refusals, brain errors,
    // confirmations and release failures (public #907, #806).
    // What the run ends with is told by the caller, once and without a code.
    let told = outcome.as_ref().err().map(|why| format!(": {why}"));
    let told = |line: &String| line.starts_with("brain error ") && told.as_ref().is_some_and(|t| line.ends_with(t));
    for line in log_lines("log", c.log.drain(..).filter(|l| !told(l))) {
        output(line);
    }
    outcome
}

/// A line from the app: the task, whole or as far as the user has said it.
/// `more` is there for a spoken one; it is false with the last words.
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Words {
    text: String,
    #[serde(default)]
    more: Option<bool>,
}

impl Words {
    fn typed(text: String) -> Words {
        Words { text, more: None }
    }
}

/// What the app writes to standard input; the channel ends when it closes.
fn app_input() -> Receiver<Words> {
    let (tx, words) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(words) = serde_json::from_str(&line)
                && tx.send(words).is_err()
            {
                return;
            }
        }
    });
    words
}

/// The task, once the user has written it or said enough of it; None when the
/// app closed the input instead. What the user does until then is not for the
/// agent.
fn wait_for_words<T: Transport>(
    c: &mut Client<T>,
    input: &Receiver<Words>,
    user: &mut UserMonitor,
) -> Result<Option<Words>, String> {
    loop {
        match input.try_recv() {
            Ok(words) if !words.text.trim().is_empty() => {
                user();
                return Ok(Some(words));
            }
            Err(TryRecvError::Disconnected) => return Ok(None),
            _ => {}
        }
        c.pump(Duration::from_millis(10))?;
        user();
    }
}

/// The hand that pressed Start may still be moving for this long: that is not
/// the user taking over.
const HAND_LEAVES: Duration = Duration::from_millis(800);

/// The user's input, and Esc twice once `app` ends: the app went away or its
/// Stop button was pressed. It is the same stop, which lets go of what is held.
/// Further words of a spoken task go to `later`.
fn with_app(mut user: UserMonitor, app: Receiver<Words>, later: Rc<RefCell<Vec<Words>>>) -> UserMonitor {
    let start = Instant::now();
    let (mut last, mut open) = (0.0, true);
    Box::new(move || {
        let mut events = user();
        last = events.last().map_or(last, |e| e.t);
        if start.elapsed() < HAND_LEAVES {
            events.retain(|e| e.kind != UserEventKind::MouseMove);
        }
        let ended = loop {
            match app.try_recv() {
                Ok(words) => later.borrow_mut().push(words),
                Err(why) => break why == TryRecvError::Disconnected,
            }
        };
        if open && ended {
            open = false;
            let escape = UserEvent {
                kind: UserEventKind::KeyDown { escape: true },
                tag: 0,
                t: last,
            };
            events.extend([escape, escape]);
        }
        events
    })
}

/// How much of the session was already printed, so each command result and
/// reply shows once, as it happens.
#[derive(Default)]
struct Shown {
    /// Print what the brain is doing too (`--app`).
    status: bool,
    results: usize,
    said: usize,
    labels: usize,
}

impl Shown {
    fn show<T: Transport>(&mut self, c: &mut Client<T>, output: &mut impl FnMut(String)) {
        for mark in c.marks.drain(..) {
            output(format!("draw: {}", serde_json::json!(mark)));
        }
        let dry = c.cfg.mode == Mode::DryRun;
        for r in &c.results[self.results..] {
            output(result_line(c.lines.get(&r.cmd_id).unwrap_or(&r.cmd_id), r, dry));
        }
        for s in &c.said[self.said..] {
            output(format!("say: {s}"));
        }
        if self.status {
            for label in &c.labels[self.labels..] {
                output(format!("status: {label}"));
            }
        }
        (self.results, self.said, self.labels) = (c.results.len(), c.said.len(), c.labels.len());
    }
}

/// `would click 640 360`, `click 640 360`, or the line and why it failed.
fn result_line(line: &str, r: &CommandResult, dry: bool) -> String {
    match &r.error {
        Some(e) => format!("failed: {line} ({e})"),
        None if r.ok && dry => format!("would {line}"),
        None if r.ok => line.to_string(),
        None => format!("failed: {line}"),
    }
}

/// Session log lines for the terminal, each with `prefix`. A run whose
/// target stays hidden logs the same refusal on every capture, so repeats
/// in a row print once with a count.
pub fn log_lines(prefix: &str, log: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut runs: Vec<(String, usize)> = Vec::new();
    for line in log {
        match runs.last_mut() {
            Some((last, n)) if *last == line => *n += 1,
            _ => runs.push((line, 1)),
        }
    }
    runs.into_iter()
        .map(|(line, n)| match n {
            1 => format!("{prefix}: {line}"),
            n => format!("{prefix}: {line} (x{n})"),
        })
        .collect()
}

/// How often the screen goes to the brain.
const FRAME_EVERY: Duration = Duration::from_secs(1);
/// After an action: the first look, the next ones, and for how long.
const WATCH_FIRST: Duration = Duration::from_millis(200);
const WATCH_EVERY: Duration = Duration::from_millis(250);
const WATCH_FOR: Duration = Duration::from_secs(3);

/// Answer the brain until the task ends. `Ok` when it is done or the user
/// pressed Esc twice (their own stop, reported as a line); an error when the
/// brain stopped it or `budget` ran out. Polls take the remaining budget, so a
/// huge `--seconds` never overflows an `Instant`.
fn wait_for_task<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    mut elapsed: impl FnMut() -> Duration,
    mut progress: impl FnMut(&mut Client<T>) -> Result<(), String>,
) -> Result<(), String> {
    let mut last_frame = Duration::ZERO;
    let (mut acted, mut acted_at) = (c.acted(), None::<Duration>);
    loop {
        let remaining = budget.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        c.poll_user()?;
        if c.stopped() {
            return Ok(());
        }
        let event = c.pump(remaining.min(Duration::from_millis(100)))?;
        progress(c)?;
        if c.stopped() {
            return Ok(()); // Esc twice while a batch ran
        }
        if let Some(BrainEvent::TaskUpdated(t)) = event {
            match t.state.as_str() {
                "done" => return Ok(()),
                "stopped" => return Err(c.failure.clone().unwrap_or_else(|| "task stopped".into())),
                _ => {}
            }
        }
        // A read can cross both the refresh interval and the task timeout.
        let now = elapsed();
        if now >= budget {
            break;
        }
        if c.acted() > acted {
            acted = c.acted();
            acted_at = Some(now);
        }
        // What an action does shows within moments, and the model waits for it.
        let since = now.saturating_sub(last_frame);
        let due = match acted_at {
            // Not at once: that would show half of a window.
            Some(t) if last_frame < t + WATCH_FIRST => now >= t + WATCH_FIRST,
            Some(t) if now < t + WATCH_FOR => since >= WATCH_EVERY,
            _ => since >= FRAME_EVERY,
        };
        if due {
            c.capture_once()?;
            last_frame = elapsed();
        }
    }
    Err(TASK_TIMEOUT.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes;

    #[test]
    fn closing_the_app_is_esc_twice() {
        use crate::safety::{Decision, InputArbiter};
        let (tx, rx) = channel();
        let event = |kind| UserEvent { kind, tag: 0, t: 5.0 };
        let mut batches = vec![
            vec![],
            vec![event(UserEventKind::MouseMove), event(UserEventKind::Scroll)],
        ];
        let later = Rc::default();
        let mut monitor = with_app(
            Box::new(move || batches.pop().unwrap_or_default()),
            rx,
            Rc::clone(&later),
        );
        tx.send(Words::typed("and the rest".into())).unwrap();
        let seen: Vec<_> = monitor().iter().map(|e| e.kind).collect();
        assert_eq!(seen, [UserEventKind::Scroll], "the hand leaves, and nothing is added");
        assert_eq!(later.borrow()[0].text, "and the rest");
        drop(tx);
        let mut arbiter = InputArbiter::new();
        let last = monitor().into_iter().map(|e| arbiter.observe(e, true)).last();
        assert_eq!(last, Some(Decision::KillAll));
        assert!(monitor().is_empty(), "once");
    }

    #[test]
    fn the_app_sends_the_task_when_the_user_has_written_it() {
        let (transport, _brain) = crate::transport::mem_pair();
        let (backends, _) = fakes::backends(None);
        let mut c = Client::new(ClientConfig::new("test"), transport, backends);
        let mut user: UserMonitor = Box::new(Vec::new);
        let (tx, rx) = channel();
        let spoken: Words = serde_json::from_str(r#"{"text": "open the notes", "more": true}"#).unwrap();
        tx.send(Words::typed(" ".into())).unwrap();
        tx.send(spoken.clone()).unwrap();
        assert_eq!(wait_for_words(&mut c, &rx, &mut user), Ok(Some(spoken)));
        drop(tx);
        assert_eq!(wait_for_words(&mut c, &rx, &mut user), Ok(None), "the app went away");
    }

    #[test]
    fn log_lines_prefix_each_line_and_count_repeats() {
        // public #907: a hidden Private-mode target logs one refusal per
        // capture; the exit print says it once with a count.
        let log = [
            "no frame: NoTargetWindow",
            "no frame: NoTargetWindow",
            "brain error x: y",
            "no frame: NoTargetWindow",
        ];
        assert_eq!(
            log_lines("log", log.map(String::from)),
            [
                "log: no frame: NoTargetWindow (x2)",
                "log: brain error x: y",
                "log: no frame: NoTargetWindow",
            ]
        );
        assert!(log_lines("capture", Vec::new()).is_empty());
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn refresh_only_while_the_task_is_pending() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let check = |states: &[&str], seconds, expected, frames| {
            let (transport, mut brain) = mem_pair();
            let (backends, h) = fakes::backends(Some(FAKE_TARGET));
            let mut cfg = ClientConfig::new("test");
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding: FAKE_TARGET,
                name: "Fixture".into(),
            };
            let mut c = Client::new(cfg, transport, backends);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            c.capture_once().unwrap();
            for (i, state) in states.iter().enumerate() {
                let task = json!({"task_id": 1, "state": state, "title": "test"});
                brain
                    .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 + 2, &task))
                    .unwrap();
            }
            // The first read reaches the one-second refresh boundary.
            let budget = Duration::from_secs(seconds);
            let mut clock = [0, 1, 1, 1].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget), |_| Ok(()));
            assert_eq!(outcome, expected);
            assert_eq!(*h.grabs.borrow(), frames);
            assert_eq!(h.ax_reads.borrow().len(), frames as usize);
        };
        check(&["done"], u64::MAX, Ok(()), 1);
        check(&["stopped"], 2, Err("task stopped".into()), 1);
        check(&["active"], 1, Err(TASK_TIMEOUT.into()), 1);
        check(&["active", "done"], 2, Ok(()), 2);
    }

    #[test]
    fn results_say_what_ran_or_would() {
        let mut r = CommandResult {
            cmd_id: "c1".into(),
            ok: true,
            at: 0.0,
            error: None,
            observed: None,
        };
        assert_eq!(result_line("click 1 2", &r, true), "would click 1 2");
        assert_eq!(result_line("click 1 2", &r, false), "click 1 2");
        (r.ok, r.error) = (false, Some("stale_target".into()));
        assert_eq!(result_line("click 1 2", &r, false), "failed: click 1 2 (stale_target)");
    }

    #[test]
    fn dry_run_is_the_default_and_live_needs_a_yes() {
        let a = parse_args(&s(&["--fake", "--text", "hi"])).unwrap();
        assert_eq!(
            (a.mode, a.fake, a.brain.as_str()),
            (Mode::DryRun, true, DEFAULT_BRAIN_URL)
        );
        assert!(parse_args(&s(&["--text", "  "])).is_err());
        assert!(consent(&a, |_| panic!("a dry run asks nothing")).is_ok());
        for flags in [vec!["--live", "--text", "hi"], vec!["--mode", "drive", "--text", "hi"]] {
            let a = parse_args(&s(&flags)).unwrap();
            assert!(a.live());
            assert!(consent(&a, |q| q.contains("Esc twice").then(|| "live\r\n".into())).is_ok());
            assert!(
                consent(&a, |_| Some("yes\n".into()))
                    .unwrap_err()
                    .contains("not confirmed")
            );
            assert!(consent(&a, |_| None).unwrap_err().contains("--yes-live"));
        }
        let a = parse_args(&s(&["--live", "--yes-live", "--text", "hi"])).unwrap();
        assert!(consent(&a, |_| None).is_ok());
        assert!(
            !parse_args(&s(&["--yes-live"])).unwrap().live(),
            "it only skips the question"
        );
        assert!(parse_args(&s(&["--mode"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert_eq!(
            parse_args(&s(&["--mode", "background", "--private", "FixtureApp"]))
                .unwrap()
                .private
                .as_deref(),
            Some("FixtureApp")
        );
    }
}
