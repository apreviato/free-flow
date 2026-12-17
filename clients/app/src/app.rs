//! What the app does: background commands, tasks, and the window itself. What
//! it shows is in `app/bar.rs` and `app/settings.rs`.
//!
//! There is one small window, the bar. It lives in the tray, a shortcut brings
//! it up, and it grows only when it has something to show.

mod bar;
mod model;
mod settings;

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Pos2, Ui, Vec2, ViewportCommand};
use freeflow_protocol::mark::Shape;
use serde_json::{Value, json};

use crate::activity::{self, Entry, Heard, Kind};
use crate::brain::{Info, Job, Line, Settings};
use crate::overlay::{self, Board};
use crate::shell::{self, OnlyCopy, Prefs, Request, Shortcuts, Tray};
use crate::theme;
use crate::voice::{self, Voice};
use model::Choosing;

/// The window's width; its height follows what it shows.
pub const WIDTH: f32 = 640.0;
pub const START_SIZE: [f32; 2] = [WIDTH, 96.0];
/// Older lines are dropped.
const KEEP_ENTRIES: usize = 500;
const KEEP_DETAILS: usize = 8;
/// Sound levels shown while listening.
const KEEP_LEVELS: usize = 28;
/// A shortcut takes the focus away for a moment on X11, and a window that was
/// just shown still reports its old focus. Both are over after this.
const SETTLE: Duration = Duration::from_millis(250);
/// How long the last words of a dictation may take to be written down: the
/// first time the model is still being loaded.
const WRITE_MAX: Duration = Duration::from_secs(120);
/// How long a hidden bar may still be on the screen.
const BAR_LEAVES: Duration = Duration::from_millis(200);

/// What the bar shows below itself.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Activity,
    Settings,
    /// The question before the first live task.
    /// The voice is not set up.
    Voice,
}

/// What a background command is for.
enum Work {
    Save,
    VoiceModel,
    /// The voice that reads aloud is on its way.
    Speaker,
    /// The models of the service on the settings page.
    Models,
    /// Keys, sign-out, a service that goes: the settings are read again after it.
    Change,
    AddService,
    SignIn,
}

/// A client and a brain that already run, and wait for the task. Starting them
/// takes a second or two, and a model on this computer reads the screen
/// meanwhile; with them ready a task begins at once.
struct Ready {
    job: Job,
    live: bool,
}

/// What the user may want next, when a task has ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Again {
    /// For real, what the preview showed.
    DoIt,
    /// It was stopped or failed; `true`: it was a live one.
    Retry(bool),
    /// The model asked something.
    Answer,
}

impl Again {
    fn label(self) -> &'static str {
        match self {
            Again::DoIt => "Do it now",
            Again::Retry(_) => "Try again",
            Again::Answer => "Answer",
        }
    }
}

struct Run {
    job: Job,
    /// Not sent yet, and when it may be.
    task: Option<(Instant, Value)>,
    /// The user is still saying the task.
    more: bool,
    live: bool,
    status: &'static str,
    /// When that began.
    since: Instant,
    /// The last step, for the live bar.
    step: String,
    /// Something was already reported as an error.
    explained: bool,
    /// Esc twice ended it.
    stopped: bool,
    /// The last lines that are shown only when nothing else explains a failure.
    details: Vec<String>,
}

pub struct FreeFlow {
    python: PathBuf,
    ctx: egui::Context,
    requests: Receiver<Request>,
    send: Sender<Request>,
    tray: Option<Tray>,
    shortcuts: Shortcuts,
    prefs: Prefs,
    only: OnlyCopy,

    panel: Panel,
    info: Option<Info>,
    /// The settings page's copies, not saved yet.
    draft: Settings,
    draft_prefs: Prefs,
    choosing: Choosing,
    autostart: bool,
    work: Option<(Work, Job)>,
    /// The look at the settings and the models, with what it printed so far.
    checking: Option<(String, Job)>,
    /// What writes down the user's words now, and one that already runs and
    /// opens the microphone when it is told to: that takes a second less.
    ear: Option<Job>,
    spare_ear: Option<Job>,
    /// How the last background command ended, and whether it went well.
    note: Option<(bool, String)>,
    voice_progress: Option<f32>,
    speaker_progress: Option<f32>,
    /// What the microphone is doing.
    listening: Option<&'static str>,
    levels: Vec<f32>,
    /// What was typed before the microphone opened, and that with what was
    /// understood since.
    typed: String,
    heard: String,
    /// The voice shortcut was pressed: listen as soon as it is known how.
    want_listen: bool,
    /// Enter was pressed while the model was still looked for.
    want_start: bool,

    task: String,
    /// What was asked for before, and the one that Up brought back.
    recent: Vec<String>,
    recalled: Option<usize>,
    /// Put the cursor after the text.
    to_end: bool,
    again: Option<Again>,
    live: bool,
    run: Option<Run>,
    prepared: Option<Ready>,
    /// Preparing failed: not before something changed.
    gave_up: bool,
    /// Jobs that were stopped and are about to end.
    leaving: Vec<Job>,
    entries: Vec<Entry>,
    board: Board,
    voice: Voice,
    /// To be said once the microphone is off.
    unsaid: Vec<String>,
    /// What is wrong with the voice for this language, looked up once.
    voice_for: Option<(String, Option<&'static str>)>,

    /// What the button under the pointer does.
    hovered: Option<String>,
    focus_text: bool,
    had_focus: bool,
    /// When the focus went elsewhere, and when the bar was shown.
    lost_at: Option<Instant>,
    shown_at: Instant,
    height: f32,
    placed: bool,
    hidden: bool,
    /// Hand the keyboard back to the app behind at the next chance.
    leave_focus: bool,
    quitting: bool,
}

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

/// Which of `n` earlier tasks comes next from the one at `now`, the newest
/// being the last.
fn older(n: usize, now: Option<usize>, back: bool) -> Option<usize> {
    match now {
        None if back => n.checked_sub(1),
        None => None,
        Some(i) if back => Some(i.saturating_sub(1)),
        Some(i) => Some(i + 1).filter(|i| *i < n),
    }
}

impl FreeFlow {
    pub fn new(cc: &eframe::CreationContext<'_>, python: PathBuf, only: OnlyCopy, hidden: bool) -> FreeFlow {
        theme::apply(&cc.egui_ctx);
        theme::round_window();
        let (tx, requests) = channel();
        let sender = |ctx: &egui::Context, tx: &Sender<Request>| {
            let (ctx, tx) = (ctx.clone(), tx.clone());
            move |r: Request| {
                let _ = tx.send(r);
                ctx.request_repaint();
            }
        };
        only.watch(sender(&cc.egui_ctx, &tx));
        let tray = Tray::new(sender(&cc.egui_ctx, &tx));
        let prefs = Prefs::load(only.dir());
        let mut app = FreeFlow {
            python,
            ctx: cc.egui_ctx.clone(),
            requests,
            // Without a tray there would be no way back from a hidden start.
            hidden: hidden && tray.is_some(),
            tray,
            shortcuts: Shortcuts::new(&prefs, sender(&cc.egui_ctx, &tx)),
            send: tx,
            draft_prefs: prefs.clone(),
            only,
            panel: Panel::Activity,
            info: None,
            draft: Settings::default(),
            choosing: Choosing::default(),
            autostart: shell::autostart(),
            work: None,
            checking: None,
            ear: None,
            spare_ear: None,
            note: None,
            voice_progress: None,
            speaker_progress: None,
            listening: None,
            levels: Vec::new(),
            typed: String::new(),
            heard: String::new(),
            want_listen: false,
            want_start: false,
            task: String::new(),
            recent: Vec::new(),
            recalled: None,
            to_end: false,
            again: None,
            live: prefs.always_live,
            prefs,
            run: None,
            prepared: None,
            gave_up: false,
            leaving: Vec::new(),
            entries: Vec::new(),
            board: Board::default(),
            voice: Voice::default(),
            unsaid: Vec::new(),
            voice_for: None,
            hovered: None,
            focus_text: true,
            had_focus: false,
            lost_at: None,
            shown_at: Instant::now(),
            height: START_SIZE[1],
            placed: false,
            leave_focus: false,
            quitting: false,
        };
        if app.hidden {
            app.ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        if let Some(why) = app.shortcuts.problem.take() {
            let names = app.shortcuts.names().into_iter().flatten().collect::<Vec<_>>();
            let now = format!("{why}. For now FreeFlow uses {}.", names.join(" and "));
            app.entries.push(Entry::new(Kind::Note, now));
        }
        app.show_state();
        app.refresh();
        app
    }

    // ------------------------------------------------ background commands

    fn job(&self, args: &[String]) -> Result<Job, String> {
        let ctx = self.ctx.clone();
        Job::start(&self.python, args, move || ctx.request_repaint())
    }

    /// One at a time; false when it did not start.
    fn begin(&mut self, work: Work, args: &[String]) -> bool {
        if self.work.is_some() {
            return false;
        }
        match self.job(args) {
            Ok(job) => self.work = Some((work, job)),
            Err(why) => self.note = Some((false, why)),
        }
        self.work.is_some()
    }

    /// [`begin`](Self::begin) a command that reads `input`: a key is never in
    /// its arguments, which other programs can see.
    fn begin_with(&mut self, work: Work, args: &[String], input: &str) {
        if self.begin(work, args)
            && let Some((_, job)) = &mut self.work
        {
            job.send_all(input);
        }
    }

    fn cancel_sign_in(&mut self) {
        if let Some((Work::SignIn, job)) = &mut self.work {
            job.stop();
        }
        self.choosing.page = None;
    }

    /// Read the settings and look for the models. One that runs already would
    /// tell how it was before.
    fn refresh(&mut self) {
        if let Some((_, mut job)) = self.checking.take() {
            job.stop();
            self.leaving.push(job);
        }
        match self.job(&args(&["desktop", "info"])) {
            Ok(job) => self.checking = Some((String::new(), job)),
            Err(why) => self.note = Some((false, why)),
        }
    }

    fn poll_check(&mut self) {
        let Some((all, job)) = &mut self.checking else { return };
        let (lines, ended) = job.poll();
        for line in lines {
            if let Line::Out(t) = line {
                all.push_str(&t);
            }
        }
        let Some(ok) = ended else { return };
        let info = serde_json::from_str::<Info>(all).ok().filter(|_| ok);
        self.checking = None;
        let Some(info) = info else {
            self.note
                .get_or_insert_with(|| (false, "FreeFlow did not answer.".into()));
            return;
        };
        // Keep what the user is editing.
        if self.info.as_ref().is_none_or(|old| old.settings == self.draft) {
            self.draft = info.settings.clone();
            if self.panel != Panel::Settings {
                self.choosing = Choosing::of(&info);
            }
        }
        self.info = Some(info);
        self.gave_up = false;
        self.listen_soon();
    }

    /// Save what changed on the settings page.
    fn save(&mut self) {
        self.note = None;
        if self.draft_prefs != self.prefs {
            if let Err(why) = self.save_prefs(self.draft_prefs.clone()) {
                self.note = Some((false, why));
                return;
            }
            self.note = Some((true, "Saved.".into()));
        }
        self.unprepare(); // it runs with the old settings
        let Some(info) = &self.info else { return };
        let changes = self.draft.changes(&info.settings);
        if !changes.is_empty() {
            let mut all = args(&["desktop", "set"]);
            all.extend(changes);
            self.begin(Work::Save, &all);
        }
    }

    fn save_prefs(&mut self, new: Prefs) -> Result<(), String> {
        if (&new.open, &new.speak) != (&self.prefs.open, &self.prefs.speak) {
            self.shortcuts.set(&new)?;
            self.show_state();
        }
        if new.always_live != self.prefs.always_live {
            self.live = new.always_live;
        }
        if new.ask_first != self.prefs.ask_first {
            self.unprepare();
        }
        self.prefs = new;
        let saved = self.prefs.save(self.only.dir());
        saved.map_err(|why| format!("That was not saved: {why}"))
    }

    fn set_autostart(&mut self, on: bool) {
        match shell::set_autostart(on) {
            Ok(()) => self.autostart = on,
            Err(why) => self.note = Some((false, format!("That could not be changed: {why}"))),
        }
    }

    /// Say it, when the user wants to hear the model. The microphone must not
    /// hear it too, so it waits until that is off.
    fn speak(&mut self, text: String) {
        let Some(info) = &self.info else { return };
        if !info.settings.speak {
            return;
        }
        if self.listening.is_some() {
            self.unsaid.push(text);
        } else {
            let piper = info.piper_for(&info.settings);
            self.voice.say(&text, info.spoken(&info.settings), piper);
        }
    }

    fn hush(&mut self) {
        self.unsaid.clear();
        self.voice.stop();
    }

    fn voice_problem(&mut self, language: &str) -> Option<&'static str> {
        if self.voice_for.as_ref().is_none_or(|(l, _)| l != language) {
            self.voice_for = Some((language.to_string(), voice::problem(language)));
        }
        self.voice_for.as_ref().and_then(|(_, why)| *why)
    }

    fn listen(&mut self) {
        self.hush();
        let spare = self.spare_ear.take();
        let ear = spare.and_then(|mut job| (job.poll().1.is_none() && job.send("listen")).then_some(job));
        match ear.map_or_else(|| self.job(&args(&["desktop", "listen"])), Ok) {
            Ok(job) => self.ear = Some(job),
            Err(why) => return self.say_why(why),
        }
        self.listening = Some("Opening the microphone");
        self.levels.clear();
        self.heard.clear();
        self.typed = self.task.trim().to_string();
    }

    /// Have the next dictation ready. The microphone stays closed.
    fn listen_soon(&mut self) {
        let works = self.info.as_ref().is_some_and(|i| i.voice.is_empty());
        if works && self.ear.is_none() && self.spare_ear.is_none() {
            self.spare_ear = self.job(&args(&["desktop", "listen", "--wait"])).ok();
        }
    }

    /// An error that must stay on the screen, wherever the user clicked.
    fn say_why(&mut self, why: String) {
        self.entries.push(Entry::new(Kind::Error, why));
        self.panel = Panel::Activity;
        self.stay();
    }

    /// The speaker is done: write it down.
    fn stop_listening(&mut self) {
        if let Some(job) = &mut self.ear {
            job.stop_within(WRITE_MAX);
        }
    }

    fn poll_ear(&mut self) {
        let Some(job) = &mut self.ear else { return };
        let (lines, ended) = job.poll();
        let mut explained = false;
        for line in lines {
            let why = match line {
                Line::Out(t) => serde_json::from_str(&t).ok().and_then(|said| self.hear(&said)),
                Line::Err(t) => t.strip_prefix("error: ").map(String::from),
            };
            if let Some(why) = why {
                explained = true;
                self.say_why(why);
            }
        }
        if ended.is_none() || self.ear.is_none() {
            return;
        }
        // What was heard and never came as the whole task is not lost.
        let heard = std::mem::take(&mut self.heard);
        if self.run.as_ref().is_some_and(|r| r.more) {
            self.say_more(heard, false);
        } else if !heard.is_empty() {
            self.task = heard;
            self.to_end = true;
            if !explained {
                self.say_why("The dictation ended early. This is what was understood.".into());
            }
        }
        self.cancel_listening();
        self.listen_soon();
    }

    /// What the microphone's command says. The task starts on the words that
    /// are certain, and grows while the user goes on speaking. Returns why it
    /// failed.
    fn hear(&mut self, said: &Value) -> Option<String> {
        if let Some(level) = said["level"].as_f64() {
            self.levels.push(level as f32);
            let extra = self.levels.len().saturating_sub(KEEP_LEVELS);
            self.levels.drain(..extra);
        } else if let Some(words) = said["heard"].as_str() {
            self.heard = self.after_typed(words);
        } else if let Some(words) = said["go"].as_str() {
            self.proceed(words, true);
        } else if let Some(words) = said["text"].as_str() {
            self.proceed(words, false);
            self.heard.clear();
        } else if said["stop"] == true {
            self.stop();
        } else if said["state"] == "listening" {
            self.listening = Some("Listening");
        } else if said["state"] == "transcribing" {
            self.listening = Some("Writing down what you said");
            self.levels.clear();
        }
        said["error"].as_str().map(String::from)
    }

    fn after_typed(&self, words: &str) -> String {
        format!("{} {words}", self.typed).trim().to_string()
    }

    /// Act on the words so far.
    fn proceed(&mut self, words: &str, more: bool) {
        let text = self.after_typed(words);
        if self.run.as_ref().is_some_and(|r| r.more) {
            self.say_more(text, more);
        } else if self.able() {
            self.begin_task(&text, Some(more));
        } else {
            // It waits for a model.
            if !more {
                self.task = text;
                self.start_soon();
            }
        }
    }

    /// The running task as the user has said it by now.
    fn say_more(&mut self, text: String, more: bool) {
        let Some(run) = &mut self.run else { return };
        run.more = more;
        let at = run.task.as_ref().map_or_else(Instant::now, |(at, _)| *at);
        run.task = Some((at, json!({ "text": text, "more": more })));
        if let Some(entry) = self.entries.iter_mut().rfind(|e| e.kind == Kind::Task) {
            entry.text.clone_from(&text);
        }
        if let Some(last) = self.recent.last_mut() {
            *last = text;
        }
    }

    /// Forget what was said. Stopping the job closes the microphone.
    fn cancel_listening(&mut self) {
        if let Some(mut job) = self.ear.take() {
            job.stop();
            self.leaving.push(job);
        }
        self.listening = None;
        self.heard.clear();
        self.focus_text = true;
        for text in std::mem::take(&mut self.unsaid) {
            self.speak(text);
        }
    }

    fn download_voice(&mut self, model: &str) {
        self.note = None;
        if self.begin(Work::VoiceModel, &args(&["speech-model", "install", model])) {
            self.voice_progress = Some(0.0);
        }
    }

    /// Piper's voice for `language`, and Piper itself the first time.
    fn download_speaker(&mut self, language: &str) {
        self.note = None;
        if self.begin(Work::Speaker, &args(&["voice", "install", language])) {
            self.speaker_progress = Some(0.0);
        }
    }

    fn poll_work(&mut self) {
        let Some((work, job)) = &mut self.work else { return };
        let (lines, ended) = job.poll();
        let mut error = None;
        for line in lines {
            match (line, &mut *work) {
                (Line::Out(t), Work::VoiceModel | Work::Speaker) => {
                    if let Some(p) = t.strip_prefix("progress ") {
                        let shown = match work {
                            Work::Speaker => &mut self.speaker_progress,
                            _ => &mut self.voice_progress,
                        };
                        *shown = p.parse().ok();
                    } else if let Some(why) = t.strip_prefix("error ") {
                        error = Some(why.to_string());
                    }
                }
                (Line::Out(t), Work::Models | Work::Change | Work::AddService | Work::SignIn) => {
                    let said: Value = serde_json::from_str(&t).unwrap_or_default();
                    if let Some(why) = said["error"].as_str() {
                        error = Some(why.to_string());
                    }
                    if let Some(url) = said["url"].as_str() {
                        self.choosing.page = Some(url.to_string());
                    }
                    if let Some(name) = said["name"].as_str() {
                        self.choosing = Choosing {
                            service: Some(name.to_string()),
                            ..Choosing::default()
                        };
                    }
                    if let Ok(models) = serde_json::from_value::<Vec<String>>(said["models"].clone()) {
                        if matches!(work, Work::SignIn)
                            && let Some(first) = models.first()
                        {
                            self.draft.provider = format!("chatgpt:{first}");
                            self.note = Some((true, "Signed in. Save to use it.".into()));
                        }
                        self.choosing.models = Some(models);
                    }
                }
                (Line::Err(t), _) => {
                    if let Some(why) = t.strip_prefix("error: ") {
                        error = Some(why.to_string());
                    }
                }
                _ => {}
            }
        }
        if let Some(why) = error {
            self.note = Some((false, why));
        }
        let Some(ok) = ended else { return };
        match self.work.take().map(|(work, _)| work) {
            Some(Work::Save) if ok => {
                self.note = Some((true, "Saved.".into()));
                self.refresh();
            }
            Some(Work::SignIn) => {
                self.choosing.page = None;
                self.refresh();
            }
            Some(Work::Change | Work::AddService) if ok => self.refresh(),
            Some(Work::Speaker) => {
                self.speaker_progress = None;
                self.refresh();
            }
            Some(Work::VoiceModel) => {
                self.voice_progress = None;
                if ok && self.panel == Panel::Voice {
                    self.panel = Panel::Activity;
                }
                self.refresh();
            }
            _ => {}
        }
    }

    // --------------------------------------------------------------- tasks

    /// A task could run now.
    fn able(&self) -> bool {
        let info = self.info.as_ref();
        self.run.is_none() && info.is_some_and(|i| i.problem.is_empty() && !i.client.is_empty())
    }

    fn ready(&self) -> bool {
        self.able() && self.listening.is_none() && !self.task.trim().is_empty()
    }

    /// Have everything ready while the user writes or says the task.
    fn prepare(&mut self) {
        let coming = !self.task.trim().is_empty() || self.listening.is_some();
        let here = !self.hidden && matches!(self.panel, Panel::Activity);
        let wanted = coming && here && self.able();
        if let Some(p) = &mut self.prepared {
            let gone = p.job.poll().1.is_some();
            if wanted && !gone && p.live == self.live {
                return;
            }
            // Not again and again: start() tries once more, and shows why.
            self.gave_up = gone;
            self.unprepare();
        }
        if wanted && !self.gave_up {
            let _ = self.launch();
        }
    }

    fn launch(&mut self) -> Result<(), String> {
        let mut all = args(&["desktop", "run"]);
        if self.live {
            all.push("--live".into());
        }
        if self.prefs.ask_first {
            all.push("--ask".into());
        }
        // FreeFlow must not be in the pictures the model gets (Windows and
        // macOS can leave a window out of them).
        self.ctx.send_viewport_cmd(ViewportCommand::ContentProtected(true));
        let job = self.job(&all)?;
        let live = self.live;
        self.prepared = Some(Ready { job, live });
        Ok(())
    }

    fn unprepare(&mut self) {
        if let Some(mut p) = self.prepared.take() {
            p.job.stop();
            self.leaving.push(p.job);
            self.ctx.send_viewport_cmd(ViewportCommand::ContentProtected(false));
        }
    }

    /// The task goes to the client once the bar is out of its way.
    fn send_task(&mut self) {
        let Some(run) = &mut self.run else { return };
        let Some((at, task)) = &run.task else { return };
        match at.checked_duration_since(Instant::now()) {
            Some(left) => self.ctx.request_repaint_after(left),
            None => {
                run.job.send(&task.to_string());
                run.task = None;
            }
        }
    }

    /// The model may have been started since the last look: look again, then
    /// do the task.
    fn start_soon(&mut self) {
        self.want_start = true;
        if self.checking.is_none() {
            self.note = None;
            self.refresh();
        }
    }

    fn start_when_possible(&mut self) {
        if self.want_start && self.checking.is_none() {
            self.want_start = false;
            if self.ready() {
                self.begin_task(&self.task.clone(), None);
            }
        }
    }

    /// There is something to start.
    fn written(&self) -> bool {
        self.run.is_none() && self.listening.is_none() && !self.task.trim().is_empty()
    }

    /// Up and Down go through what was asked for before.
    fn recall(&mut self, back: bool) {
        self.recalled = older(self.recent.len(), self.recalled, back);
        self.task = self.recalled.map(|i| self.recent[i].clone()).unwrap_or_default();
        self.to_end = true;
    }

    /// Go on from the task that just ended.
    fn go_again(&mut self, again: Again) {
        let Some(last) = self.recent.last().cloned() else {
            return;
        };
        let live = match again {
            Again::DoIt => true,
            Again::Retry(live) => live,
            Again::Answer => {
                // The next task knows nothing of this one: the user adds to it.
                self.task = format!("{}. ", last.trim_end_matches(['.', ' ']));
                (self.to_end, self.focus_text, self.again) = (true, true, None);
                return;
            }
        };
        if !self.able() {
            self.refresh(); // the list says what is missing
            return;
        }
        // The switch stays where the user put it.
        let chosen = std::mem::replace(&mut self.live, live);
        self.begin_task(&last, None);
        self.live = chosen;
    }

    fn start(&mut self) {
        if self.listening.is_some() {
            // Allowed while the user speaks: on with the words so far.
            if self.able() && !self.heard.is_empty() {
                self.begin_task(&self.heard.clone(), Some(true));
            }
            return;
        }
        if self.ready() {
            self.begin_task(&self.task.clone(), None);
        } else if self.written() {
            self.start_soon();
        }
    }

    /// `more`: the user says the task, and this is what it is so far (true) or
    /// all of it (false).
    fn begin_task(&mut self, task: &str, more: Option<bool>) {
        self.panel = Panel::Activity;
        let task = task.split_whitespace().collect::<Vec<_>>().join(" ");
        self.entries.push(Entry::new(Kind::Task, &task));
        if self.recent.last() != Some(&task) {
            self.recent.push(task.clone());
        }
        (self.again, self.recalled, self.want_start) = (None, None, false);
        self.prepare();
        if self.prepared.is_none()
            && let Err(why) = self.launch()
        {
            self.entries.push(Entry::new(Kind::Error, why));
            return;
        }
        let Some(Ready { job, live }) = self.prepared.take() else {
            return;
        };
        let aside = if live && !cfg!(windows) {
            BAR_LEAVES
        } else {
            Duration::ZERO
        };
        // Elsewhere it would be in the pictures the model gets.
        self.board.reset(cfg!(windows));
        self.hush();
        let words = match more {
            Some(more) => json!({ "text": task, "more": more }),
            None => json!({ "text": task }),
        };
        self.run = Some(Run {
            job,
            task: Some((Instant::now() + aside, words)),
            more: more == Some(true),
            live,
            status: "Starting",
            since: Instant::now(),
            step: String::new(),
            explained: false,
            stopped: false,
            details: Vec::new(),
        });
        self.gave_up = false;
        self.task.clear();
        if live {
            self.step_aside();
        }
        self.show_state();
        self.ctx.request_repaint();
    }

    fn stop(&mut self) {
        self.hush();
        if let Some(run) = &mut self.run {
            run.job.stop();
            (run.status, run.since) = ("Stopping", Instant::now());
            run.more = false;
        }
        self.cancel_listening();
        self.show_state();
    }

    fn poll_run(&mut self) {
        let Some(run) = &mut self.run else { return };
        let (lines, ended) = run.job.poll();
        let before = run.status;
        let mut said = Vec::new();
        for line in &lines {
            match activity::read(line) {
                Heard::Draw(mark) => {
                    if matches!(mark.shape, Shape::Card { .. }) {
                        let text = overlay::plain(&mark.text);
                        said.push(text.clone());
                        self.entries.push(Entry::new(Kind::Said, text));
                    }
                    self.board.show(mark);
                }
                Heard::Entry(e) => {
                    if e.kind == Kind::Said {
                        said.push(e.text.clone());
                        if run.live {
                            self.board.caption(&e.text);
                        }
                    }
                    run.explained |= e.kind == Kind::Error;
                    if matches!(e.kind, Kind::Did | Kind::Would | Kind::Failed) {
                        run.step.clone_from(&e.text);
                    }
                    self.entries.push(e);
                }
                Heard::Detail(text) => {
                    run.details.push(text);
                    let extra = run.details.len().saturating_sub(KEEP_DETAILS);
                    run.details.drain(..extra);
                }
                Heard::Stopped => run.stopped = true,
                Heard::Status(s) if !run.job.stopping() => run.status = s,
                _ => {}
            }
        }
        let extra = self.entries.len().saturating_sub(KEEP_ENTRIES);
        self.entries.drain(..extra);
        if run.job.stopping() {
            said.clear();
        }
        for text in said {
            self.speak(text);
        }
        let Some(run) = &mut self.run else { return };
        let Some(ok) = ended else {
            if run.status != before {
                run.since = Instant::now();
                self.show_state();
            }
            return;
        };
        let (live, speaking) = (run.live, run.more);
        if !ok || run.stopped {
            self.unsaid.clear();
            self.voice.stop(); // Esc twice also means: be quiet
        }
        let stopped = run.stopped || run.job.stopping();
        if !ok && !stopped && !run.explained {
            let details = run.details.drain(..);
            self.entries.extend(details.map(|d| Entry::new(Kind::Note, d)));
        }
        let explained = run.explained;
        self.run = None;
        let end = match (stopped, ok, live) {
            (true, ..) => Some((Kind::Note, "Stopped.")),
            (_, true, true) => Some((Kind::Done, "Finished.")),
            (_, true, false) => Some((Kind::Done, "Preview finished. Nothing was clicked or typed.")),
            _ if explained => None, // the line above says why
            _ => Some((Kind::Error, "The task did not finish. The lines above say why.")),
        };
        let last = self.entries.iter().rfind(|e| matches!(e.kind, Kind::Said | Kind::Task));
        let asks = last.is_some_and(|e| e.kind == Kind::Said && e.text.trim_end().ends_with('?'));
        self.entries.extend(end.map(|(kind, text)| Entry::new(kind, text)));
        self.again = if stopped || !ok {
            Some(Again::Retry(live))
        } else if asks {
            Some(Again::Answer)
        } else {
            (!live).then_some(Again::DoIt)
        };
        self.board.finish();
        if speaking {
            self.cancel_listening(); // it failed, and the words went to it
        }
        self.ctx.send_viewport_cmd(ViewportCommand::ContentProtected(false));
        if live {
            self.come_back();
        } else if !self.hidden {
            self.stay();
        }
        self.focus_text = true; // the next task can be typed at once
        self.show_state();
    }

    /// The tray says what the bar says.
    fn show_state(&self) {
        if let Some(tray) = &self.tray {
            tray.set(self.run.as_ref().map(|run| run.status), &self.shortcuts.names());
        }
    }

    // -------------------------------------------------------------- window

    /// Out of the way of a live task. On Windows the bar stays as a status line
    /// that clicks pass through; elsewhere it goes away, because it would be in
    /// the pictures the model gets.
    fn step_aside(&mut self) {
        if cfg!(windows) {
            self.ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(true));
            self.leave_focus = true;
        } else {
            self.hide();
        }
        self.ctx.request_repaint();
    }

    /// The live task ended. The keyboard stays with the app the user is in.
    fn come_back(&mut self) {
        self.leave_focus = false;
        self.ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(false));
        self.appear();
    }

    /// Not away before the user has been in it again.
    fn stay(&mut self) {
        (self.had_focus, self.lost_at, self.shown_at) = (false, None, Instant::now());
    }

    fn appear(&mut self) {
        self.hidden = false;
        self.stay();
        self.ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        self.ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
    }

    fn show(&mut self) {
        self.appear();
        self.focus_text = true;
        self.ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    /// The user wants the bar gone, and with it the open microphone.
    fn put_away(&mut self) {
        (self.want_listen, self.want_start) = (false, false);
        if self.listening.is_some() {
            self.stop();
        }
        self.hide();
    }

    /// To the tray, or to the taskbar where there is no tray.
    fn hide(&mut self) {
        (self.had_focus, self.lost_at) = (false, None);
        if self.tray.is_some() {
            self.hidden = true;
            self.ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        } else {
            self.ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
    }

    fn quit(&mut self) {
        self.quitting = true;
        self.ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    fn focused(&self) -> bool {
        self.ctx.input(|i| i.viewport().focused == Some(true))
    }

    /// The user is in the bar, or was until the shortcut was pressed.
    fn in_front(&self) -> bool {
        !self.hidden && (self.focused() || self.lost_at.is_some_and(|t| t.elapsed() < SETTLE))
    }

    fn handle_requests(&mut self) {
        while let Ok(request) = self.requests.try_recv() {
            let live = self.run.as_ref().is_some_and(|r| r.live);
            if request != Request::Show {
                self.hush();
            }
            match request {
                // A shortcut also stops a live task: the bar takes no clicks then.
                Request::Toggle | Request::Speak if live => self.stop(),
                Request::Show if live => {}
                Request::Stop => self.stop(),
                Request::Show => {
                    self.show();
                    self.refresh(); // the model server may have been started since
                }
                Request::Toggle if self.in_front() => self.put_away(),
                Request::Toggle => {
                    self.show();
                    self.refresh();
                }
                Request::Speak if self.listening.is_some() => self.stop_listening(),
                Request::Speak if self.run.is_some() => self.show(),
                Request::Speak => {
                    self.show();
                    self.want_listen = true;
                    if self.checking.is_none() {
                        self.refresh();
                    }
                }
                Request::Quit => self.quit(),
            }
        }
        if self.ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.tray.is_some() {
            self.ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.put_away();
        }
    }

    fn listen_when_possible(&mut self) {
        if !self.want_listen {
            return;
        }
        let Some(info) = &self.info else {
            self.want_listen = self.checking.is_some();
            return;
        };
        self.want_listen = false;
        if info.voice.is_empty() {
            self.panel = Panel::Activity;
            self.listen();
        } else {
            self.panel = Panel::Voice;
        }
    }

    /// Like any launcher: a click elsewhere puts the idle bar away. What was
    /// typed stays.
    fn hide_when_left(&mut self) {
        if self.hidden {
            return;
        }
        if self.shown_at.elapsed() < SETTLE {
            return self.ctx.request_repaint_after(SETTLE);
        }
        if self.focused() {
            if !self.had_focus {
                self.voice_for = None; // a voice may have been added since
            }
            (self.had_focus, self.lost_at) = (true, None);
            return;
        }
        if std::mem::take(&mut self.had_focus) {
            self.lost_at = Some(Instant::now());
        }
        let waits = self.want_listen || self.want_start || self.listening.is_some();
        let busy = waits || self.run.is_some() || self.work.is_some() || self.panel != Panel::Activity;
        match self.lost_at {
            Some(t) if t.elapsed() < SETTLE => self.ctx.request_repaint_after(SETTLE),
            Some(_) if !busy => self.hide(),
            _ => {}
        }
    }

    /// In the upper middle of the main screen, once; then wherever it is moved.
    fn place(&mut self) {
        if self.placed {
            return;
        }
        if let Some(m) = self.ctx.input(|i| i.viewport().monitor_size) {
            self.placed = true;
            let at = Pos2::new((m.x - WIDTH) / 2.0, m.y * 0.16);
            self.ctx.send_viewport_cmd(ViewportCommand::OuterPosition(at.round()));
        }
    }

    /// The window is exactly as tall as what it shows.
    fn fit(&mut self, height: f32) {
        let height = height.ceil();
        if (height - self.height).abs() >= 1.0 {
            self.height = height;
            self.ctx
                .send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(WIDTH, height)));
        }
    }
}

/// Windows: the app behind gets the keyboard back, and the bar stays visible.
#[cfg(windows)]
fn give_focus_away() {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNA, ShowWindow};
    // SAFETY: plain calls on this thread's own window.
    unsafe {
        let window = GetActiveWindow();
        if !window.is_invalid() {
            // Hiding activates the next window; SW_SHOWNA leaves it active.
            let _ = ShowWindow(window, SW_HIDE);
            let _ = ShowWindow(window, SW_SHOWNA);
        }
    }
}

#[cfg(not(windows))]
fn give_focus_away() {}

impl eframe::App for FreeFlow {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.place();
        self.handle_requests();
        self.poll_check();
        self.poll_work();
        self.poll_ear();
        self.poll_run();
        self.listen_when_possible();
        self.start_when_possible();
        if std::mem::take(&mut self.leave_focus) {
            give_focus_away();
        }
        if self.run.as_ref().is_some_and(|r| r.live) {
            theme::show_layered();
        }
        self.prepare();
        self.send_task();
        self.leaving.retain_mut(|job| job.poll().1.is_none());
        self.hide_when_left();
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let height = self.draw(ui);
        self.fit(height);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4] // the corners are round (not used on Windows)
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.voice.finish();
        if let Some(run) = &mut self.run {
            run.job.finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn up_and_down_go_through_the_earlier_tasks() {
        assert_eq!(older(0, None, true), None);
        assert_eq!(older(2, None, true), Some(1));
        assert_eq!(older(2, Some(1), true), Some(0));
        assert_eq!(older(2, Some(0), true), Some(0));
        assert_eq!(older(2, Some(0), false), Some(1));
        assert_eq!(older(2, Some(1), false), None, "back to an empty line");
    }
}
