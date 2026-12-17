# FreeFlow

Tell your computer what to do, by text or voice, and a model **running on that computer** does it: it looks at the screen, plans, and works the mouse and keyboard. Windows, Linux and macOS. No account, no telemetry. A cloud model is one setting away if you prefer one.

FreeFlow only shows what it *would* do until you say "Do it" (`--live` in a terminal). Then it does the whole task by itself, and pressing **Esc twice** stops everything.

## Start

1. **Get a local model server.** [Ollama](https://ollama.com/download) is the simplest. [LM Studio](https://lmstudio.ai), [llama.cpp](https://github.com/ggml-org/llama.cpp) and vLLM work too.

2. **Install FreeFlow** from its source folder (Python 3.11 or newer; 3.12 or 3.13 for on-device speech):

   Windows

   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts\install.ps1
   ```

   Linux and macOS

   ```bash
   scripts/install.sh
   ```

   With [Rust](https://rustup.rs) installed, this also builds the app and puts FreeFlow in your Start or applications menu.

3. **Pick a model.** `setup` finds what your servers have. If there is no vision model, it suggests one that fits your GPU and asks before downloading. Then it tests that the model really sees and saves the choice.

   ```bash
   freeflow setup
   ```

4. **Open FreeFlow** from the menu and write a task, or use the terminal. The first line only prints the plan. The second does it.

   ```bash
   freeflow run --text "open the settings and turn on dark mode"
   freeflow run --live --text "open the settings and turn on dark mode"
   ```

The `freeflow` command is in `.venv/bin` (Windows: `.venv\Scripts`). When something does not work, `freeflow doctor` says what is missing and how to fix it.

## The app

On Windows and Linux FreeFlow is one small bar that lives in the tray.

| | |
|---|---|
| **Ctrl+Alt+Space** | shows the bar: type a task, Enter starts it |
| **Ctrl+Alt+V** | listens: say the task, and FreeFlow starts on it while you are still speaking |
| **Preview / Do it** | show the steps, or do them. Settings has *Always do the task, without a preview* |
| **Up** in the empty bar | brings back what you asked for before |
| **Esc twice**, or either shortcut | stops a running task |

After a preview *Do it now* does what it showed, and after a failure *Try again* starts once more. Putting the bar away also closes the microphone.

When another program already uses a shortcut, FreeFlow takes a free one, such as Ctrl+Shift+Space. The menu of the tray icon shows the ones that work, and *Settings* changes them.

It draws on the screen to show what it means: a box around a button, an arrow, a short note, the place of each click. Clicks pass through the drawings, and they go away by themselves. On Windows a soft light runs along the edges of the screen while it works.

*Settings* has the model (one on this computer, a cloud service, a ChatGPT plan, or any other address), the shortcuts, the microphone, the languages you speak, and *Read what the model says aloud* with its language and voice: [Piper](https://github.com/rhasspy/piper), a natural voice that runs on this computer, or the one your system has.

On macOS the menu-bar app has its own window: [docs/reference.md](docs/reference.md#the-macos-app).

## Which model

FreeFlow needs a model that sees images and can point at things on a screen. `freeflow setup` suggests a Qwen3-VL by GPU memory:

| GPU memory | Model | Download |
|---|---|---|
| under 5 GB, or none | `qwen3-vl:2b` | 1.9 GB |
| 5 GB | `qwen3-vl:4b` | 3.3 GB |
| 10 GB | `qwen3-vl:8b` | 6.1 GB |
| 24 GB | `qwen3-vl:30b` | 20 GB |

A small model manages short, clear steps and gets lost in long tasks. Servers, tuning, speech and other models: [docs/local-models.md](docs/local-models.md).

## Cloud models

In the app: *Settings*, *Use*, pick the service and paste its key, sign in with a ChatGPT plan, or choose *Add a service* for any address that speaks the OpenAI or Anthropic API.

In a terminal, name a provider and put its key in the environment:

```bash
export OPENROUTER_API_KEY=...        # PowerShell: $env:OPENROUTER_API_KEY = "..."
freeflow run --provider openrouter:anthropic/claude-haiku-5.5 --text "..."
freeflow setup --provider openrouter:anthropic/claude-haiku-5.5     # make it the default
```

OpenAI, Anthropic, Gemini, OpenRouter, DeepSeek, Vercel AI Gateway, a ChatGPT plan, and any compatible server: [docs/reference.md](docs/reference.md#providers).

## What leaves your computer

With a local model, nothing. FreeFlow has no telemetry, no update check and no crash reports.

With a cloud provider, your screenshots, the task and the text of the app in use go to that provider, and only there. `freeflow doctor` and `freeflow serve` say in one line which case you are in.

`--local-only` (or `local_only = true` in the config) makes it a rule: every model, speech or live service that is not on this computer is refused. That includes Ollama's `-cloud` models, which run elsewhere behind the local port.

Logs of a run hold what was typed, so they are off unless you pass `--runs-dir` or set `log_sessions = true`.

## Safety

- **Preview by default.** The app acts only after you choose *Do it*, and `--live` asks you to type `live`.
- **In the app, *Do it* means all of it.** It sends, deletes and pays without another question when the task needs that. To be asked first, turn on *Ask before it sends, deletes, pays or closes something* in the settings. `freeflow run --live` in a terminal always asks.
- **Some commands are always refused**, such as wiping a disk.
- **Esc twice stops everything** and lets go of held keys. Using the mouse or keyboard yourself also takes over.
- **Password fields** are never read as text. They are covered in screenshots on macOS only.
- **Other programs on this computer** cannot switch on live mode unless you start the brain with `--allow-live`.

A model can misread the screen. Watch live runs, and do not leave one alone with anything important. More in [SECURITY.md](SECURITY.md).

## Platforms

| | Windows 10/11 | Linux (X11, Wayland) | macOS 14+ (Apple silicon) |
|---|---|---|---|
| Interface | app in the tray, terminal | app in the tray, terminal | menu-bar app, terminal |
| Screen, mouse, keyboard | yes | yes; on Wayland the desktop asks you to share | yes |
| Work in one app without the mouse (`--private APP --mode background`) | yes, desktop client | yes, desktop client | yes, app |
| Voice | yes | yes, in the app | yes |
| Shortcuts from any app | yes | X11; on Wayland bind `freeflow-app` to a key of your desktop | yes |
| Drawings on the screen | yes | X11 with a compositor | yes |
| Open an app by name | through the Start menu | through the app search | directly |

On Windows and Linux a small Rust program, the *desktop client*, sees the screen and types. Linux needs it. On Windows the `freeflow` command also works without it, but asks in the terminal, and about more steps. The install scripts build it together with the app. [clients/README.md](clients/README.md) covers the client and the packages (MSI, AppImage).

## More

- [docs/local-models.md](docs/local-models.md): servers, models, speed, speech on this computer
- [docs/reference.md](docs/reference.md): configuration, providers, commands, MCP for other agents, live voice, the macOS app
- [CONTRIBUTING.md](CONTRIBUTING.md): tests and rules

## License

MIT, see [LICENSE](LICENSE).
