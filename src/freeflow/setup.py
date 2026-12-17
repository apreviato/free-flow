"""`freeflow setup`: from a fresh install to a model that answers.

Finds the local model servers, offers to download a vision model that fits
this computer (through Ollama, only after a yes), offers the on-device speech
model, checks that the model really sees an image, and saves the choice in the
user's config file. Nothing is installed or downloaded without asking.
"""

from __future__ import annotations

import asyncio
import io
import json
import os
import re
import shutil
import subprocess
import sys
import time
import tomllib
from pathlib import Path
from typing import Any

import httpx

from . import local_models
from .config import CONFIG_PATHS, Config, split_spec
from .local_models import SERVERS, LocalModel, server_root
from .providers._http import LOCAL_TIMEOUT

# (GPU memory needed in GB, Ollama model, download size). The model, its vision
# part and an 8k context have to fit, or Ollama runs part of it on the CPU.
RECOMMENDED = (
    (24.0, "qwen3-vl:30b", "20 GB"),
    (10.0, "qwen3-vl:8b", "6.1 GB"),
    (5.0, "qwen3-vl:4b", "3.3 GB"),
    (0.0, "qwen3-vl:2b", "1.9 GB"),
)
INSTALL_OLLAMA = {
    "win32": "winget install Ollama.Ollama",
    "linux": "see https://ollama.com/download/linux",
    "darwin": "brew install ollama",
}
SPEECH_MODEL = "parakeet:v3"


def gpu_memory_gb() -> float | None:
    """Memory of the biggest NVIDIA GPU, or the shared memory of an Apple
    Silicon Mac that a model can use; None when unknown."""
    if sys.platform == "darwin":
        try:
            out = subprocess.run(["/usr/sbin/sysctl", "-n", "hw.memsize"], capture_output=True, text=True, timeout=5)
            return int(out.stdout) / 1e9 * 0.7
        except (OSError, ValueError, subprocess.SubprocessError):
            return None
    exe = shutil.which("nvidia-smi")
    if not exe:
        return None
    try:
        out = subprocess.run(
            [exe, "--query-gpu=memory.total", "--format=csv,noheader,nounits"],
            capture_output=True,
            text=True,
            timeout=10,
        )
        return max(float(line) for line in out.stdout.split()) / 1024
    except (OSError, ValueError, subprocess.SubprocessError):
        return None


def recommend(memory_gb: float | None) -> tuple[str, str]:
    """(Ollama model, download size) for this much GPU memory."""
    for need, model, size in RECOMMENDED:
        if (memory_gb or 0.0) >= need:
            return model, size
    raise AssertionError("the last entry needs 0 GB")


def _toml(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False)


def _text(path: Path) -> str:
    return path.read_text(encoding="utf-8-sig") if path.is_file() else ""


def save_table(path: Path, table: str, name: str, entry: dict[str, str] | None) -> None:
    """Set, or with None remove, `[table.name]` in the user's TOML file; the
    rest is kept. Raises ValueError when the file writes that table in a way
    this cannot change."""
    lines, inside = [], False
    for line in _text(path).splitlines():
        if line.lstrip().startswith("["):
            inside = line.split("#")[0].strip() == f"[{table}.{name}]"
        if not inside:
            lines.append(line)
    text = "\n".join(lines).rstrip("\n") + "\n"
    if entry is not None:
        text += f"\n[{table}.{name}]\n" + "".join(f"{k} = {_toml(v)}\n" for k, v in entry.items())
    try:
        kept = tomllib.loads(text).get(table, {}).get(name) == entry
    except tomllib.TOMLDecodeError:
        kept = False
    if not kept:
        raise ValueError(f"change [{table}.{name}] by hand in {path}")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text.lstrip("\n"), encoding="utf-8", newline="\n")


def save_setting(path: Path, key: str, value: Any) -> None:
    """Set one top-level value in the user's TOML file; the rest is kept."""
    line = f"{key} = {_toml(value)}"
    text = _text(path)
    table = re.search(r"^\s*\[", text, re.M)
    head, rest = (text[: table.start()], text[table.start() :]) if table else (text, "")
    if re.search(rf"^{key}\s*=", head, re.M):
        head = re.sub(rf"^{key}\s*=.*$", lambda _: line, head, count=1, flags=re.M)
    else:
        head = f"{line}\n{head}"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(head + rest, encoding="utf-8", newline="\n")


def ask(question: str, *, yes: bool) -> bool:
    """A yes/no question; no terminal counts as no."""
    if yes:
        print(f"{question} [Y/n] y (--yes)")
        return True
    try:
        return input(f"{question} [Y/n] ").strip().lower() in ("", "y", "yes", "s", "sim")
    except EOFError:
        print("no (no terminal to answer in; use --yes)")
        return False


def pull(root: str, model: str, transport: httpx.BaseTransport | None = None) -> None:
    """Download a model with Ollama and show the progress. Raises RuntimeError."""
    shown = -1
    with httpx.Client(timeout=LOCAL_TIMEOUT, trust_env=False, transport=transport) as c:
        with c.stream("POST", f"{root}/api/pull", json={"model": model}) as r:
            if r.status_code != 200:
                raise RuntimeError(f"Ollama answered HTTP {r.status_code}")
            for line in r.iter_lines():
                if not line.strip():
                    continue
                ev = json.loads(line)
                if "error" in ev:
                    raise RuntimeError(str(ev["error"])[:200])
                total, done = ev.get("total") or 0, ev.get("completed") or 0
                percent = int(done * 100 / total) if total else -1
                if total and percent // 5 != shown // 5:
                    shown = percent
                    print(f"  {percent:3d}% of {total / 1e9:.1f} GB", flush=True)
    print("  done")


async def see_test(spec: str, cfg: Config) -> tuple[bool, str]:
    """Show the model a red picture and ask its color: proves that it loads,
    answers and sees. Returns (worked, what happened)."""
    from PIL import Image

    from .providers import get_provider
    from .providers._http import aclose_all
    from .providers.base import Frame, Message

    buf = io.BytesIO()
    Image.new("RGB", (320, 200), (220, 20, 20)).save(buf, format="JPEG")
    frame = Frame(buf.getvalue(), 320, 200, 0.0)
    start, text = time.perf_counter(), ""
    try:
        stream = get_provider(spec, cfg).stream(
            [Message("user", "What color is this picture? Answer with one word.")], images=[frame], max_tokens=20
        )
        async for part in stream:
            text += part
    except Exception as exc:
        return False, f"{type(exc).__name__}: {str(exc)[:300]}"
    finally:
        await aclose_all()
    took = time.perf_counter() - start
    if "red" in text.lower():
        return True, f"it sees images and answered in {took:.1f} s (loading included)"
    return False, f"it answered {text.strip()[:60]!r} to a red picture, so it may not see images"


def _find_or_get_model(cfg: Config, *, yes: bool) -> LocalModel | None:
    states = local_models.discover(cfg)
    for s in states:
        label = SERVERS[s.vendor].label
        print(f"  {label:<10} " + (f"running, {len(s.models)} models" if s.up else s.problem))
    found = local_models.vision_models(states)
    if found:
        print("\nModels here that can see the screen (best first):")
        for m in found:
            print(f"  {m.spec}")
        return found[0]
    memory = gpu_memory_gb()
    model, size = recommend(memory)
    ollama = next(s for s in states if s.vendor == "ollama")
    if not ollama.up:
        print("\nNo local vision model is running. The shortest way is Ollama:")
        if not shutil.which("ollama"):
            print(f"  1. Install it: {INSTALL_OLLAMA.get(sys.platform, SERVERS['ollama'].home)}")
            print("  2. Start it, then run: freeflow setup")
        else:
            print(f"  Start it: {SERVERS['ollama'].start}, then run: freeflow setup")
        print("LM Studio, llama.cpp and vLLM work too: load a vision model there and run setup again.")
        print("Or use a cloud model: freeflow setup --provider openrouter:google/gemini-3.1-flash-lite")
        return None
    fits = f"for {memory:.0f} GB of GPU memory" if memory else "because no NVIDIA GPU was found"
    print(f"\nOllama has no model that can see images. Suggested {fits}: {model} ({size} download).")
    if not ask(f"Download {model} now?", yes=yes):
        print(f"Skipped. Get one yourself with: ollama pull {model}")
        return None
    try:
        pull(server_root(ollama.url), model)
    except (RuntimeError, httpx.HTTPError, ValueError) as exc:
        print(f"The download failed: {exc}")
        return None
    local_models.forget()
    return LocalModel("ollama", model, True)


def _speech(yes: bool) -> None:
    from .audio import local_speech

    print("\nVoice")
    if local_speech.problem(SPEECH_MODEL) is None:
        print(f"  {SPEECH_MODEL} is ready; your voice stays on this computer.")
        return
    if not local_speech.python_supported() or not local_speech.runtime_available():
        print(f"  Off: {local_speech.problem(SPEECH_MODEL)}")
        return
    if not ask(f"  Download the on-device speech model {SPEECH_MODEL} (about 670 MB)?", yes=yes):
        print(f"  Skipped. Later: freeflow speech-model install {SPEECH_MODEL}")
        return
    try:
        local_speech.install(SPEECH_MODEL)
        print("  done")
    except local_speech.LocalSpeechError as exc:
        print(f"  The download failed: {exc}")


def run(cfg: Config, *, provider: str = "", yes: bool = False, speech: bool = True, path: Path | None = None) -> int:
    path = path or CONFIG_PATHS[0]
    print("FreeFlow setup\n")
    if provider and split_spec(provider)[0] != "local":
        from .cli import needed_key

        spec = provider
        key = needed_key(cfg, spec)
        if key and not cfg.api_key(key):
            env = (cfg.key_envs.get(key) or [key.upper() + "_API_KEY"])[0]
            print(f"{spec} needs the key {env} in your environment. Set it, then run this again.")
            return 1
    else:
        print("Local model servers:")
        wanted = split_spec(provider)[1]
        if wanted:
            try:
                model = local_models.pick(cfg, wanted)
            except local_models.NoLocalModel as exc:
                print(f"  {exc}")
                return 1
        else:
            model = _find_or_get_model(cfg, yes=yes)
        if model is None:
            return 1
        spec = model.spec
    print(f"\nTesting {spec} ...")
    ok, what = asyncio.run(see_test(spec, cfg))
    print(f"  {'ok' if ok else 'PROBLEM'}: {what}")
    if not ok:
        print("Nothing was saved. Try another model: freeflow setup --provider VENDOR:MODEL")
        return 1
    save_setting(path, "provider", spec)
    print(f"  saved as the model in {path}")
    if os.environ.get("FREEFLOW_PROVIDER"):
        print("  note: FREEFLOW_PROVIDER is set in your environment and wins over the saved model")
    if speech:
        _speech(yes)
    print('\nReady. Try a dry run, which clicks nothing: freeflow run --text "open the Downloads folder"')
    return 0
