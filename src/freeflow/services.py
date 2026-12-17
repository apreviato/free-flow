"""The cloud and custom services the settings screen offers, and the models
each one lists.

A service is a vendor of `provider = "<vendor>:<model>"`: one FreeFlow knows
(BUILT_IN), the user's ChatGPT plan, or one the user added to the config file
as [providers.<name>].
"""

from __future__ import annotations

import re
from typing import Any
from urllib.parse import urlsplit

import httpx

from . import __version__, catalog, chatgpt_account
from .config import Config, _is_loopback, checked_provider
from .net import tls

BUILT_IN = {
    "openai": "OpenAI",
    "anthropic": "Anthropic",
    "gemini": "Google Gemini",
    "openrouter": "OpenRouter",
    "deepseek": "DeepSeek",
    "vercel": "Vercel AI Gateway",
}
# Where a new service is, filled in for the user. Any other address works too.
PRESETS = [
    {"name": name, "label": label, "base_url": url, "api": "chat"}
    for name, label, url in (
        ("groq", "Groq", "https://api.groq.com/openai/v1"),
        ("mistral", "Mistral", "https://api.mistral.ai/v1"),
        ("xai", "xAI", "https://api.x.ai/v1"),
        ("together", "Together", "https://api.together.ai/v1"),
        ("fireworks", "Fireworks", "https://api.fireworks.ai/inference/v1"),
        ("qwen-cloud", "Qwen", "https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
        ("kimi", "Kimi", "https://api.moonshot.ai/v1"),
        ("zai", "Z.ai", "https://api.z.ai/api/paas/v4"),
        ("minimax", "MiniMax", "https://api.minimax.io/v1"),
    )
]
_NOT_A_PLANNER = re.compile(
    r"embed|rerank|whisper|tts|transcri|speech|audio|realtime|moderation|guard|dall-e|image|sora|veo|imagen|"
    r"babbage|davinci|instruct-0914|aqa|lyria",
    re.I,
)


class ServiceError(RuntimeError):
    """Shown to the user as it is."""


def listed(cfg: Config) -> list[dict[str, Any]]:
    """Every service for the settings screen. Never a key."""
    out: list[dict[str, Any]] = []
    for name, label in [*BUILT_IN.items(), *((n, p.get("label") or n) for n, p in cfg.providers.items())]:
        entry = cfg.providers.get(name)
        url = entry["base_url"] if entry else ""
        out.append(
            {
                "name": name,
                "label": label,
                "custom": entry is not None,
                "base_url": url,
                "api": entry["api"] if entry else "",
                "key": cfg.api_key_source(name) or "",
                "local": bool(url) and _is_loopback(urlsplit(url).hostname),
            }
        )
    return out


def _ids(body: Any) -> list[str]:
    rows = (body.get("data") or body.get("models")) if isinstance(body, dict) else body
    if not isinstance(rows, list):
        raise ServiceError("This address answered, but not with a list of models.")
    names = []
    for row in rows:
        if not isinstance(row, dict):
            continue
        methods = row.get("supportedGenerationMethods")  # Gemini
        name = str(row.get("id") or row.get("name") or "").removeprefix("models/")
        if name and not _NOT_A_PLANNER.search(name) and (methods is None or "generateContent" in methods):
            names.append(name)
    return sorted(set(names))


async def _get(url: str, headers: dict[str, str], transport: httpx.AsyncBaseTransport | None) -> Any:
    host = urlsplit(url).hostname
    local = _is_loopback(host)
    try:
        async with httpx.AsyncClient(
            timeout=20,
            trust_env=not local,
            verify=True if local else tls(),
            transport=transport,
            headers={"user-agent": f"freeflow/{__version__}"},
        ) as c:
            answer = await c.get(url, headers=headers)
    except httpx.HTTPError as exc:
        raise ServiceError(f"{host} does not answer ({type(exc).__name__}).") from None
    if answer.status_code in (401, 403):
        raise ServiceError(f"{host} did not accept the key." if headers else f"{host} needs a key.")
    if answer.status_code >= 400:
        raise ServiceError(f"{host} answered HTTP {answer.status_code}.")
    try:
        return answer.json()
    except ValueError:
        raise ServiceError(f"{host} did not answer with a list of models.") from None


async def models(cfg: Config, name: str, transport: httpx.AsyncBaseTransport | None = None) -> list[str]:
    """The models `name` can run, the ones that cannot plan a task left out."""
    if name == "chatgpt":
        return await chatgpt_account.models()
    if name in catalog.CATALOG_VENDORS:
        found = catalog.load(name, cfg).filtered(vision=True, tools=True)
        return [m.id for m in sorted(found, key=lambda m: not m.tested)]
    if name not in BUILT_IN and name not in cfg.providers:
        raise ServiceError(f"There is no service {name!r}.")
    api = cfg.providers[name]["api"] if name in cfg.providers else name
    key = cfg.api_key(name) or ""
    if name in BUILT_IN and not key:
        raise ServiceError(f"{BUILT_IN[name]} needs a key.")
    if api == "anthropic":
        headers = {"x-api-key": key, "anthropic-version": "2023-06-01"}
    elif api == "gemini":
        headers = {"x-goog-api-key": key}
    else:
        headers = {"authorization": f"Bearer {key}"}
    many = "?limit=1000" if api == "anthropic" else "?pageSize=1000" if api == "gemini" else ""
    return _ids(await _get(f"{cfg.base_url(name)}/models{many}", headers if key else {}, transport))


def new(cfg: Config, given: dict[str, Any]) -> tuple[str, dict[str, str]]:
    """(name, config table) of the service in the settings form."""
    if not all(isinstance(v, str) for v in given.values()):
        raise ServiceError("Fill in the name and the address.")
    label = given.get("label", "").strip()
    name = given.get("name", "").strip() or re.sub(r"[^a-z0-9]+", "-", label.lower()).strip("-")[:32]
    if not name:
        raise ServiceError("Give the service a name.")
    entry = {"base_url": given.get("base_url", "").strip().rstrip("/"), "api": given.get("api") or "chat"}
    # People copy the address of the request itself.
    entry["base_url"] = re.sub(r"/(chat/completions|responses|messages|models)$", "", entry["base_url"])
    if label and label != name:
        entry["label"] = label
    if cfg.providers.get(name, {}).get("key_env"):
        entry["key_env"] = cfg.providers[name]["key_env"]
    return name, checked_provider(name, entry)
