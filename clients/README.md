# The Windows and Linux desktop clients

FreeFlow has one brain (Python, `src/freeflow`) that plans, and one client per OS that captures the screen, reads accessibility and acts. They speak the protocol in `protocol/` over a loopback WebSocket. The macOS client is the Swift app in `app/`.

```
app/        the desktop app for Windows and Linux: freeflow-app
protocol/   the wire contract: events, envelope, payloads
core/       session, command line, safety, privacy, fakes: shared, OS-neutral
windows/    Windows backends and the freeflow-windows binary
linux/      Linux backends and the freeflow-linux binary
scripts/    fake_brain.py (the real brain with a scripted model), fake_ollama.py
```

## Use

```
freeflow-windows --text "..."            show what it would do (dry run)
freeflow-windows --live --text "..."     do it: asks you to type "live" first
freeflow-windows --private notepad ...   see and use only that app
freeflow-windows --help
```

`freeflow-linux` takes the same flags. Exit status: 0 done or stopped by you, 1 the task failed or ran out of time, 2 bad arguments.

| Mode | |
|---|---|
| `dry-run` | the default: prints each step as `would click 640 360` |
| `drive` (`--live`) | the real mouse and keyboard |
| `background` | acts inside the `--private` app through accessibility; the mouse does not move |
| `guide` | explains, never acts |

**Consent.** `--live` needs a yes: `live` typed in the terminal, or `--yes-live`. The brain must allow it too: the one the client starts does, and one you start yourself needs `freeflow serve --allow-live`.

**Questions.** Before a risky step (send, delete, pay, credentials, Return in a message field) a dialog asks. No is the default, and no answer within 55 seconds is a no. A yes counts only when the window that was in front is in front again. On Linux the dialog is `zenity` or `kdialog`; with neither installed the step does not run. The app starts the brain with `--no-confirm`, so none of these come up there unless *Ask before it sends, deletes, pays or closes something* is on.

**Focus.** While acting, the client tells the brain the role and name of the focused element, so the safety check can tell a text field from a Send button. It never sends what is in the field.

## The app

`freeflow-app` is a window, a tray icon and two shortcuts, in Rust with egui. It knows nothing about models: each thing it does is one `freeflow desktop ...` command (`src/freeflow/desktop.py`), and a task is the same brain, client, safety check and questions as `freeflow run`.

- **Ready before you finish.** `freeflow desktop run` starts with the first letter or word: the brain connects and the model reads the instructions and the screen. The task follows on standard input as JSON lines, and a spoken one may grow (`"more": true`).
- **Drawing.** The client prints what the model draws as `draw: {...}` lines. The app hands them to a second process, `freeflow-app --overlay`: a window over the whole screen that takes no clicks and no focus, is left out of screenshots on Windows, and ends when there is nothing left to show. On X11 it needs a compositor. Wayland lets no program do this.
- **Light.** While a task runs on Windows the same window draws a light along the edges of the screen, in place of the border Windows draws around what is captured.
- **Speaking.** `piper.rs` keeps the Piper program open and plays what it makes, sentence by sentence. `voice.rs` uses the system's voices: SAPI on Windows, `spd-say` or `espeak-ng` on Linux.
- **Settings.** Models, speech and limits are in FreeFlow's `config.toml`; the shortcuts and *Always do the task* are in `app.json` beside it.
- `freeflow-app --hidden` starts it in the tray. A second start shows the running one, so on Wayland bind that to a key.

## Linux

| | X11 | Wayland |
|---|---|---|
| Full screen | root window, RandR monitors | ScreenCast portal, PipeWire (`pipewire` build feature) |
| `--private` | the app's own windows on black | the window you pick in the portal's dialog |
| Live input | XTest | RemoteDesktop portal |
| Stop | Esc twice | a shortcut you confirm (Super+Esc) |

Accessibility is AT-SPI. A full-screen dry run never connects to it. Acting modes refuse to run without a working way to stop.

`--private NAME` matches the process name, the executable, the X11 window class or the accessibility name. With two running instances use `pid:N`.

## Windows

See [windows/README.md](windows/README.md): what each part does, and the MSI.

## Build and test

```
make build-clients      release binaries in clients/target/release
make test-clients       every Rust test, plus runs against the real brain
make check-windows      type-check the Windows backends from any OS
make check-linux        type-check the Linux backends from any OS
make e2e-linux          Linux: real backends on a virtual display, then `freeflow run --live` with a stand-in model
make appimage-linux     Linux x86_64: the AppImage, with the brain inside
```

Tests run on any OS: each OS seam in `core/src/backend.rs` has a fake that touches nothing. To try a client that way:

```
cargo run --manifest-path clients/Cargo.toml -p freeflow-linux -- --fake --text "show me a dry run"
```

## What has been run where

- **Linux, X11** (Debian 12 in a container, Xvfb, openbox, picom, GTK 3): everything in `make e2e-linux`, including live clicks and typing and a confirmation; the app with a stand-in model and a stand-in microphone.
- **Windows 11**: the app, its settings, its drawings, the voices, full-screen capture and previews with a local model. Live input, the confirmation dialog, the focus report and the MSI are compiled and covered by `windows/tests/e2e_windows.rs` and CI, and have not been tried on a desktop by hand.
- **Wayland**: the portal code compiles and its parsing is tested. It has not run on a Wayland desktop.
