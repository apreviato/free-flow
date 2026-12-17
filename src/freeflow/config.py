"""Typed configuration from TOML + environment + CLI overrides.

The defaults keep everything on this computer: a local vision model, an
offline safety checker and on-device speech. Cloud providers are there when
the user names one.

Lookup order (later wins): defaults, ~/.config/freeflow/config.toml,
./freeflow.toml, environment (FREEFLOW_*), CLI flags. The
working-directory file may not set keys, endpoints or safety settings
(CWD_CONFIG_UNTRUSTED).

API keys are never stored in config. Config only names the environment
variable that holds each key, so `secret-run exec --use NAME` style injection
works without the key touching disk. A key the user saves in the app's settings
goes to vault.py instead; one in the environment wins over it.
"""

from __future__ import annotations

import ipaddress
import math
import os
import re
import sys
import tomllib
from dataclasses import dataclass, field, fields
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

# vendor -> env var names tried in order
DEFAULT_KEY_ENVS: dict[str, list[str]] = {
    "openai": ["OPENAI_API_KEY"],
    "anthropic": ["ANTHROPIC_API_KEY", "CLAUDE_API_KEY"],
    "gemini": ["GEMINI_API_KEY", "GOOGLE_API_KEY"],
    "openrouter": ["OPENROUTER_API_KEY"],
    "deepseek": ["DEEPSEEK_API_KEY"],
    "vercel": ["AI_GATEWAY_API_KEY"],
    "openai-compatible": ["OPENAI_COMPATIBLE_API_KEY"],
    "deepgram": ["DEEPGRAM_API_KEY"],
    "typesafe": ["TYPESAFE_API_KEY"],
    "dashscope": ["DASHSCOPE_API_KEY"],
    # Only for a reverse proxy in front of these servers; on their own they need none.
    "ollama": ["OLLAMA_API_KEY"],
    "lmstudio": ["LM_API_TOKEN"],
    # Bearer key of a dexter-server started with DEXTER_SERVER_KEY (optional).
    "dexter": ["FREEFLOW_DEXTER_KEY"],
}

DEFAULT_BASE_URLS: dict[str, str] = {
    "openai": "https://api.openai.com/v1",
    "anthropic": "https://api.anthropic.com/v1",
    "gemini": "https://generativelanguage.googleapis.com/v1beta",
    "openrouter": "https://openrouter.ai/api/v1",
    "deepseek": "https://api.deepseek.com",
    "vercel": "https://ai-gateway.vercel.sh/v1",
    # 127.0.0.1, not localhost: Windows tries ::1 first and waits for it.
    "ollama": "http://127.0.0.1:11434/v1",
    "lmstudio": "http://127.0.0.1:1234/v1",
    "llamacpp": "http://127.0.0.1:8080/v1",
    "vllm": "http://127.0.0.1:8000/v1",
    "openai-compatible": "http://127.0.0.1:8000/v1",
    # Local Whisper server for speech-to-text (docs/local-models.md). Loopback only:
    # audio/stt.py refuses any other host.
    "whisper-local": "http://127.0.0.1:8178/v1",
}

FREEFLOW_ENVS = {
    "FREEFLOW_POINTER": "pointer",
    "FREEFLOW_DEXTER_URL": "dexter_url",
    "FREEFLOW_POINTER_GUARD_BOX": "pointer_guard_box",
    "FREEFLOW_DEXTER_ALLOW_CLEARTEXT": "dexter_allow_cleartext",
}

CWD_CONFIG = Path("freeflow.toml")
CONFIG_PATHS = [
    Path.home() / ".config" / "freeflow" / "config.toml",
    CWD_CONFIG,
]
# A config file in the working directory can ride along with a cloned repo.
# It may not reroute API traffic, screen frames or voice (provider, stt,
# live_provider, grounder, decider), pick which env vars are
# read as keys, weaken the safety check, or choose a program to run (codex_bin).
# The user config and an explicit --config path keep full trust; environment
# variables still apply.
CWD_CONFIG_UNTRUSTED = frozenset(
    {
        "base_urls",
        "providers",
        "keys",
        "key_envs",
        "decider",
        # Which other providers and deciders an MCP caller or a client may
        # pick (safety/egress.py).
        "allowed_providers",
        "allowed_deciders",
        "risk_check",
        "risk_threshold",
        "risk_timeout_s",
        "risk_fast_path",
        "confirmations",
        "never_ask",
        "drive_allowed",
        "local_only",
        "pointer",
        "dexter_url",
        "dexter_allow_cleartext",
        "codex_bin",
        # Where the screen and the voice go: a cloned repo must not pick
        # another company than the one the user chose.
        "provider",
        "stt",
        "stt_early",
        # Live mode streams screen frames and the microphone to live_provider,
        # and sends screen crops to the grounder.
        "live_provider",
        "grounder",
        # Session logs and run records: a cloned repo must not turn logging on
        # or point it into a folder it controls, where it could be committed.
        "data_dir",
        "runs_dir",
        "log_sessions",
        # Which display is captured, and the frame guard's allowed box.
        "display",
        "pointer_guard_box",
        # Per-app notes go into the planner prompt: a user who turned them off
        # keeps them off whatever a cloned repo says.
        "app_notes",
        # Sent as-is to OpenAI-compatible servers: on a paid endpoint a higher
        # effort bills more reasoning tokens, so a cloned repo may not raise it.
        "reasoning_effort",
    }
)


def _is_loopback(host: str | None) -> bool:
    if not host:
        return False
    # "[::1]" as written in a URL, "localhost." as a fully qualified name.
    name = host.strip("[]").lower().rstrip(".")
    if name == "localhost":
        return True
    try:
        ip = ipaddress.ip_address(name)
    except ValueError:
        return False  # any other name may resolve off this computer
    # ::ffff:127.0.0.1 is 127.0.0.1 (Python 3.11's is_loopback says no).
    if isinstance(ip, ipaddress.IPv6Address) and ip.ipv4_mapped is not None:
        ip = ip.ipv4_mapped
    return ip.is_loopback


def ws_proxy(url: str) -> bool | None:
    """`proxy=` for websockets' connect: None (direct) for a loopback host, so
    a local server never sends its key and frames through a proxy (as the
    httpx clients and dexter do); True (the system proxy) otherwise."""
    return None if _is_loopback(urlsplit(url).hostname) else True


def check_base_url(vendor: str, url: str) -> None:
    """Raise ValueError for a provider URL that would leak keys or screenshots.

    Keys and frames go to this URL. Credentials in the URL end up in logs, and
    cleartext http to another host sends both over the network unencrypted.
    The error never echoes the URL, which may hold a credential.
    """
    try:
        parts = urlsplit(url)
        host = parts.hostname
        _ = parts.port  # raises on a malformed port
    except ValueError:
        raise ValueError(f"base URL for {vendor!r} is not a valid URL") from None
    if parts.username is not None or parts.password is not None or "@" in parts.netloc:
        raise ValueError(f"base URL for {vendor!r} must not contain credentials")
    if parts.scheme not in ("http", "https") or not host:
        raise ValueError(f"base URL for {vendor!r} must be an http:// or https:// URL")
    cleartext_ok = os.environ.get("FREEFLOW_ALLOW_CLEARTEXT_BASE_URL") == "1"
    if parts.scheme == "http" and not _is_loopback(host) and not cleartext_ok:
        raise ValueError(
            f"base URL for {vendor!r} uses cleartext http:// to {host!r}, which would send keys and screenshots "
            "unencrypted; use https://, an SSH tunnel to a local port, or set FREEFLOW_ALLOW_CLEARTEXT_BASE_URL=1"
        )


# Turn limits when the user has not set max_turns. Drive tasks often need
# more than six turns: 4 of 14 real Drive runs stopped at 6 before finishing.
# The repeat detector and Esc twice still stop a run that goes nowhere.
DEFAULT_MAX_TURNS = 6
DRIVE_MAX_TURNS = 10
# A model on this computer costs nothing per turn, and small ones take smaller
# steps. max_seconds ends a long run as well.
LOCAL_DRIVE_MAX_TURNS = 30


SPEAK_VOICES = ("piper", "system")


@dataclass
class Config:
    # "local": the best vision model on this computer (local_models.py).
    # "local:<model>" names one; "ollama:...", "lmstudio:...", "llamacpp:...",
    # "vllm:..." pick the server; "openai:...", "anthropic:...", ... the cloud.
    provider: str = "local"
    decider: str = "local"  # offline rules; "structured:local" asks the local model
    # True: refuse every provider, decider, speech-to-text, Live provider and
    # pointer that is not on this computer, whoever picked it.
    local_only: bool = False
    dry_run: bool = True

    # capture
    # The long edge of a screenshot in pixels; 0 picks one for the model
    # (frame_edge).
    max_edge: int = 0
    fps: float = 4.0
    jpeg_quality: int = 70
    change_threshold: float = 1.5  # mean abs diff (0..255) on a small gray thumbnail
    heartbeat_s: float = 2.0  # keep a frame at least this often even if unchanged
    ring_size: int = 8
    display: int = 0  # 0 = display under the cursor, else CGDirectDisplayID index (1-based)
    exclude_bundle_ids: list[str] = field(default_factory=list)

    # brain
    # 0: the mode's default, DRIVE_MAX_TURNS in Drive (and a live terminal
    # run), DEFAULT_MAX_TURNS otherwise. Any other value, from the config
    # file, FREEFLOW_MAX_TURNS or --max-turns, is used in every mode.
    max_turns: int = 0
    max_seconds: float = 300.0  # a local model may first load from disk and answers slower
    max_tokens: int = 600
    frames_per_turn: int = 1
    app_response_timeout_s: float = 1.5
    coordinate_space: str = "auto"  # how the planner writes X Y: auto (per provider) | pixels | norm1000

    # safety
    risk_threshold: float = 0.6  # normalized 0..1; at or above needs confirmation
    risk_timeout_s: float = 2.5
    risk_check: str = "mutating"  # "mutating" | "off"
    # First tier of the risk check: `press #N` on, or `type #N` of one plain
    # line into, an ordinary named text field of the accessibility table
    # skips the decider call; pixel lines never do.
    # False: every mutating command waits for the decider.
    risk_fast_path: bool = True
    # Ask before irreversible, high-risk actions (send, delete, pay,
    # credentials). False: never ask; deny rules still apply. Only the app
    # that started this brain can turn it off per session (session.create
    # `confirmations: false`); other clients can only turn it on.
    confirmations: bool = True
    # With confirmations off, not even before a window or an app is closed, and
    # no model is asked how risky a step is. `serve --no-confirm` sets both: the
    # desktop app's user pressed Do it. Deny rules still apply.
    never_ask: bool = False
    # Providers and deciders an MCP caller (freeflow_run_task) or the client's
    # live.start may choose besides `provider`, `decider` and `live_provider`
    # (safety/egress.py). Local ones are always allowed. An entry without a
    # model ("openrouter") allows any model of that vendor.
    allowed_providers: list[str] = field(default_factory=list)
    allowed_deciders: list[str] = field(default_factory=list)
    # Drive mode (real mouse and keyboard) for clients other than the app
    # that started this brain. Off: their drive_consent is ignored. The app
    # that started the brain sets it per session (public #958).
    drive_allowed: bool = False

    # pointer lane: the planner writes `point "Click the Apply button"` and a
    # pointer model does the mouse work. Off unless set. FREEFLOW_POINTER and
    # FREEFLOW_DEXTER_URL set these from the environment.
    pointer: str = ""  # "" | "dexter" | "dexter:ws://host:port/ws"
    dexter_url: str = ""
    pointer_max_seconds: float = 20.0
    # When the screen does not show the effect, Dexter presses again. Cap it.
    pointer_max_presses: int = 2
    # "x0,y0,x1,y1" in frame pixels (with a target app the frame is the app
    # crop, so these are crop-relative): refuse any frame lit outside this box
    # (privacy.check). For benches and tests against one fixture app.
    pointer_guard_box: str = ""
    # ws:// to a host that is not this computer is refused unless this is set.
    dexter_allow_cleartext: bool = False

    # voice
    # On-device by default (`freeflow speech-model install`). "whisper-local"
    # is your own Whisper server; "openai:gpt-4o-mini-transcribe" a cloud one.
    stt: str = "parakeet:v3"
    # Spoken language as an ISO 639-1 code ("es", "fr", "pt-BR" -> "pt"), or
    # several ("pt, it, en"); "" = detect. Sent to the transcription call and
    # named in the planner prompt.
    stt_language: str = ""
    # The desktop app reads the model's words aloud, in this language ("pt-BR",
    # "en-US"...; "" = the one above, else the computer's). See spoken.py.
    speak: bool = False
    speak_language: str = ""
    # "piper": a natural voice that runs on this computer (audio/piper.py),
    # once it is downloaded; "system": the voice the system has.
    speak_voice: str = "piper"
    partial_every_s: float = 1.0
    # Start transcribing in the pause before push to talk is released (or the
    # VAD closes an utterance), so the transcript is ready sooner
    # (audio/early.py). "auto": only when speech-to-text stays on this
    # computer; "on": any vendor (a cloud service may be called twice); "off".
    stt_early: str = "auto"

    # live mode (docs/reference.md: Live voice)
    # A realtime cloud model, so off unless set: "gemini-live:gemini-4-live".
    live_provider: str = ""
    # Finds a target on the frame when the accessibility tree has no match:
    # any provider, e.g. "local" or "gemini-computer-use:gemini-3.5-flash-lite".
    # "" = accessibility tree only.
    grounder: str = ""
    live_silence_ms: int = 300  # end-of-speech silence before the live model answers

    # ChatGPT plan (provider "chatgpt:"): runs the user's own Codex CLI. Off
    # unless that provider is picked. "" = find a trusted `codex` in the usual
    # install folders, then absolute PATH folders; else an absolute path. Never
    # installed or downloaded by FreeFlow, and never set by ./freeflow.toml.
    codex_bin: str = ""
    codex_effort: str = "low"  # reasoning effort per planner turn; "" = the model's default

    # Ollama: thinking is off by default so thinking models
    # answer with command lines fast. [ollama] think = true keeps it on for
    # every model; think = ["qwen3-vl:8b"] keeps it on for those models only.
    # num_ctx = 8192: context length per request; the screenshot, the prompt and
    # the element list must fit. keep_alive = "15m": how long it stays loaded.
    ollama: dict[str, Any] = field(default_factory=dict)
    # OpenAI-compatible servers (openai-compatible, lmstudio, llamacpp, vllm):
    # sent as `reasoning_effort` when set, e.g.
    # "none" to turn thinking off on a server that thinks by default. "" =
    # not sent. OpenRouter, DeepSeek and Vercel never send it.
    reasoning_effort: str = ""

    # storage
    runs_dir: str = "runs"
    # Off by default. On: one local JSONL log per run or app session in runs_dir.
    # It holds the typed text, so treat the folder as private. --runs-dir turns it on.
    log_sessions: bool = False
    data_dir: str = str(Path.home() / ".freeflow")
    # Per-app notes (data_dir/app-notes.json, `freeflow notes`): sent to the
    # model only for the app they are written for. False: never sent. A
    # client can turn them off per session (session.create `app_notes: false`).
    app_notes: bool = True

    key_envs: dict[str, list[str]] = field(default_factory=lambda: {k: list(v) for k, v in DEFAULT_KEY_ENVS.items()})
    base_urls: dict[str, str] = field(default_factory=lambda: dict(DEFAULT_BASE_URLS))
    # Services the user added, name -> {base_url, api, label, key_env}:
    #   [providers.groq]
    #   base_url = "https://api.groq.com/openai/v1"
    #   api = "chat"   # chat | responses | anthropic: the API it speaks
    # `provider = "groq:<model>"` then uses it.
    providers: dict[str, dict[str, str]] = field(default_factory=dict)

    # ---- secrets (never in config: from the environment, else the vault) ----
    def api_key(self, vendor: str) -> str | None:
        for name in self.key_envs.get(vendor, []):
            value = os.environ.get(name)
            if value:
                return value
        from . import vault

        return vault.key(vendor)

    def api_key_source(self, vendor: str) -> str | None:
        """Name of the env var that supplies the key, or "the saved keys"
        (never the value)."""
        for name in self.key_envs.get(vendor, []):
            if os.environ.get(name):
                return name
        return "the saved keys" if self.api_key(vendor) else None

    def base_url(self, vendor: str) -> str:
        url = self.base_url_unchecked(vendor)
        if url:
            check_base_url(vendor, url)
        return url

    def base_url_unchecked(self, vendor: str) -> str:
        """The configured URL before check_base_url. Only for callers with a
        stricter check of their own (whisper-local: loopback only, in
        audio/stt.loopback_url)."""
        env = os.environ.get(f"FREEFLOW_{vendor.upper().replace('-', '_')}_BASE_URL")
        added = self.providers.get(vendor, {}).get("base_url")
        return (env or added or self.base_urls.get(vendor) or "").rstrip("/")

    def ollama_think(self, model: str) -> bool:
        """True when config keeps Ollama thinking on for `model`."""
        think = self.ollama.get("think", False)
        if isinstance(think, list):
            return model in think
        return think is True

    def set_key_env(self, vendor: str, env_name: str) -> None:
        from .redact import remember_env

        remember_env(env_name)  # its value is scrubbed from provider errors
        envs = self.key_envs.setdefault(vendor, [])
        if env_name in envs:
            envs.remove(env_name)
        envs.insert(0, env_name)

    def frame_edge(self) -> int:
        """The long edge screenshots have. A local model reads 1024 px fast, and
        Qwen points wrong on larger ones (docs/local-models.md); a cloud
        model is as quick with more."""
        from .safety.egress import is_local

        return self.max_edge or (1024 if is_local("provider", self.provider, self) else 1280)

    def turns_for(self, mode: str) -> int:
        """The turn limit for a run in `mode` (dry-run, background, drive,
        guide). The user's own max_turns wins; otherwise Drive gets more
        turns than the other modes, and most with a local model."""
        from .safety.egress import is_local

        if self.max_turns > 0:
            return self.max_turns
        if mode != "drive":
            return DEFAULT_MAX_TURNS
        return LOCAL_DRIVE_MAX_TURNS if is_local("provider", self.provider, self) else DRIVE_MAX_TURNS

    def public_dict(self) -> dict[str, Any]:
        """Config for logs. Contains env var names only, never values."""
        return {f.name: getattr(self, f.name) for f in fields(self)}


def _checked(key: str, current: Any, value: Any) -> Any:
    """Validate one TOML value against the field it sets.

    tomllib keeps strings, numbers and booleans apart, so without this a
    quoted number is stored as a str and only crashes where it is used
    (range(max_turns + 1), deque(maxlen=...), asyncio.timeout(...),
    risk >= threshold). Ints are allowed for float fields: TOML users write
    fps = 4, not 4.0.
    """
    if isinstance(current, bool):
        expected, ok = "a boolean", isinstance(value, bool)
    elif isinstance(current, int):
        expected, ok = "an integer", isinstance(value, int) and not isinstance(value, bool)
    elif isinstance(current, float):
        expected, ok = "a number", isinstance(value, (int, float)) and not isinstance(value, bool)
        if ok:
            value = float(value)
    elif isinstance(current, str):
        expected, ok = "a string", isinstance(value, str)
    elif isinstance(current, list):
        expected, ok = (
            "a list of strings",
            isinstance(value, list) and all(isinstance(item, str) for item in value),
        )
    elif isinstance(current, dict):
        expected, ok = "a table", isinstance(value, dict)
    else:
        return value
    if not ok:
        raise ValueError(f"config {key!r} must be {expected}, got {value!r}")
    return value


def _checked_ollama(value: Any) -> dict[str, Any]:
    """[ollama] table: think = true | false | ["model", ...], num_ctx, keep_alive."""
    if not isinstance(value, dict):
        raise ValueError(f"config 'ollama' must be a table, got {value!r}")
    think = value.get("think", False)
    if not (isinstance(think, bool) or (isinstance(think, list) and all(isinstance(m, str) for m in think))):
        raise ValueError(f"config 'ollama.think' must be true, false or a list of model names, got {think!r}")
    num_ctx = value.get("num_ctx", 8192)
    if isinstance(num_ctx, bool) or not isinstance(num_ctx, int) or not 2048 <= num_ctx <= 1 << 20:
        raise ValueError(f"config 'ollama.num_ctx' must be a whole number of at least 2048, got {num_ctx!r}")
    if not isinstance(value.get("keep_alive", ""), str):
        raise ValueError(f"config 'ollama.keep_alive' must be a string such as \"15m\", got {value['keep_alive']!r}")
    unknown = sorted(set(value) - {"think", "num_ctx", "keep_alive"})
    if unknown:
        raise ValueError(f"config 'ollama' has unknown keys: {', '.join(unknown)}")
    return dict(value)


PROVIDER_NAME = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")
PROVIDER_APIS = ("chat", "responses", "anthropic")


def checked_provider(name: str, value: Any) -> dict[str, str]:
    """One [providers.<name>] table, or ValueError."""
    from .providers import VENDORS

    if not PROVIDER_NAME.fullmatch(name):
        raise ValueError(f"provider name {name!r} must be short, with only a-z, 0-9 and -")
    if name in VENDORS or name in DEFAULT_KEY_ENVS:
        raise ValueError(f"provider name {name!r} is built in; choose another one")
    if not isinstance(value, dict) or not all(isinstance(v, str) for v in value.values()):
        raise ValueError(f"config 'providers.{name}' must be a table of strings")
    if unknown := sorted(set(value) - {"base_url", "api", "label", "key_env"}):
        raise ValueError(f"config 'providers.{name}' has unknown keys: {', '.join(unknown)}")
    check_base_url(name, value.get("base_url", ""))
    entry = {"api": "chat", **value}
    if entry["api"] not in PROVIDER_APIS:
        raise ValueError(f"config 'providers.{name}.api' is one of {', '.join(PROVIDER_APIS)}, not {entry['api']!r}")
    return entry


def _apply(cfg: Config, data: dict[str, Any]) -> None:
    names = {f.name for f in fields(cfg)}
    for key, value in data.items():
        key = key.replace("-", "_")
        if key in ("keys", "base_urls"):
            if not isinstance(value, dict) or not all(isinstance(item, str) for item in value.values()):
                raise ValueError(f"config {key!r} must be a table of strings")
            if key == "keys":
                for vendor, env_name in value.items():
                    cfg.set_key_env(vendor, env_name)
            else:
                cfg.base_urls.update(value)
        elif key == "providers":
            if not isinstance(value, dict):
                raise ValueError(f"config 'providers' must be a table, got {value!r}")
            for name, table in value.items():
                cfg.providers[name] = entry = checked_provider(name, table)
                if entry.get("key_env"):
                    cfg.set_key_env(name, entry["key_env"])
        elif key == "ollama":
            cfg.ollama.update(_checked_ollama(value))
        elif key in names:
            setattr(cfg, key, _checked(key, getattr(cfg, key), value))


def _coerce(current: Any, raw: str, env: str = "") -> Any:
    if isinstance(current, bool):
        return raw.lower() in {"1", "true", "yes", "on"}
    if isinstance(current, int):
        try:
            return int(raw)
        except ValueError:
            name = env or "value"
            raise ConfigError(f"{name} must be an integer, got {raw!r}") from None
    if isinstance(current, float):
        try:
            value = float(raw)
        except ValueError:
            name = env or "value"
            raise ConfigError(f"{name} must be a number, got {raw!r}") from None
        if not math.isfinite(value):
            name = env or "value"
            raise ConfigError(f"{name} must be a finite number, got {raw!r}")
        return value
    if isinstance(current, list):
        # "com.one, com.two" is the way people write a list. A leftover space
        # would be part of the id, so it would never match the real bundle id.
        return [p.strip() for p in raw.split(",") if p.strip()]
    return raw


class ConfigError(ValueError):
    """A config file could not be opened or parsed."""


def _untrusted(data: dict[str, Any]) -> dict[str, Any]:
    """Drop keys a working-directory config may not set, and say which."""
    dropped = [k for k in data if str(k).replace("-", "_") in CWD_CONFIG_UNTRUSTED]
    if dropped:
        print(
            f"warning: ignoring {', '.join(dropped)} from ./freeflow.toml (a working-directory "
            "config may not change keys, endpoints or safety checks; use the user config or --config)",
            file=sys.stderr,
            flush=True,
        )
    return {k: v for k, v in data.items() if k not in dropped}


def _only_adds_exclusions(cfg: Config, data: dict[str, Any]) -> dict[str, Any]:
    """A working-directory config may hide more apps from capture, never fewer:
    its exclude_bundle_ids joins the trusted list instead of replacing it (an
    empty list would otherwise show a password manager in frames again)."""
    out = {}
    for key, value in data.items():
        if str(key).replace("-", "_") == "exclude_bundle_ids":
            trusted = cfg.exclude_bundle_ids
            more = _checked("exclude_bundle_ids", trusted, value)
            value = trusted + [b for b in more if b not in trusted]
        out[key] = value
    return out


def load_config(path: str | Path | None = None, overrides: dict[str, Any] | None = None) -> Config:
    cfg = Config()
    paths = [Path(path).expanduser()] if path is not None else CONFIG_PATHS
    for p in paths:
        if path is None and not p.is_file():
            continue
        try:
            # Windows PowerShell 5.1 writes a leading BOM with -Encoding UTF8.
            data = tomllib.loads(p.read_bytes().decode("utf-8-sig"))
            if path is None and p == CWD_CONFIG:
                data = _only_adds_exclusions(cfg, _untrusted(data))
            _apply(cfg, data)
        except (OSError, ValueError) as exc:
            detail = exc.strerror if isinstance(exc, OSError) else str(exc)
            raise ConfigError(f"cannot read config {p}: {detail}") from exc
    for f in fields(cfg):
        env = f"FREEFLOW_{f.name.upper()}"
        raw = os.environ.get(env)
        if raw is not None and not isinstance(getattr(cfg, f.name), dict):
            setattr(cfg, f.name, _coerce(getattr(cfg, f.name), raw, env))
    for env, name in FREEFLOW_ENVS.items():
        if os.environ.get(env):
            setattr(cfg, name, _coerce(getattr(cfg, name), os.environ[env], env))
    if overrides:
        _apply(cfg, {k: v for k, v in overrides.items() if v is not None})
    # Path("") is the current directory. Only store notes, tasks or logs
    # there if the user chose it explicitly (e.g. ".").
    if not cfg.data_dir.strip():
        raise ConfigError("data_dir cannot be blank (check FREEFLOW_DATA_DIR or the config file)")
    if not cfg.runs_dir.strip():
        raise ConfigError("runs_dir cannot be blank (check --runs-dir, FREEFLOW_RUNS_DIR or the config file)")
    # A zero-length deque silently drops every frame. A turn needs at least one.
    if not 1 <= cfg.ring_size <= sys.maxsize:
        raise ConfigError(
            f"ring_size must be between 1 and {sys.maxsize} (check FREEFLOW_RING_SIZE or the config file)"
        )
    if cfg.max_turns < 0:
        raise ConfigError(
            "max_turns must be 0 (the mode's default) or more "
            "(check --max-turns, FREEFLOW_MAX_TURNS or the config file)"
        )
    if cfg.frames_per_turn < 1:
        raise ConfigError("frames_per_turn must be at least 1 (check FREEFLOW_FRAMES_PER_TURN or the config file)")
    early = str(cfg.stt_early or "auto").strip().lower()
    if early not in ("auto", "on", "off"):
        raise ConfigError(
            f"stt_early must be auto, on or off, not {cfg.stt_early!r} (check FREEFLOW_STT_EARLY or the config file)"
        )
    cfg.stt_early = early
    if cfg.speak_voice not in SPEAK_VOICES:
        raise ConfigError(f"speak_voice is one of {', '.join(SPEAK_VOICES)}, not {cfg.speak_voice!r}")
    if cfg.speak_language:
        from . import spoken

        if not (code := spoken.known(cfg.speak_language)):
            raise ConfigError(f"speak_language is one of {', '.join(spoken.LANGUAGES)}, not {cfg.speak_language!r}")
        cfg.speak_language = code
    return cfg


def split_spec(spec: str) -> tuple[str, str]:
    """ "openrouter:google/gemini-2.5-flash" -> ("openrouter", "google/gemini-2.5-flash")."""
    vendor, sep, rest = spec.partition(":")
    if not sep:
        return vendor.strip().lower(), ""
    return vendor.strip().lower(), rest.strip()
