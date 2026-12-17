//! Reads the model's words aloud, with Piper or with the voices the system
//! has. Either way nothing leaves this computer.

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};

use crate::piper::{self, Step};

#[cfg(not(windows))]
use programs as system;
#[cfg(windows)]
use sapi as system;

enum Order {
    Say { text: String, language: String },
    Stop,
}

/// Says one text after the other, on a thread of its own.
#[derive(Default)]
pub struct Voice {
    orders: Option<Sender<Order>>,
    piper: Option<Sender<Step>>,
    last: String,
}

impl Voice {
    /// `language` is written `pt-BR`; `piper` is the folder with Piper's voice
    /// for it, or None for the system's voice. The same words twice in a row
    /// (`say`, then `done`) are said once.
    pub fn say(&mut self, text: &str, language: &str, piper: Option<PathBuf>) {
        let text = sentences(text);
        if text.is_empty() || text == self.last {
            return;
        }
        self.last.clone_from(&text);
        let orders = self.orders.get_or_insert_with(|| {
            let (tx, rx) = channel();
            std::thread::spawn(move || system::speak(&rx));
            tx
        });
        let language = language.to_string();
        let Some(folder) = piper else {
            let _ = orders.send(Order::Say { text, language });
            return;
        };
        let system = orders.clone();
        let piper = self.piper.get_or_insert_with(|| {
            piper::start(move |text, language| {
                let _ = system.send(Order::Say { text, language });
            })
        });
        let _ = piper.send(Step::Say { text, language, folder });
    }

    /// The app closes.
    pub fn finish(&mut self) {
        self.stop();
        if let Some(piper) = self.piper.take() {
            let (done, gone) = channel();
            let _ = piper.send(Step::Quit(done));
            let _ = gone.recv_timeout(std::time::Duration::from_secs(2));
        }
    }

    /// Be quiet now, and forget what was still to say.
    pub fn stop(&mut self) {
        self.last.clear();
        if let Some(piper) = &self.piper {
            let _ = piper.send(Step::Stop);
        }
        if let Some(orders) = &self.orders {
            let _ = orders.send(Order::Stop);
        }
    }
}

/// Why `language` does not sound right with the system's voices; None when it
/// does.
pub fn problem(language: &str) -> Option<&'static str> {
    system::problem(language)
}

/// Where the user adds a voice, when the system has a page for that.
pub fn add_voices() {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer.exe")
        .arg("ms-settings:speech")
        .spawn();
}

/// A list or a heading is read with a pause after each line.
fn sentences(text: &str) -> String {
    let mut all = String::new();
    for line in text.lines() {
        let line = line.trim_start_matches(['•', ' ']).trim_end();
        if line.is_empty() {
            continue;
        }
        if !all.is_empty() {
            all.push_str(if all.ends_with(['.', '!', '?', ':', ',', ';', '。']) {
                " "
            } else {
                ". "
            });
        }
        all.push_str(line);
    }
    all
}

/// `pt-BR` -> `pt`.
fn base(language: &str) -> &str {
    language.split('-').next().unwrap_or_default()
}

#[cfg(windows)]
mod sapi {
    use std::sync::mpsc::Receiver;

    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::Globalization::LCIDToLocaleName;
    use windows::Win32::Media::Speech::{
        ISpObjectToken, ISpVoice, SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK, SpObjectToken, SpVoice,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
    };
    use windows::core::{HSTRING, PCWSTR, PWSTR, Result, w};

    use super::{Order, base};

    /// The newer voices first: they sound better and cover more languages.
    const PLACES: [&str; 2] = [
        r"SOFTWARE\Microsoft\Speech_OneCore\Voices\Tokens",
        r"SOFTWARE\Microsoft\Speech\Voices\Tokens",
    ];

    pub fn speak(orders: &Receiver<Order>) {
        // SAFETY: nothing else has started COM on this thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut voice = None;
        for order in orders {
            // Headphones that were pulled out, a voice that was removed: the
            // next try is with a new voice object. Without any voice or sound
            // the words are still on the screen.
            if obey(&mut voice, &order).is_err() {
                voice = None;
                let _ = obey(&mut voice, &order);
            }
        }
    }

    /// `voice` comes with the language it was set to.
    fn obey(voice: &mut Option<(ISpVoice, String)>, order: &Order) -> Result<()> {
        // SAFETY: COM is started on this thread, every object stays on it, and
        // each string lives until its call returns.
        unsafe {
            let (voice, now) = match voice {
                Some(v) => v,
                None => voice.insert((CoCreateInstance(&SpVoice, None, CLSCTX_ALL)?, String::new())),
            };
            match order {
                Order::Stop => voice.Speak(PCWSTR::null(), (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32, None)?,
                Order::Say { text, language } => {
                    if language != now {
                        choose(voice, language)?;
                        now.clone_from(language);
                    }
                    let flags = (SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32;
                    voice.Speak(&HSTRING::from(text), flags, None)?;
                }
            }
        }
        Ok(())
    }

    /// # Safety
    /// COM is started on this thread.
    unsafe fn choose(voice: &ISpVoice, language: &str) -> Result<()> {
        // SAFETY: the caller's promise.
        unsafe {
            match find(language).and_then(|id| token(&id).ok()) {
                Some(token) => voice.SetVoice(&token),
                None => voice.SetVoice(None), // the user's default one
            }
        }
    }

    /// # Safety
    /// COM is started on this thread.
    unsafe fn token(id: &str) -> Result<ISpObjectToken> {
        // SAFETY: the caller's promise; the string outlives the call.
        unsafe {
            let token: ISpObjectToken = CoCreateInstance(&SpObjectToken, None, CLSCTX_ALL)?;
            token.SetId(None, &HSTRING::from(id), false)?;
            Ok(token)
        }
    }

    pub fn problem(language: &str) -> Option<&'static str> {
        match find(language) {
            Some(_) => None,
            None => Some("Windows has no voice for this language yet, so another one would read it."),
        }
    }

    /// The voice for `language`: from that country when there is one.
    fn find(language: &str) -> Option<String> {
        let mut all = voices();
        let at = all
            .iter()
            .position(|(_, l)| l.eq_ignore_ascii_case(language))
            .or_else(|| all.iter().position(|(_, l)| base(l) == base(language)))?;
        Some(all.swap_remove(at).0)
    }

    /// Each voice's registry key, which is its id, and its language.
    fn voices() -> Vec<(String, String)> {
        PLACES.iter().flat_map(|place| in_place(place)).collect()
    }

    fn in_place(place: &str) -> Vec<(String, String)> {
        let mut found = Vec::new();
        let mut key = HKEY::default();
        // SAFETY: plain reads; every buffer and string outlives its call, and
        // the key is closed once.
        unsafe {
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(place), None, KEY_READ, &mut key) != ERROR_SUCCESS {
                return found;
            }
            for i in 0.. {
                let mut name = [0u16; 256];
                let mut size = name.len() as u32;
                let name_at = PWSTR(name.as_mut_ptr());
                if RegEnumKeyExW(key, i, Some(name_at), &mut size, None, None, None, None) != ERROR_SUCCESS {
                    break;
                }
                let name = String::from_utf16_lossy(&name[..size as usize]);
                if let Some(language) = language_of(&format!(r"{place}\{name}\Attributes")) {
                    found.push((format!(r"HKEY_LOCAL_MACHINE\{place}\{name}"), language));
                }
            }
            let _ = RegCloseKey(key);
        }
        found
    }

    /// Voices carry their language as hexadecimal numbers: `416`, or `409;9`.
    fn language_of(attributes: &str) -> Option<String> {
        let mut value = [0u16; 64];
        let mut size = size_of_val(&value) as u32;
        let path = HSTRING::from(attributes);
        let to = Some(value.as_mut_ptr().cast());
        // SAFETY: `size` is the size of `value` in bytes.
        let code = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                &path,
                w!("Language"),
                RRF_RT_REG_SZ,
                None,
                to,
                Some(&mut size),
            )
        };
        if code != ERROR_SUCCESS {
            return None;
        }
        let text = String::from_utf16_lossy(&value);
        let number = u32::from_str_radix(text.split([';', '\0']).next()?, 16).ok()?;
        let mut name = [0u16; 85];
        // SAFETY: the buffer is as long as the longest name.
        let length = unsafe { LCIDToLocaleName(number, Some(&mut name), 0) };
        let length = usize::try_from(length).ok()?.checked_sub(1)?; // it counts the final zero
        Some(String::from_utf16_lossy(&name[..length]))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Silent: at volume 0.
        #[test]
        #[ignore = "needs a Windows with voices and a sound output"]
        fn every_voice_here_can_speak() {
            let all = voices();
            assert!(!all.is_empty());
            // SAFETY: COM is started first, and all of it stays on this thread.
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
                let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_ALL).unwrap();
                voice.SetVolume(0).unwrap();
                for (id, language) in &all {
                    let found = find(language).unwrap();
                    choose(&voice, language).unwrap();
                    assert_eq!(voice.GetVoice().unwrap().GetId().unwrap().to_string().unwrap(), found);
                    let flags = (SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32;
                    voice.Speak(&HSTRING::from("1 <2>"), flags, None).unwrap();
                    voice.WaitUntilDone(10_000).unwrap();
                    println!("{language}: {id}");
                }
                choose(&voice, "tlh").unwrap(); // no such voice: the default one
            }
            assert_eq!(problem(&all[0].1), None);
            assert!(problem("tlh").is_some());
        }
    }
}

/// Linux has one speech service, which the desktop's screen reader uses too,
/// and a small program of its own as the second choice.
#[cfg(not(windows))]
mod programs {
    use std::collections::VecDeque;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::time::Duration;

    use super::{Order, base};

    const SPEAKERS: [&str; 3] = ["spd-say", "espeak-ng", "espeak"];

    fn program() -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        let places: Vec<PathBuf> = std::env::split_paths(&path).collect();
        let all = SPEAKERS
            .iter()
            .flat_map(|name| places.iter().map(move |p| p.join(name)));
        all.into_iter().find(|p| p.is_file())
    }

    pub fn problem(_language: &str) -> Option<&'static str> {
        program()
            .is_none()
            .then_some("To hear it, install speech-dispatcher or espeak-ng with your system's package manager.")
    }

    /// The arguments for `program`. The text comes after `--`: it is never read
    /// as an option.
    fn words(program: &Path, text: &str, language: &str) -> Vec<String> {
        let language = match base(language) {
            "pt" | "en" => language.to_lowercase(), // these voices go by country
            "zh" if !program.ends_with("spd-say") => "cmn".into(),
            other => other.into(),
        };
        let flags: &[&str] = if program.ends_with("spd-say") {
            &["--wait", "--language"]
        } else {
            &["-v"]
        };
        let all = flags.iter().map(|f| f.to_string());
        all.chain([language, "--".into(), text.into()]).collect()
    }

    fn quiet(mut command: Command) -> Option<Child> {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()
    }

    fn start(text: &str, language: &str) -> Option<Child> {
        let program = program()?;
        let mut command = Command::new(&program);
        command.args(words(&program, text, language));
        quiet(command)
    }

    fn hush(child: Option<Child>) {
        let Some(mut child) = child else { return };
        let _ = child.kill();
        let _ = child.wait();
        // The service would go on by itself.
        if let Some(program) = program().filter(|p| p.ends_with("spd-say")) {
            let mut command = Command::new(program);
            command.arg("--stop");
            if let Some(mut child) = quiet(command) {
                let _ = child.wait();
            }
        }
    }

    pub fn speak(orders: &Receiver<Order>) {
        let mut waiting = VecDeque::new();
        let mut now: Option<Child> = None;
        loop {
            let order = if now.is_some() {
                orders.recv_timeout(Duration::from_millis(60))
            } else {
                orders.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match order {
                Ok(Order::Say { text, language }) => waiting.push_back((text, language)),
                Ok(Order::Stop) => {
                    waiting.clear();
                    hush(now.take());
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return hush(now),
            }
            if now.as_mut().is_none_or(|c| !matches!(c.try_wait(), Ok(None))) {
                now = waiting.pop_front().and_then(|(text, language)| start(&text, &language));
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn each_program_gets_the_language_as_it_wants_it() {
            let args = |p: &str, l| words(Path::new(p), "-x", l).join(" ");
            assert_eq!(args("/usr/bin/spd-say", "pt-BR"), "--wait --language pt-br -- -x");
            assert_eq!(args("/usr/bin/espeak-ng", "it-IT"), "-v it -- -x");
            assert_eq!(args("/usr/bin/espeak-ng", "zh-CN"), "-v cmn -- -x");
            assert_eq!(args("/usr/bin/spd-say", "zh-CN"), "--wait --language zh -- -x");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_read_line_by_line() {
        assert_eq!(
            sentences("Print\n•  Press Ctrl+P\n\n•  Done!\nBye"),
            "Print. Press Ctrl+P. Done! Bye"
        );
        assert_eq!(sentences(" \n"), "");
    }

    #[test]
    fn the_same_words_are_said_once_until_it_is_stopped() {
        let (tx, rx) = channel();
        let mut voice = Voice {
            orders: Some(tx),
            ..Voice::default()
        };
        voice.say("All set", "en-US", None);
        voice.say("All set", "en-US", None);
        voice.say("", "en-US", None);
        voice.stop();
        voice.say("All set", "en-US", None);
        let got = rx.try_iter().map(|o| match o {
            Order::Say { text, .. } => text,
            Order::Stop => "stop".into(),
        });
        assert_eq!(got.collect::<Vec<_>>(), ["All set", "stop", "All set"]);
    }
}
