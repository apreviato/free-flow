//! The Python side: where it is, and one command of it at a time.
//!
//! The app knows nothing about models. It runs `freeflow desktop ...` (see
//! src/freeflow/desktop.py) with no console window and reads its lines.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// What `freeflow desktop info` prints.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Info {
    pub version: String,
    pub config: String,
    pub settings: Settings,
    /// The model a task would use now; empty when there is none.
    pub selected: String,
    /// Why a task cannot run, in words; empty when it can.
    pub problem: String,
    pub models: Vec<Model>,
    /// Cloud services, and the ones the user added.
    pub services: Vec<Service>,
    /// Services that are easy to add.
    pub presets: Vec<Preset>,
    /// The user's ChatGPT sign-in.
    pub chatgpt: Option<Account>,
    /// Nothing leaves this computer.
    pub private: bool,
    /// The native client; empty when it is missing.
    pub client: String,
    /// Why the microphone cannot be used; empty when it can.
    pub voice: String,
    /// What the model's words can be read aloud in.
    pub languages: Vec<Language>,
    /// The one used when the user chose none.
    pub speaks: String,
    /// The folder of Piper's voices; empty where Piper does not run.
    pub piper: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Language {
    /// Such as `pt-BR`.
    pub code: String,
    pub name: String,
    /// A sentence to try a voice with.
    pub sample: String,
    /// Its Piper voice: `ready`, `missing` or empty when there is none.
    pub piper: String,
}

impl Info {
    /// The language `settings` has the model speak.
    pub fn spoken<'a>(&'a self, settings: &'a Settings) -> &'a str {
        if settings.speak_language.is_empty() {
            &self.speaks
        } else {
            &settings.speak_language
        }
    }

    /// Where Piper's voice for the language is, when `settings` ask for it and
    /// it is here.
    pub fn piper_for(&self, settings: &Settings) -> Option<PathBuf> {
        let language = self.language(self.spoken(settings))?;
        let here = settings.speak_voice == "piper" && language.piper == "ready";
        here.then(|| PathBuf::from(&self.piper))
    }

    pub fn language(&self, code: &str) -> Option<&Language> {
        self.languages.iter().find(|l| l.code == code)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub provider: String,
    pub local_only: bool,
    pub max_edge: u32,
    pub coordinate_space: String,
    pub max_turns: u32,
    pub max_seconds: f64,
    pub stt: String,
    pub stt_language: String,
    pub speak: bool,
    pub speak_language: String,
    /// `piper` or `system`.
    pub speak_voice: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Model {
    pub spec: String,
    pub server: String,
    pub loaded: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Service {
    pub name: String,
    pub label: String,
    /// The user added it: it has an address and an API of its own.
    pub custom: bool,
    pub base_url: String,
    pub api: String,
    /// Where its key comes from; empty when there is none.
    pub key: String,
    /// It runs on this computer.
    pub local: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Preset {
    pub name: String,
    pub label: String,
    pub base_url: String,
    pub api: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Account {
    pub email: String,
}

impl Settings {
    /// `key=value` for each setting that differs from `old`.
    pub fn changes(&self, old: &Settings) -> Vec<String> {
        let all = |s: &Settings| {
            [
                format!("provider={}", s.provider.trim()),
                format!("local_only={}", s.local_only),
                format!("max_edge={}", s.max_edge),
                format!("coordinate_space={}", s.coordinate_space),
                format!("max_turns={}", s.max_turns),
                format!("max_seconds={}", s.max_seconds.round()),
                format!("stt={}", s.stt.trim()),
                format!("stt_language={}", s.stt_language.trim()),
                format!("speak={}", s.speak),
                format!("speak_language={}", s.speak_language),
                format!("speak_voice={}", s.speak_voice),
            ]
        };
        let new = all(self).into_iter();
        new.zip(all(old)).filter(|(n, o)| n != o).map(|(n, _)| n).collect()
    }
}

/// The Python that has FreeFlow, for the app at `exe`: next to it (a venv:
/// `.venv/bin`, `.venv\Scripts`), or in the Windows installer's `brain` folder
/// beside `bin`.
pub fn python_for(exe: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "python.exe" } else { "python3" };
    let here = exe.parent()?;
    let mut places = vec![here.join(name)];
    if let Some(root) = here.parent() {
        places.push(root.join("brain").join("python").join(name));
    }
    places.into_iter().find(|p| p.is_file())
}

/// `FREEFLOW_PYTHON` wins: the AppImage sets it.
pub fn python() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("FREEFLOW_PYTHON") {
        return Ok(p.into());
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| python_for(&e))
        .ok_or_else(|| {
            "FreeFlow's Python was not found next to this app. Run the installer again, or set FREEFLOW_PYTHON".into()
        })
}

/// `freeflow <args>`, isolated as the installers' own launchers run it.
fn command(python: &Path, args: &[String]) -> Command {
    let mut cmd = Command::new(python);
    cmd.args(["-I", "-B", "-X", "utf8", "-m", "freeflow.cli"]).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[derive(Debug, PartialEq)]
pub enum Line {
    Out(String),
    Err(String),
}

/// A running command. Closing its standard input is how FreeFlow stops: the
/// client lets go of every key first, so it is killed only when it does not
/// end in time.
pub struct Job {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Line>,
    /// When the stop was asked for, and how long it may take.
    stopping: Option<Instant>,
    patience: Duration,
}

const STOP_WAIT: Duration = Duration::from_secs(15);

impl Job {
    /// Run `freeflow <args>`; `wake` is called for every line and at the end.
    pub fn start(python: &Path, args: &[String], wake: impl Fn() + Send + Clone + 'static) -> Result<Job, String> {
        Job::spawn(command(python, args), wake)
    }

    fn spawn(mut cmd: Command, wake: impl Fn() + Send + Clone + 'static) -> Result<Job, String> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", cmd.get_program().to_string_lossy()))?;
        let (tx, lines) = channel();
        if let Some(out) = child.stdout.take() {
            read_lines(out, Line::Out, tx.clone(), wake.clone());
        }
        if let Some(err) = child.stderr.take() {
            read_lines(err, Line::Err, tx, wake);
        }
        let stdin = child.stdin.take();
        Ok(Job {
            child,
            stdin,
            lines,
            stopping: None,
            patience: STOP_WAIT,
        })
    }

    /// Write one line to its standard input; false when it is gone.
    pub fn send(&mut self, line: &str) -> bool {
        let input = self.stdin.as_mut();
        input.is_some_and(|i| writeln!(i, "{line}").and_then(|()| i.flush()).is_ok())
    }

    /// The same, and nothing more comes after it.
    pub fn send_all(&mut self, text: &str) {
        self.send(text);
        drop(self.stdin.take());
    }

    pub fn stop(&mut self) {
        drop(self.stdin.take());
        self.stopping.get_or_insert_with(Instant::now);
    }

    /// `stop`, when the end takes longer than that of most commands.
    pub fn stop_within(&mut self, patience: Duration) {
        self.patience = patience;
        self.stop();
    }

    pub fn stopping(&self) -> bool {
        self.stopping.is_some()
    }

    /// The lines since the last call, and whether it succeeded once it ended.
    pub fn poll(&mut self) -> (Vec<Line>, Option<bool>) {
        let ended = match self.child.try_wait() {
            Ok(Some(status)) => Some(status.success()),
            Ok(None) => None,
            Err(_) => Some(false),
        };
        if ended.is_none() && self.stopping.is_some_and(|t| t.elapsed() > self.patience) {
            let _ = self.child.kill();
        }
        let mut lines: Vec<Line> = self.lines.try_iter().collect();
        if ended.is_some() {
            // The process is gone: wait briefly for what its pipes still hold.
            while let Ok(line) = self.lines.recv_timeout(Duration::from_millis(200)) {
                lines.push(line);
            }
        }
        (lines, ended)
    }

    /// Stop and wait for the end: the app is closing.
    pub fn finish(&mut self) {
        self.stop();
        while matches!(self.child.try_wait(), Ok(None)) {
            if self.stopping.is_some_and(|t| t.elapsed() > STOP_WAIT) {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn read_lines(
    from: impl Read + Send + 'static,
    kind: fn(String) -> Line,
    tx: Sender<Line>,
    wake: impl Fn() + Send + 'static,
) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(from);
        let mut raw = Vec::new();
        while matches!(reader.read_until(b'\n', &mut raw), Ok(n) if n > 0) {
            let text = String::from_utf8_lossy(&raw).trim_end().to_string();
            raw.clear();
            if !text.is_empty() && tx.send(kind(text)).is_err() {
                return;
            }
            wake();
        }
        drop(tx);
        // The process ends just after its pipes close.
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(100));
            wake();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changed_settings_are_saved() {
        let old = Settings {
            provider: "local".into(),
            max_edge: 1280,
            max_seconds: 300.0,
            ..Settings::default()
        };
        let mut new = old.clone();
        assert!(new.changes(&old).is_empty());
        new.provider = " ollama:qwen3-vl:8b ".into();
        new.local_only = true;
        assert_eq!(new.changes(&old), ["provider=ollama:qwen3-vl:8b", "local_only=true"]);
    }

    #[test]
    fn python_is_found_in_a_venv_and_in_the_installer_layout() {
        let name = if cfg!(windows) { "python.exe" } else { "python3" };
        let root = std::env::temp_dir().join(format!("freeflow-app-{}", std::process::id()));
        let (venv, bin, brain) = (root.join("venv"), root.join("pf/bin"), root.join("pf/brain/python"));
        for dir in [&venv, &bin, &brain] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(venv.join(name), "").unwrap();
        std::fs::write(brain.join(name), "").unwrap();
        assert_eq!(python_for(&venv.join("freeflow-app")), Some(venv.join(name)));
        let installed = root.join("pf").join("brain").join("python").join(name);
        assert_eq!(python_for(&bin.join("freeflow-app")), Some(installed));
        assert_eq!(python_for(&root.join("freeflow-app")), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stopping_closes_standard_input_and_keeps_the_last_lines() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo started; cat >/dev/null; echo let go; exit 3"]);
        let mut job = Job::spawn(cmd, || ()).unwrap();
        job.stop();
        let (mut lines, start) = (Vec::new(), Instant::now());
        loop {
            let (more, ended) = job.poll();
            lines.extend(more);
            if let Some(ok) = ended {
                assert!(!ok);
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(lines, [Line::Out("started".into()), Line::Out("let go".into())]);
    }
}
