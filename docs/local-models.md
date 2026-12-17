# Local models

FreeFlow's default provider is `local`: it asks the model servers on this computer what they have, and uses the best vision model among them.

```bash
freeflow setup            # find or download a model, test it, save it
freeflow models           # what the servers here have, and which one `local` picks
freeflow doctor           # what is missing
```

## Servers

| Server | Provider | Address FreeFlow tries | Start it |
|---|---|---|---|
| [Ollama](https://ollama.com/download) | `ollama:<model>` | `http://127.0.0.1:11434/v1` | `ollama serve`, or the Ollama app |
| [LM Studio](https://lmstudio.ai) | `lmstudio:<model>` | `http://127.0.0.1:1234/v1` | Developer tab, Start server |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) | `llamacpp:<model>` | `http://127.0.0.1:8080/v1` | `llama-server -m model.gguf --mmproj mmproj.gguf -c 8192` |
| [vLLM](https://docs.vllm.ai) | `vllm:<model>` | `http://127.0.0.1:8000/v1` | `vllm serve <model>` |

llama.cpp needs the model's `mmproj` file as well: without it the model cannot see.

Another port: set `FREEFLOW_OLLAMA_BASE_URL` (or `LMSTUDIO`, `LLAMACPP`, `VLLM`), or write it in the config:

```toml
[base_urls]
ollama = "http://127.0.0.1:11500/v1"
```

`local` only looks on this computer. A server on another machine is used only when you name it, for example `--provider ollama:qwen3-vl:8b` with `FREEFLOW_OLLAMA_BASE_URL=http://gpu-box:11434/v1`. Your screenshots then go to that machine, and `--local-only` refuses it.

## Which model `local` picks

Vision models only, by family: Qwen3-VL first, then GUI models such as UI-TARS and Holo, then Qwen2.5-VL, Gemma, GLM-V, InternVL, Mistral and others. Within a family it prefers a model already in memory, then the smaller one, because a model that does not fit the GPU is very slow. To decide yourself:

```toml
provider = "local:qwen3-vl:8b"      # whichever server has it
```

This order comes from what these families are built for, not from a benchmark of FreeFlow.

## Speed

- **Fit the GPU.** The model, its vision part and the context must fit in GPU memory. `ollama ps` shows how much runs on the CPU; take a smaller model if any does.
- **The first request is slow** while the model loads. FreeFlow loads it when a session starts and keeps it in memory for 15 minutes.
- **Thinking is off** on Ollama, so a thinking model answers with commands at once.
- **Read pictures on the GPU.** This matters more than anything else here. With the vision part on the CPU a picture can take 5 to 20 seconds. In llama.cpp leave out `--no-mmproj-offload`; in other servers look for a vision or multimodal offload option.
- **Keep the prompt cache on.** FreeFlow sends the same beginning at every step, and the app has the model read it, and the screen, while you are still typing. Then only the task is left to read.
- **Smaller screenshots** are read faster: the time grows with the number of pixels, and JPEG quality makes no difference. By default FreeFlow sends 1024 pixels on the long edge to a local model and 1280 to a cloud one. Check the aim before keeping a smaller one, because some models then point well only on a 0-1000 grid (FreeFlow uses that grid for Qwen3 and Qwen4 by itself).

```toml
max_edge = 768                    # 0: automatic
coordinate_space = "norm1000"     # "pixels", or "auto" to go by the model's name
```

Measured with Qwen4-35B-A3B on an 8 GB laptop GPU, on made-up 1920x1080 screens with small buttons: 1024 with the grid hit 40 of 40. With the vision part on the CPU, 1280 took 19 s a picture. With it on the GPU and the prompt cache on, a picture took 0.2 s, and the first action came 0.4 to 0.6 s after the task was sent.

```toml
[ollama]
num_ctx = 8192          # context length; raise it if answers are cut short
keep_alive = "15m"      # how long the model stays loaded
think = false           # true, or a list such as ["qwen3-vl:8b"]
```

FreeFlow uses Ollama's own API rather than its OpenAI-compatible one, because only that one can set the context length. A server with a small default context would silently drop part of the prompt.

For LM Studio, llama.cpp and vLLM set the context when you load the model, at 8192 or more. To turn thinking off there, `reasoning_effort = "none"` works if the server supports it.

## The safety check

Before a risky step, a *decider* rates it. The default, `local`, is a set of rules that needs no model. `--decider structured:local` asks your local model instead: slower, and it can judge a step the rules do not know. The fixed rules (refuse, or ask first) always apply.

## Speech on this computer

Speech becomes text with ONNX Runtime on the CPU. It needs Python 3.12 or 3.13, and on Linux PortAudio for the microphone (`libportaudio2`). The app offers the download the first time you press the microphone; in a terminal:

```bash
freeflow speech-model install parakeet:v3
freeflow run --voice
```

In the app FreeFlow writes down what you say twice a second, and starts as soon as three words are certain. The rest of the sentence reaches the model at its next step, and the task cannot end before you have finished speaking. A cloud speech service is only asked at each pause.

Tell it which languages you speak, in the app's settings or with `stt_language = "pt, it, en"`. Parakeet finds the language by itself, and a short or unclear sentence in another language often came out as English words. Such a sentence, which the model itself is not sure of, is now read again after a short recorded phrase in each of your languages, and the surest reading wins: on 38 unsure test sentences the wrong words fell from 83% to 50%, in about half a second. The phrases were made with Piper voices (the French one is Siwis, CC BY 4.0). There are some for English, French, German, Spanish, Italian, Portuguese, Dutch and Polish. Words that stay a guess are not acted on: FreeFlow asks you to say it again.

| Model | Download | Notes |
|---|---|---|
| `parakeet:v3` | 670 MB | the default; 25 European languages |
| `canary:180m-flash` | 580 MB | English, French, German, Spanish |
| `whisper:small` | 250 MB | 99 languages, weaker on single words |
| `whisper:turbo` | 1.1 GB | 99 languages, slower |

Files come from Hugging Face, pinned to a revision and checked by SHA-256. `freeflow speech-model remove parakeet:v3` deletes one.

### Your own Whisper server

`--stt whisper-local` sends the audio to a Whisper server at `http://127.0.0.1:8178/v1`, such as whisper.cpp's:

```bash
whisper-server --host 127.0.0.1 --port 8178 --inference-path /v1/audio/transcriptions -l auto -m ggml-base.bin
```

Only a loopback address is accepted, and redirects and proxies are ignored. Another port: `FREEFLOW_WHISPER_LOCAL_BASE_URL`.

`--stt-language pt` (or `es`, `fr`, `de`, ...) names the language you speak. With several, the server finds it.

### The model's voice

*Read what the model says aloud*, in the app's settings (`speak = true`), has the model write in the language you choose (`speak_language = "pt-BR"`), and a voice reads it. It is quiet while the microphone is open.

**Piper** (`speak_voice = "piper"`, on Windows and on Linux x86-64) is a natural voice that runs on the CPU: the first sentence starts after about 0.7 s, the next ones after 0.15 s. The settings offer the download, or:

```bash
freeflow voice install pt-BR
```

That is the Piper program (22 MB, once) and one voice (63 MB), each pinned and checked by SHA-256. There are 17: all the languages of the settings except Japanese and Korean. Piper is a program of its own with its own licence (MIT, and GPL for the eSpeak NG inside it), and so is each voice: see its `MODEL_CARD` in [rhasspy/piper-voices](https://huggingface.co/rhasspy/piper-voices). The Hindi and Turkish ones are for non-commercial use.

**The system's voice** (`speak_voice = "system"`) also reads while Piper's is not downloaded:

- **Windows:** a language without a voice is read by another one. *Add a voice in Windows* opens the page where you add it.
- **Linux:** `speech-dispatcher` (most desktops have it) or `espeak-ng`.
- **macOS:** the menu-bar app has its own switch and voices.

## Nothing but local

```toml
# ~/.config/freeflow/config.toml
local_only = true
```

With this, or `--local-only`, anything that is not on this computer is refused with a message instead of being called.
