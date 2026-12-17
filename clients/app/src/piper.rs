//! Reads text aloud with Piper, a program that runs on this computer.
//! `freeflow voice install` puts it and its voices in one folder.
//!
//! The program stays open, so the voice is loaded once: it takes one line of
//! JSON for each sentence and answers with the name of a sound file. The next
//! sentences are made while the first one plays.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

pub enum Step {
    Say {
        text: String,
        language: String,
        folder: PathBuf,
    },
    Stop,
    /// The app closes: leave no sound file, and tell when that is done.
    Quit(Sender<()>),
    /// From program number `.0`: the sound file of its next sentence, or None
    /// when it ended.
    Made(u64, Option<String>),
}

/// The sounds wait in this folder, inside Piper's own, until they are played.
const SOUNDS: &str = "said";

/// What one sentence needs: its words are kept in case Piper cannot say them.
struct Sentence {
    text: String,
    language: String,
}

struct Program {
    child: Child,
    number: u64,
    language: String,
    folder: PathBuf,
    /// What it was asked for, in order. None: nobody wants to hear it now.
    asked: VecDeque<Option<Sentence>>,
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Program {
    fn start(folder: &Path, language: &str, number: u64, news: &Sender<Step>) -> Option<Program> {
        // What an app that was killed has left.
        let _ = std::fs::remove_dir_all(folder.join(SOUNDS));
        std::fs::create_dir_all(folder.join(SOUNDS)).ok()?;
        let name = if cfg!(windows) { "piper.exe" } else { "piper" };
        let mut command = Command::new(folder.join("piper").join(name));
        // Short paths from its own folder: it cannot open every name a home
        // folder may have.
        command.current_dir(folder).args([
            "--model",
            &format!("{language}.onnx"),
            "--config",
            &format!("{language}.json"),
            "--espeak_data",
            "piper/espeak-ng-data",
            "--output_dir",
            SOUNDS,
            "--json-input",
            "--quiet",
        ]);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().ok()?;
        let lines = BufReader::new(child.stdout.take()?);
        let news = news.clone();
        std::thread::spawn(move || {
            for line in lines.split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line);
                // Its folder may not be readable here, the name of the file is.
                if let Some(name) = line.trim().rsplit(['/', '\\']).next().filter(|n| !n.is_empty())
                    && news.send(Step::Made(number, Some(name.to_string()))).is_err()
                {
                    return;
                }
            }
            let _ = news.send(Step::Made(number, None));
        });
        Some(Program {
            child,
            number,
            language: language.to_string(),
            folder: folder.to_path_buf(),
            asked: VecDeque::new(),
        })
    }

    fn ask(&mut self, sentence: Sentence) -> Result<(), Sentence> {
        let line = serde_json::json!({ "text": sentence.text });
        let sent = self
            .child
            .stdin
            .as_mut()
            .map(|s| writeln!(s, "{line}").and_then(|()| s.flush()));
        if !matches!(sent, Some(Ok(()))) {
            return Err(sentence);
        }
        self.asked.push_back(Some(sentence));
        Ok(())
    }
}

/// `news` also sends to `steps`. What Piper cannot say goes to `otherwise`.
pub fn speak(steps: &Receiver<Step>, news: &Sender<Step>, otherwise: impl Fn(String, String)) {
    let other = |s: Sentence| otherwise(s.text, s.language);
    let mut program: Option<Program> = None;
    let mut started = 0;
    let mut ready: VecDeque<(PathBuf, Sentence)> = VecDeque::new();
    let mut now: Option<Playing> = None;
    loop {
        let step = if now.is_some() {
            steps.recv_timeout(Duration::from_millis(30))
        } else {
            steps.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match step {
            Ok(Step::Say { text, language, folder }) => {
                if program
                    .as_ref()
                    .is_none_or(|p| p.language != language || p.folder != folder)
                {
                    // Another voice: the old one need not finish.
                    drop(program.take());
                    forget(&mut ready);
                    started += 1;
                    program = Program::start(&folder, &language, started, news);
                }
                for text in pieces(&text) {
                    let language = language.clone();
                    let sentence = Sentence { text, language };
                    let failed = match &mut program {
                        Some(p) => p.ask(sentence).err(),
                        None => Some(sentence),
                    };
                    if let Some(s) = failed {
                        other(s);
                    }
                }
            }
            Ok(Step::Stop) => {
                now = None;
                forget(&mut ready);
                for s in program.iter_mut().flat_map(|p| &mut p.asked) {
                    *s = None;
                }
            }
            Ok(Step::Quit(done)) => {
                drop(now.take());
                forget(&mut ready);
                if let Some(folder) = program.as_ref().map(|p| p.folder.join(SOUNDS)) {
                    drop(program.take());
                    let _ = std::fs::remove_dir_all(folder);
                }
                let _ = done.send(());
                return;
            }
            Ok(Step::Made(number, made)) => {
                let Some(p) = program.as_mut().filter(|p| p.number == number) else {
                    continue;
                };
                match made {
                    Some(name) => {
                        let file = p.folder.join(SOUNDS).join(name);
                        match p.asked.pop_front().flatten() {
                            Some(sentence) => ready.push_back((file, sentence)),
                            None => drop(std::fs::remove_file(file)),
                        }
                    }
                    None => {
                        let left = std::mem::take(&mut p.asked);
                        program = None; // started again for the next words
                        left.into_iter().flatten().for_each(&other);
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if now.as_mut().is_some_and(Playing::ended) {
            now = None;
        }
        while now.is_none()
            && let Some((file, sentence)) = ready.pop_front()
        {
            now = Playing::start(file);
            if now.is_none() {
                other(sentence);
            }
        }
    }
}

fn forget(ready: &mut VecDeque<(PathBuf, Sentence)>) {
    for (file, _) in ready.drain(..) {
        let _ = std::fs::remove_file(file);
    }
}

/// Sentence by sentence, so the first one is heard while the others are made.
/// A very short one stays with the next: "e.g. this" is no sentence.
fn pieces(text: &str) -> Vec<String> {
    const SHORT: usize = 20;
    let mut all = vec![String::new()];
    let mut letters = text.chars().peekable();
    while let Some(c) = letters.next() {
        let last = all.last_mut().expect("never empty");
        last.push(c);
        let ends = match c {
            '.' | '!' | '?' | '…' => letters.peek().is_some_and(|n| n.is_whitespace()),
            '。' | '！' | '？' => true,
            _ => false,
        };
        if ends && last.chars().count() >= SHORT {
            all.push(String::new());
        }
    }
    let all = all.into_iter().map(|p| p.trim().to_string());
    all.filter(|p| !p.is_empty()).collect()
}

/// A sound file that is heard until it ends or this is dropped.
#[cfg(windows)]
struct Playing {
    /// Windows reads from here while it plays.
    _sound: Vec<u8>,
    until: std::time::Instant,
}

#[cfg(windows)]
impl Playing {
    fn start(file: PathBuf) -> Option<Playing> {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
        use windows::core::PCWSTR;

        let sound = std::fs::read(&file);
        let _ = std::fs::remove_file(file);
        let sound = sound.ok()?;
        let length = length(&sound)?;
        // SAFETY: with SND_MEMORY the pointer is to a whole WAV file in memory
        // (its header was read above); it lives until drop() has stopped it.
        let begun = unsafe {
            PlaySoundW(
                PCWSTR(sound.as_ptr().cast()),
                None,
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            )
        };
        let until = std::time::Instant::now() + length;
        begun.as_bool().then_some(Playing { _sound: sound, until })
    }

    fn ended(&mut self) -> bool {
        std::time::Instant::now() >= self.until
    }
}

#[cfg(windows)]
impl Drop for Playing {
    fn drop(&mut self) {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_FLAGS};
        // SAFETY: no sound: it ends the one that plays, and nothing is read.
        let _ = unsafe { PlaySoundW(windows::core::PCWSTR::null(), None, SND_FLAGS(0)) };
    }
}

/// How long a WAV file of Piper's plays: a header of 44 bytes, then the sound.
#[cfg(any(windows, test))]
fn length(wav: &[u8]) -> Option<Duration> {
    let (header, sound) = wav.split_at_checked(44)?;
    if !header.starts_with(b"RIFF") || &header[8..12] != b"WAVE" {
        return None;
    }
    let a_second = u32::from_le_bytes(header[28..32].try_into().ok()?);
    (a_second > 0).then(|| Duration::from_secs_f64(sound.len() as f64 / f64::from(a_second)))
}

#[cfg(not(windows))]
struct Playing {
    child: Child,
    file: PathBuf,
}

#[cfg(not(windows))]
impl Playing {
    fn start(file: PathBuf) -> Option<Playing> {
        // PipeWire, PulseAudio, ALSA: a desktop has at least one of them.
        for player in ["pw-play", "paplay", "aplay"] {
            let mut command = Command::new(player);
            command.arg(&file).stdin(Stdio::null());
            if let Ok(child) = command.stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                return Some(Playing { child, file });
            }
        }
        let _ = std::fs::remove_file(file);
        None
    }

    fn ended(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

#[cfg(not(windows))]
impl Drop for Playing {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.file);
    }
}

/// `speak` on a thread of its own.
pub fn start(otherwise: impl Fn(String, String) + Send + 'static) -> Sender<Step> {
    let (tx, rx) = channel();
    let news = tx.clone();
    std::thread::spawn(move || speak(&rx, &news, otherwise));
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_speaks_sentence_by_sentence() {
        assert_eq!(
            pieces("Ok. Vou abrir o bloco de notas. Depois escrevo 3.5 linhas!"),
            ["Ok. Vou abrir o bloco de notas.", "Depois escrevo 3.5 linhas!"]
        );
        assert_eq!(pieces(" "), [""; 0]);
    }

    #[test]
    fn a_sound_is_as_long_as_its_bytes_say() {
        let mut wav = vec![0; 44 + 44_100];
        wav[..4].copy_from_slice(b"RIFF");
        wav[8..12].copy_from_slice(b"WAVE");
        wav[28..32].copy_from_slice(&44_100u32.to_le_bytes());
        assert_eq!(length(&wav), Some(Duration::from_secs(1)));
        assert_eq!(length(&wav[..20]), None);
        assert_eq!(length(&[0; 60]), None);
    }

    #[test]
    fn without_the_program_the_other_voice_says_it() {
        let (tx, rx) = channel();
        let (said, heard) = channel();
        let folder = std::env::temp_dir().join(format!("freeflow-no-piper-{}", std::process::id()));
        let news = tx.clone();
        let (text, language) = ("Olá.".to_string(), "pt-BR".to_string());
        tx.send(Step::Say {
            text,
            language,
            folder: folder.clone(),
        })
        .unwrap();
        std::thread::spawn(move || speak(&rx, &news, move |text, _| drop(said.send(text))));
        assert_eq!(heard.recv_timeout(Duration::from_secs(10)).unwrap(), "Olá.");
        let _ = std::fs::remove_dir_all(folder);
    }

    /// Makes sounds and plays none.
    #[test]
    #[ignore = "needs a Piper voice: FREEFLOW_PIPER names its folder, with it-IT in it"]
    fn the_real_program_makes_a_sound_for_each_sentence() {
        let folder = PathBuf::from(std::env::var_os("FREEFLOW_PIPER").unwrap());
        let (tx, rx) = channel();
        let mut program = Program::start(&folder, "it-IT", 1, &tx).unwrap();
        for text in ["Perché no? È così.", "Apro il blocco note."] {
            let language = "it-IT".to_string();
            assert!(
                program
                    .ask(Sentence {
                        text: text.into(),
                        language
                    })
                    .is_ok()
            );
        }
        for _ in 0..2 {
            let Step::Made(1, Some(name)) = rx.recv_timeout(Duration::from_secs(20)).unwrap() else {
                panic!("it ended")
            };
            let sound = std::fs::read(folder.join(SOUNDS).join(name)).unwrap();
            let length = length(&sound).unwrap();
            println!("{length:?}");
            assert!(length > Duration::from_millis(500));
        }
        drop(program);
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(Step::Made(1, None))
        ));
    }
}
