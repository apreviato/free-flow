# Reference

`freeflow <command> --help` lists every flag.

| Command | What it does |
|---|---|
| `setup` | find, download and test a model, and save the choice |
| `run` | do one task: `--text`, `--voice` or `--voice-file`; dry run unless `--live` |
| `doctor` | what is missing, in plain words; `--ping` also sends a short request to each configured provider (a cloud one may charge for it) |
| `models` | models on this computer; `--provider openrouter` or `vercel` for a cloud catalog |
| `serve` | the brain on `ws://127.0.0.1:8765`, for the apps and clients |
| `speech-model` | on-device speech models |
| `voice` | the Piper voice that reads aloud: `voice install pt-BR`, `status`, `remove` |
| `mcp` | tools for other agents |
| `notes` | instructions for one app |
| `replay`, `bench` | timing of a logged run; capture and provider latency |

## Configuration

`~/.config/freeflow/config.toml`, then `./freeflow.toml`, then `FREEFLOW_<NAME>` variables, then flags. A file in the working folder cannot change where your screen and voice go, or weaken safety: such keys there are ignored.

```toml
provider = "local"            # or "ollama:qwen3-vl:8b", "openrouter:...", ...
decider = "local"             # rules; "structured:local" asks the model
stt = "parakeet:v3"           # speech to text
stt_language = ""             # "pt", "es", ... or several: "pt, it, en"; empty = detect
speak = false                 # true: the desktop app reads the model's words aloud
speak_language = ""           # "pt-BR", "en-US", ...; empty = the first of stt_language, else the computer's
speak_voice = "piper"         # or "system": the voice your system has
local_only = false            # true: refuse everything that is not on this computer
max_turns = 0                 # 0 = the mode's own limit: 6, and for a live task 10, or 30 with a local model
max_seconds = 300
max_edge = 0                  # long edge of the screenshots; 0 = 1024 for a local model, 1280 for a cloud one
confirmations = true          # ask before sending, deleting, paying
never_ask = false             # true: never ask, also about closing windows; the app's *Do it* uses it
log_sessions = false          # true: one JSONL file per run in runs/
live_provider = ""            # a realtime cloud model, see "Live voice"
```

## Providers

A model is written `vendor:model`.

| Vendor | Key | Notes |
|---|---|---|
| `local`, `ollama`, `lmstudio`, `llamacpp`, `vllm` | none | [local-models.md](local-models.md) |
| `openai` | `OPENAI_API_KEY` | Responses API |
| `anthropic` | `ANTHROPIC_API_KEY` | |
| `gemini` | `GEMINI_API_KEY` | `gemini-computer-use:<model>` too |
| `openrouter` | `OPENROUTER_API_KEY` | `openrouter:anthropic/claude-haiku-5.5` |
| `deepseek` | `DEEPSEEK_API_KEY` | pick a model that reads images |
| `vercel` | `AI_GATEWAY_API_KEY` | |
| `openai-compatible` | `OPENAI_COMPATIBLE_API_KEY` | `FREEFLOW_OPENAI_COMPATIBLE_BASE_URL` is the server |
| `chatgpt` | none | your ChatGPT plan: sign in from the app's settings, or use the Codex CLI's sign-in (`codex login`; not on Windows) |
| a name of yours | in the app, or `key_env` | any address that speaks the OpenAI or Anthropic API, see below |
| `fake:demo` | none | a script, to try FreeFlow without a model; never acts |

Keys are read from the environment when needed. `--key-env anthropic=MY_KEY` reads another variable. A key you paste in the app, and the ChatGPT sign-in, are kept in `secrets.json` next to the config file: encrypted for your account on Windows, readable only by you elsewhere. A key in the environment wins.

A service of your own, also from the app (*Settings*, *Add a service*):

```toml
provider = "groq:some-model"

[providers.groq]
base_url = "https://api.groq.com/openai/v1"
api = "chat"                  # chat | responses | anthropic: the API it speaks
key_env = "GROQ_API_KEY"      # optional
```

Speech to text: the models in [local-models.md](local-models.md), or a cloud one: `openai:gpt-4o-mini-transcribe`, `deepseek:asr`, `gemini:<model>`.

## Modes

| Mode | What it does |
|---|---|
| `dry-run` | plans, and shows the events it would post |
| `drive` (`--live`) | the real mouse and keyboard; using them yourself takes over |
| `background` | works in one app through accessibility; your mouse stays yours |
| `guide` | explains and points, never acts |

`freeflow run` and the Windows and Linux app offer dry-run and live. The desktop clients and the macOS app have all four.

## What a model can write

One command per line, run as each line arrives:

```
move X Y            click X Y [left|right|middle] [xN]     double X Y
drag X1 Y1 X2 Y2    scroll X Y DX DY                        type "text"
press KEY[+KEY]     hold KEY | release KEY                  wait MS
hold mouse | release mouse       inspect X Y W H            say "..."
press #N            type #N "text"      focus #N            (a listed element)
open "Name"                                                 (macOS app)
note "..."          task add "..."                          done "summary"
box X Y W H "label"     circle X Y R     arrow X1 Y1 X2 Y2     step K X Y "label"
label X Y "text"        erase @id        clear                 answer "text"
```

The last two lines draw on your screen. They click nothing, and exist only where the client can draw: the macOS app, and the app on Windows and on X11 with a compositor.

Some requests need no model, such as "scroll down", "next tab", "zoom in", "press ctrl+t" or "type hello". They go through the same safety check.

## Notes for one app

```bash
freeflow notes add Mail "Sign emails with 'Best, Sam'"
freeflow notes
```

They are sent to the model only while that app is in use. `app_notes = false` turns them off.

## Use it from other agents (MCP)

`freeflow mcp` serves MCP over stdio:

```bash
claude mcp add freeflow -- freeflow mcp
```

```toml
# ~/.codex/config.toml
[mcp_servers.freeflow]
command = "freeflow"
args = ["mcp"]
```

Over HTTP: set `FREEFLOW_MCP_TOKEN`, run `freeflow mcp --http 127.0.0.1:8766`, and send `Authorization: Bearer <token>`. Whoever has the token can see your screen.

Tools: `freeflow_observe`, `freeflow_run_task`, `freeflow_task_status`, `freeflow_tasks`, `freeflow_act`, `freeflow_decide`, `freeflow_point`, `freeflow_stop`, `freeflow_set_mode`. With no client connected it captures the screen itself and stays in dry-run.

## Live voice

A realtime model that hears and sees you all the time. Only cloud models do this, so it is off until you set one, and `local_only` refuses it:

```toml
live_provider = "gemini-live:gemini-4-live"     # or "openai-realtime:<model>"
```

While it is on, your microphone and screen are streamed to that company. It needs the macOS app.

## The macOS app

`make app` builds `app/build/FreeFlow.app`, a menu-bar app with push to talk (hold ⌃Space), an on-screen companion and all four modes. It starts its own brain, with **Local** as the default provider. Keys for cloud providers are kept in the login Keychain.

It is not signed with an Apple Developer ID, and each build has a new signature, so macOS forgets its permissions. `make app-stable` signs with an identity of your own and keeps them. Apple silicon only.

## Pointer model

Optional: `FREEFLOW_POINTER=dexter` and `FREEFLOW_DEXTER_URL=ws://127.0.0.1:8770/ws` hand single mouse steps to a [Dexter-1](https://huggingface.co/SteelmanLabs/Dexter-1-0.8B) server you run yourself.
