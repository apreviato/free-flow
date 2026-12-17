"""Find the model servers running on this computer and the models they hold.

The provider spec `local` means "the best vision model that is already here":
this module asks the usual local servers (Ollama, LM Studio, llama.cpp, vLLM)
what they serve and picks one, so a fresh install works with no key and no
config file. `local:<model>` names the model and only looks up its server.

Only loopback addresses are probed, never a proxy or another host, and no
prompt, frame or key is sent: just the servers' own "list models" calls.
Ollama's cloud models (`...-cloud`) answer on the same local port but run on
ollama.com, so they never count as local.
"""

from __future__ import annotations

import re
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from typing import Any
from urllib.parse import urlsplit

import httpx

from .config import Config, _is_loopback

TIMEOUT = httpx.Timeout(2.0, connect=0.4)
CACHE_S = 30.0  # how long a successful pick is reused before the servers are asked again


@dataclass(frozen=True)
class Server:
    vendor: str
    label: str
    start: str  # how the user starts it
    home: str


SERVERS: dict[str, Server] = {
    "ollama": Server("ollama", "Ollama", "ollama serve", "https://ollama.com/download"),
    "lmstudio": Server("lmstudio", "LM Studio", "start the server in LM Studio", "https://lmstudio.ai"),
    "llamacpp": Server(
        "llamacpp",
        "llama.cpp",
        "llama-server -m <model.gguf> --mmproj <mmproj.gguf>",
        "https://github.com/ggml-org/llama.cpp",
    ),
    "vllm": Server("vllm", "vLLM", "vllm serve <model>", "https://docs.vllm.ai"),
}

# Vision model families in the order `local` prefers them: how well they read
# a screen and point at it. A name that is not here still works when its
# server says it takes images; it only ranks last.
FAMILIES = (
    r"qwen-?3[._-]?vl",
    r"ui-?tars",
    r"holo[0-9]",
    r"qwen-?(?:3\.[5-9]|[4-9])",
    r"qwen-?2[._]?5[._-]?vl",
    r"gemma-?4",
    r"glm-.*v",
    r"internvl",
    r"mistral-small|ministral|magistral|pixtral",
    r"gemma-?3",
    r"llama-?4",
    r"minicpm-?v",
    r"llama-?3\.2-vision",
    r"llava|moondream|granite.*vision|bakllava",
)
# Names that are vision models even when the server does not say (vLLM and
# other plain /v1/models servers list ids only).
VISION_NAME = re.compile(
    r"-?vl(?:$|[:\-_.])|vision|llava|ui-?tars|holo[0-9]|gemma-?[34]|pixtral|minicpm-?v|moondream|internvl", re.I
)
# Text-only sizes of families that otherwise take images.
NOT_VISION_NAME = re.compile(r"gemma-?3[:-](?:1b|270m)|embed|rerank", re.I)


@dataclass(frozen=True)
class LocalModel:
    vendor: str
    id: str
    vision: bool
    size_bytes: int = 0
    loaded: bool = False
    context: int = 0  # the longest context the model supports; 0 = unknown

    @property
    def spec(self) -> str:
        return f"{self.vendor}:{self.id}"


@dataclass(frozen=True)
class ServerState:
    vendor: str
    url: str
    up: bool
    models: tuple[LocalModel, ...] = ()
    problem: str = ""


class NoLocalModel(ValueError):
    """No local server answers, or none of them has a vision model."""


def is_cloud_model(model: str) -> bool:
    """Ollama runs these on ollama.com, through the local port."""
    return bool(re.search(r"[:-]cloud$", model.strip(), re.I))


def names_vision(model: str) -> bool:
    return bool(VISION_NAME.search(model)) and not NOT_VISION_NAME.search(model)


def rank(m: LocalModel) -> tuple:
    """Sort key: the best family first, then a model already in memory, then
    the smaller one (a model that does not fit the GPU is very slow)."""
    name = m.id.lower()
    family = next((i for i, rx in enumerate(FAMILIES) if re.search(rx, name)), len(FAMILIES))
    return family, not m.loaded, m.size_bytes, m.id


def server_root(url: str) -> str:
    """`http://127.0.0.1:11434/v1` -> `http://127.0.0.1:11434`."""
    return url.rstrip("/").removesuffix("/v1")


def _json(c: httpx.Client, method: str, url: str, **kw: Any) -> Any:
    """Parsed JSON of a 200 reply, else None. Connection errors propagate."""
    r = c.request(method, url, **kw)
    if r.status_code != 200:
        return None
    try:
        return r.json()
    except ValueError:
        return None


def _items(data: Any, key: str) -> list[dict]:
    rows = data.get(key) if isinstance(data, dict) else None
    return [r for r in rows if isinstance(r, dict)] if isinstance(rows, list) else []


def _ollama(c: httpx.Client, root: str) -> list[LocalModel] | None:
    tags = _json(c, "GET", f"{root}/api/tags")
    if not isinstance(tags, dict) or "models" not in tags:
        return None
    loaded = {str(m.get("name")) for m in _items(_json(c, "GET", f"{root}/api/ps"), "models")}
    out = []
    for row in _items(tags, "models"):
        name = str(row.get("name") or row.get("model") or "")
        if not name or is_cloud_model(name) or row.get("remote_host") or row.get("remote_model"):
            continue
        info = _json(c, "POST", f"{root}/api/show", json={"model": name})
        info = info if isinstance(info, dict) else {}
        caps = info.get("capabilities")
        vision = "vision" in caps if isinstance(caps, list) else names_vision(name)
        facts = info.get("model_info") if isinstance(info.get("model_info"), dict) else {}
        context = next((v for k, v in facts.items() if k.endswith(".context_length") and isinstance(v, int)), 0)
        size = row.get("size")
        out.append(LocalModel("ollama", name, vision, size if isinstance(size, int) else 0, name in loaded, context))
    return out


def _lmstudio(c: httpx.Client, root: str) -> list[LocalModel] | None:
    data = _json(c, "GET", f"{root}/api/v0/models")
    if not isinstance(data, dict) or "data" not in data:
        return _openai_list(c, root, "lmstudio")
    out = []
    for row in _items(data, "data"):
        name, kind = str(row.get("id") or ""), row.get("type")
        if not name or kind == "embeddings":
            continue
        context = row.get("max_context_length")
        out.append(
            LocalModel(
                "lmstudio",
                name,
                kind == "vlm",
                loaded=row.get("state") == "loaded",
                context=context if isinstance(context, int) else 0,
            )
        )
    return out


def _openai_list(c: httpx.Client, root: str, vendor: str) -> list[LocalModel] | None:
    data = _json(c, "GET", f"{root}/v1/models")
    if not isinstance(data, dict) or "data" not in data:
        return None
    out = []
    for row in _items(data, "data"):
        if name := str(row.get("id") or ""):
            # Some servers say what a model takes; the rest list names only.
            about = row.get("architecture")
            takes = about.get("input_modalities") if isinstance(about, dict) else None
            vision = "image" in takes if isinstance(takes, list) else names_vision(name)
            out.append(LocalModel(vendor, name, vision, loaded=True))
    return out


def _llamacpp(c: httpx.Client, root: str) -> list[LocalModel] | None:
    models = _openai_list(c, root, "llamacpp")
    if not models:
        return models
    props = _json(c, "GET", f"{root}/props")
    modalities = props.get("modalities") if isinstance(props, dict) else None
    if isinstance(modalities, dict) and len(models) == 1:
        m = models[0]
        return [LocalModel("llamacpp", m.id, modalities.get("vision") is True, loaded=True)]
    return models


def _vllm(c: httpx.Client, root: str) -> list[LocalModel] | None:
    return _openai_list(c, root, "vllm")


_PROBES = {"ollama": _ollama, "lmstudio": _lmstudio, "llamacpp": _llamacpp, "vllm": _vllm}


def probe(vendor: str, cfg: Config, transport: httpx.BaseTransport | None = None) -> ServerState:
    """What one server holds. Never raises."""
    try:
        url = cfg.base_url(vendor)
    except ValueError as exc:
        return ServerState(vendor, "", False, problem=f"misconfigured: {exc}")
    if not _is_loopback(urlsplit(url).hostname):
        return ServerState(vendor, url, False, problem=f"not on this computer ({url})")
    try:
        # trust_env off: a proxy cannot reach this computer's loopback.
        with httpx.Client(timeout=TIMEOUT, trust_env=False, transport=transport) as c:
            models = _PROBES[vendor](c, server_root(url))
    except httpx.ReadTimeout:  # connected, but no answer in time
        return ServerState(vendor, url, False, problem=f"busy, maybe loading a model; try again soon ({url})")
    except httpx.HTTPError:
        return ServerState(vendor, url, False, problem=f"not running ({url})")
    if models is None:
        return ServerState(vendor, url, False, problem=f"unexpected response ({url})")
    return ServerState(vendor, url, True, tuple(models))


def discover(cfg: Config, transport: httpx.BaseTransport | None = None) -> list[ServerState]:
    """Every known local server, asked at the same time."""
    with ThreadPoolExecutor(len(SERVERS)) as pool:
        return list(pool.map(lambda v: probe(v, cfg, transport), SERVERS))


def vision_models(states: list[ServerState]) -> list[LocalModel]:
    """Models FreeFlow can use, best first."""
    return sorted((m for s in states for m in s.models if m.vision), key=rank)


def pick(cfg: Config, model: str = "", states: list[ServerState] | None = None) -> LocalModel:
    """The model `local` (or `local:<model>`) stands for, else NoLocalModel."""
    states = discover(cfg) if states is None else states
    up = [s for s in states if s.up]
    if model:
        wanted = model.lower()
        for s in up:
            for m in s.models:
                if m.id.lower() in (wanted, f"{wanted}:latest"):
                    return m
        raise NoLocalModel(
            f"no local server has the model {model!r}. See what is here with: freeflow models"
            if up
            else _nothing_running()
        )
    found = vision_models(up)
    if found:
        return found[0]
    if not up:
        raise NoLocalModel(_nothing_running())
    names = ", ".join(SERVERS[s.vendor].label for s in up)
    raise NoLocalModel(
        f"{names} is running, but has no model that can see images, and FreeFlow works from the screen. "
        "Get one with: freeflow setup"
    )


def _nothing_running() -> str:
    return (
        "no local model server is running on this computer. Start Ollama, LM Studio, llama.cpp or vLLM, "
        "or run: freeflow setup"
    )


_cache: dict[tuple, tuple[float, LocalModel]] = {}


def resolve(cfg: Config, model: str = "") -> LocalModel:
    """pick(), remembered for a moment: one task builds several providers."""
    key = (model, *(cfg.base_url_unchecked(v) for v in SERVERS))
    hit = _cache.get(key)
    if hit and time.monotonic() - hit[0] < CACHE_S:
        return hit[1]
    found = pick(cfg, model)
    _cache[key] = (time.monotonic(), found)
    return found


def forget() -> None:
    _cache.clear()
