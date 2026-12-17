//! What the desktop gives the app beside its window: the tray icon, the
//! shortcuts that work from any app, starting with the computer, and one
//! running copy.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use global_hotkey::hotkey::{HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// Show the bar, or put it away when it is in front.
    Toggle,
    Show,
    /// Show the bar and listen; again: done speaking.
    Speak,
    /// From the tray menu.
    #[cfg_attr(not(any(windows, target_os = "linux")), expect(dead_code))]
    Stop,
    Quit,
}

// --------------------------------------------------------------- shortcuts

/// Tried in this order when the user chose none: the first one no other
/// program holds.
const OPEN: [&str; 3] = ["Ctrl+Alt+Space", "Ctrl+Shift+Space", "Ctrl+Alt+F"];
const SPEAK: [&str; 3] = ["Ctrl+Alt+V", "Ctrl+Shift+Alt+Space", "Ctrl+Shift+Alt+V"];

/// The app's own settings. Everything about models and tasks is in FreeFlow's
/// config file instead.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Shortcuts such as `Ctrl+Alt+Space`; empty: pick a free one.
    pub open: String,
    pub speak: String,
    /// Tasks always use the mouse and keyboard: no preview, no choice in the bar.
    pub always_live: bool,
    /// Ask before each step that sends, deletes, pays or closes something.
    pub ask_first: bool,
}

impl Prefs {
    pub fn load(dir: &Path) -> Prefs {
        let text = std::fs::read_to_string(dir.join("app.json")).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::write(dir.join("app.json"), serde_json::to_string_pretty(self)?)
    }
}

struct Held {
    key: HotKey,
    name: String,
}

/// The shortcuts that work from any app.
pub struct Shortcuts {
    /// None where the desktop has no such thing (Wayland).
    manager: Option<GlobalHotKeyManager>,
    open: Option<Held>,
    speak: Option<Held>,
    /// Why the chosen ones are not the ones that work.
    pub problem: Option<String>,
    /// What each one asks for, read when it is pressed.
    ids: Arc<Mutex<[Option<u32>; 2]>>,
}

fn parse(name: &str) -> Result<HotKey, String> {
    let wrong = || format!("{name} is not a shortcut. Write it like Ctrl+Alt+Space");
    let key: HotKey = name.trim().parse().map_err(|_| wrong())?;
    // A bare letter would be taken away from every other program.
    if key
        .mods
        .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META)
    {
        Ok(key)
    } else {
        Err(format!("{name} needs Ctrl, Alt or the Windows key"))
    }
}

impl Shortcuts {
    /// Call it on the main thread, which hears the keys.
    pub fn new(prefs: &Prefs, send: impl Fn(Request) + Send + Sync + 'static) -> Shortcuts {
        // Under Wayland the X11 grab "works" and then hears nothing.
        let wayland = cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some();
        let ids = Arc::new(Mutex::new([None, None]));
        let mut all = Shortcuts {
            manager: if wayland { None } else { GlobalHotKeyManager::new().ok() },
            open: None,
            speak: None,
            problem: None,
            ids: ids.clone(),
        };
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            let [open, speak] = *ids.lock().unwrap_or_else(|e| e.into_inner());
            if e.state() != HotKeyState::Pressed {
            } else if Some(e.id()) == open {
                send(Request::Toggle);
            } else if Some(e.id()) == speak {
                send(Request::Speak);
            }
        }));
        // A chosen one that is taken now: use a free one for this session, and
        // keep the other.
        let (open, speak) = (prefs.open.clone(), prefs.speak.clone());
        let ways = [
            prefs.clone(),
            Prefs {
                open,
                ..Prefs::default()
            },
            Prefs {
                speak,
                ..Prefs::default()
            },
            Prefs::default(),
        ];
        for way in ways {
            match all.set(&way) {
                Ok(()) => break,
                Err(why) => _ = all.problem.get_or_insert(why),
            }
        }
        all
    }

    /// Change both. On an error the old ones stay.
    pub fn set(&mut self, prefs: &Prefs) -> Result<(), String> {
        let Some(manager) = &self.manager else { return Ok(()) };
        for held in [&self.open, &self.speak].into_iter().flatten() {
            let _ = manager.unregister(held.key);
        }
        let take = |chosen: &str, automatic: &[&str]| -> Result<Option<Held>, String> {
            let chosen = chosen.trim();
            let names = if chosen.is_empty() { automatic } else { &[chosen] };
            for name in names {
                let key = parse(name)?;
                if manager.register(key).is_ok() {
                    let name = name.to_string();
                    return Ok(Some(Held { key, name }));
                }
            }
            if chosen.is_empty() {
                return Ok(None);
            }
            Err(format!("{chosen} is used by another program. Choose another one"))
        };
        let wanted = take(&prefs.open, &OPEN).and_then(|open| match take(&prefs.speak, &SPEAK) {
            Ok(speak) => Ok((open, speak)),
            Err(why) => {
                if let Some(held) = open {
                    let _ = manager.unregister(held.key);
                }
                Err(why)
            }
        });
        let result = match wanted {
            Ok((open, speak)) => {
                (self.open, self.speak) = (open, speak);
                Ok(())
            }
            Err(why) => {
                for held in [&self.open, &self.speak].into_iter().flatten() {
                    let _ = manager.register(held.key);
                }
                Err(why)
            }
        };
        let id = |held: &Option<Held>| held.as_ref().map(|h| h.key.id());
        *self.ids.lock().unwrap_or_else(|e| e.into_inner()) = [id(&self.open), id(&self.speak)];
        result
    }

    /// The shortcuts to write and to speak that work now.
    pub fn names(&self) -> [Option<String>; 2] {
        [&self.open, &self.speak].map(|held| held.as_ref().map(|h| h.name.clone()))
    }
}

// --------------------------------------------------- start with the computer

#[cfg(windows)]
mod at_login {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    const KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    const NAME: PCWSTR = w!("FreeFlow");

    pub fn get() -> bool {
        // SAFETY: constant strings; nothing is written.
        unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, NAME, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS }
    }

    pub fn set(on: bool) -> Result<(), String> {
        if !on {
            // SAFETY: constant strings.
            let code = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME) };
            return match code {
                ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
                code => Err(code.to_hresult().message()),
            };
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut line: Vec<u16> = HSTRING::from(format!("\"{}\" --hidden", exe.display())).to_vec();
        line.push(0);
        // SAFETY: the data is a null-terminated wide string of this many bytes.
        let code = unsafe {
            let size = (line.len() * 2) as u32;
            RegSetKeyValueW(HKEY_CURRENT_USER, KEY, NAME, REG_SZ.0, Some(line.as_ptr().cast()), size)
        };
        code.ok().map_err(|e| e.message())
    }
}

#[cfg(not(windows))]
mod at_login {
    use std::path::PathBuf;

    fn file() -> PathBuf {
        let config = std::env::var_os("XDG_CONFIG_HOME").filter(|c| !c.is_empty());
        let config = config.map_or_else(
            || std::env::home_dir().unwrap_or_default().join(".config"),
            PathBuf::from,
        );
        config.join("autostart").join("freeflow.desktop")
    }

    pub fn get() -> bool {
        file().is_file()
    }

    pub fn set(on: bool) -> Result<(), String> {
        let file = file();
        let done = if on {
            // The AppImage runs from a mount that is gone after a restart.
            let exe = std::env::var_os("APPIMAGE").map(PathBuf::from);
            let exe = exe.map_or_else(std::env::current_exe, Ok).map_err(|e| e.to_string())?;
            let text = format!(
                "[Desktop Entry]\nType=Application\nName=FreeFlow\nExec={}\n",
                exec_line(&exe.to_string_lossy())
            );
            std::fs::create_dir_all(file.parent().unwrap_or(&file)).and_then(|()| std::fs::write(&file, text))
        } else {
            std::fs::remove_file(&file)
        };
        done.map_err(|e| e.to_string())
    }

    /// `"<path>" --hidden`, quoted as the Desktop Entry specification says.
    pub fn exec_line(exe: &str) -> String {
        let mut quoted = String::new();
        for c in exe.chars() {
            match c {
                '\\' => quoted.push_str(r"\\\\"),
                '"' | '`' | '$' => {
                    quoted.push_str(r"\\");
                    quoted.push(c);
                }
                '%' => quoted.push_str("%%"),
                c => quoted.push(c),
            }
        }
        format!("\"{quoted}\" --hidden")
    }
}

pub fn autostart() -> bool {
    at_login::get()
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    at_login::set(on)
}

// -------------------------------------------------------------------- tray

/// The tray menu's words for what a shortcut does too.
#[cfg(any(windows, target_os = "linux"))]
const WRITE: &str = "Write a task";
#[cfg(any(windows, target_os = "linux"))]
const SAY: &str = "Say a task";

/// The icon's own words while nothing runs: what it is, and its shortcuts.
#[cfg(any(windows, target_os = "linux"))]
fn idle_tip([open, speak]: &[Option<String>; 2]) -> String {
    let mut tip = String::from("FreeFlow");
    for (what, key) in [(WRITE, open), (SAY, speak)] {
        if let Some(key) = key {
            tip += &format!("\n{what}: {key}");
        }
    }
    tip
}

#[cfg(windows)]
pub use windows_tray::Tray;

#[cfg(windows)]
mod windows_tray {
    use std::sync::Arc;

    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{Request, SAY, WRITE, idle_tip};

    pub struct Tray {
        icon: TrayIcon,
        open: MenuItem,
        speak: MenuItem,
        stop: MenuItem,
    }

    /// Windows sets what follows a tab at the right edge, where shortcuts go.
    fn label(what: &str, key: Option<&str>) -> String {
        key.map_or_else(|| what.into(), |key| format!("{what}\t{key}"))
    }

    fn picture(busy: bool) -> Option<Icon> {
        Icon::from_rgba(crate::icon::rgba(32, busy), 32, 32).ok()
    }

    impl Tray {
        /// Call it on the main thread, which runs the window's messages.
        pub fn new(send: impl Fn(Request) + Send + Sync + Clone + 'static) -> Option<Tray> {
            let open = MenuItem::new(WRITE, true, None);
            let speak = MenuItem::new(SAY, true, None);
            let stop = MenuItem::new(label("Stop the task", Some("Esc twice")), false, None);
            let quit = MenuItem::new("Quit", true, None);
            let menu = Menu::new();
            menu.append_items(&[&open, &speak, &stop, &PredefinedMenuItem::separator(), &quit])
                .ok()?;
            let ids = [
                (open.id().clone(), Request::Show),
                (speak.id().clone(), Request::Speak),
                (stop.id().clone(), Request::Stop),
                (quit.id().clone(), Request::Quit),
            ];
            let clicked = send.clone();
            MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
                let Some((_, r)) = ids.iter().find(|(id, _)| *id == e.id) else {
                    return;
                };
                clicked(*r);
            })));
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = e
                {
                    send(Request::Show);
                }
            }));
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_tooltip("FreeFlow")
                .with_icon(picture(false)?)
                .build()
                .ok()?;
            Some(Tray {
                icon,
                open,
                speak,
                stop,
            })
        }

        /// `doing`: what the running task does; None: nothing runs. `keys`:
        /// the shortcuts to write and to speak.
        pub fn set(&self, doing: Option<&str>, keys: &[Option<String>; 2]) {
            let _ = self.icon.set_icon(picture(doing.is_some()));
            let tip = doing.map_or_else(|| idle_tip(keys), |d| format!("FreeFlow: {d}"));
            let _ = self.icon.set_tooltip(Some(tip));
            self.open.set_text(label(WRITE, keys[0].as_deref()));
            self.speak.set_text(label(SAY, keys[1].as_deref()));
            self.stop.set_enabled(doing.is_some());
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_tray::Tray;

#[cfg(target_os = "linux")]
mod linux_tray {
    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::{MenuItem, StandardItem};

    use super::{Request, SAY, WRITE, idle_tip};

    struct Item {
        send: Box<dyn Fn(Request) + Send + Sync>,
        busy: bool,
        tip: String,
        keys: [Option<String>; 2],
    }

    impl Item {
        fn entry(what: &str, key: Option<&str>, enabled: bool, request: Request) -> MenuItem<Item> {
            StandardItem {
                label: key.map_or_else(|| what.into(), |key| format!("{what} ({key})")),
                enabled,
                activate: Box::new(move |t: &mut Item| (t.send)(request)),
                ..Default::default()
            }
            .into()
        }
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            "freeflow".into()
        }
        fn title(&self) -> String {
            "FreeFlow".into()
        }
        fn activate(&mut self, _x: i32, _y: i32) {
            (self.send)(Request::Show);
        }
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            [24, 48]
                .into_iter()
                .map(|size: i32| {
                    let mut data = crate::icon::rgba(size as u32, self.busy);
                    for px in data.as_chunks_mut::<4>().0 {
                        px.rotate_right(1); // RGBA -> ARGB
                    }
                    ksni::Icon {
                        width: size,
                        height: size,
                        data,
                    }
                })
                .collect()
        }
        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: self.tip.clone(),
                ..Default::default()
            }
        }
        fn menu(&self) -> Vec<MenuItem<Self>> {
            vec![
                Item::entry(WRITE, self.keys[0].as_deref(), true, Request::Show),
                Item::entry(SAY, self.keys[1].as_deref(), true, Request::Speak),
                Item::entry("Stop the task", Some("Esc twice"), self.busy, Request::Stop),
                MenuItem::Separator,
                Item::entry("Quit", None, true, Request::Quit),
            ]
        }
    }

    pub struct Tray(Handle<Item>);

    impl Tray {
        /// None when the desktop shows no tray (GNOME without its extension).
        pub fn new(send: impl Fn(Request) + Send + Sync + Clone + 'static) -> Option<Tray> {
            let item = Item {
                send: Box::new(send),
                busy: false,
                tip: "FreeFlow".into(),
                keys: [None, None],
            };
            item.spawn().ok().map(Tray)
        }

        /// `doing`: what the running task does; None: nothing runs. `keys`:
        /// the shortcuts to write and to speak.
        pub fn set(&self, doing: Option<&str>, keys: &[Option<String>; 2]) {
            self.0.update(|t| {
                t.busy = doing.is_some();
                t.tip = doing.map_or_else(|| idle_tip(keys), |d| format!("FreeFlow: {d}"));
                t.keys.clone_from(keys);
            });
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub struct Tray;

#[cfg(not(any(windows, target_os = "linux")))]
impl Tray {
    pub fn new(_send: impl Fn(Request) + Send + Sync + Clone + 'static) -> Option<Tray> {
        None
    }
    pub fn set(&self, _doing: Option<&str>, _keys: &[Option<String>; 2]) {}
}

// -------------------------------------------------------------- one copy

/// One running copy per user: a second start shows the first one's window.
pub struct OnlyCopy {
    _lock: File,
    dir: PathBuf,
    show: PathBuf,
}

impl OnlyCopy {
    /// None when another copy runs; it was asked to show itself.
    pub fn claim(dir: PathBuf) -> std::io::Result<Option<OnlyCopy>> {
        std::fs::create_dir_all(&dir)?;
        let show = dir.join("app.show");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("app.lock"))?;
        match lock.try_lock() {
            Ok(()) => {
                let _ = std::fs::remove_file(&show);
                Ok(Some(OnlyCopy { _lock: lock, dir, show }))
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                std::fs::write(&show, "")?;
                Ok(None)
            }
            Err(std::fs::TryLockError::Error(e)) => Err(e),
        }
    }

    /// FreeFlow's settings folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Call `send` each time another copy was started.
    pub fn watch(&self, send: impl Fn(Request) + Send + 'static) {
        let show = self.show.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(500));
                if std::fs::remove_file(&show).is_ok() {
                    send(Request::Show);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_needs_a_modifier_and_every_automatic_one_is_valid() {
        for name in OPEN.iter().chain(&SPEAK) {
            parse(name).unwrap();
        }
        assert!(parse("ctrl + alt + k").is_ok());
        assert!(parse("K").unwrap_err().contains("needs Ctrl"));
        assert!(parse("Shift+K").is_err());
        assert!(parse("Ctrl+Nothing").unwrap_err().contains("not a shortcut"));
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn the_icon_names_the_shortcuts_that_work() {
        let keys = [None, Some("Ctrl+Alt+V".to_string())];
        assert_eq!(idle_tip(&keys), "FreeFlow\nSay a task: Ctrl+Alt+V");
        assert_eq!(idle_tip(&[None, None]), "FreeFlow");
    }

    #[test]
    fn prefs_are_kept_and_a_broken_file_is_not_fatal() {
        let dir = std::env::temp_dir().join(format!("freeflow-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(Prefs::load(&dir), Prefs::default());
        let prefs = Prefs {
            open: "Ctrl+Alt+K".into(),
            always_live: true,
            ..Prefs::default()
        };
        prefs.save(&dir).unwrap();
        assert_eq!(Prefs::load(&dir), prefs);
        std::fs::write(dir.join("app.json"), "{").unwrap();
        assert_eq!(Prefs::load(&dir), Prefs::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn the_login_entry_quotes_the_path() {
        assert_eq!(
            at_login::exec_line("/opt/my apps/50%/f"),
            "\"/opt/my apps/50%%/f\" --hidden"
        );
        assert_eq!(at_login::exec_line("/a$b"), r#""/a\\$b" --hidden"#);
    }

    #[test]
    fn a_second_copy_asks_the_first_to_show_itself() {
        let dir = std::env::temp_dir().join(format!("freeflow-only-{}", std::process::id()));
        let first = OnlyCopy::claim(dir.clone()).unwrap().expect("nothing runs yet");
        assert!(OnlyCopy::claim(dir.clone()).unwrap().is_none());
        assert!(first.show.exists());
        drop(first);
        // A program another test starts just then holds the lock for a moment.
        let free = || OnlyCopy::claim(dir.clone()).unwrap().is_some();
        assert!((0..50).any(|_| free() || {
            std::thread::sleep(Duration::from_millis(20));
            false
        }));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
