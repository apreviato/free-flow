"""Live mode: one always-on realtime session (voice + screen) that acts
through FreeFlow line commands. See docs/reference.md, Live voice."""

from __future__ import annotations

import importlib

from ..config import split_spec
from .agent import LIVE_PROMPT, TOOLS, LiveAgent
from .base import PRICES, LiveBackend, LiveEvent, Usage
from .resolve import Found, ProviderGrounder, Resolver, match_ax

__all__ = [
    "LIVE_PROMPT",
    "TOOLS",
    "LiveAgent",
    "LiveBackend",
    "LiveEvent",
    "Usage",
    "PRICES",
    "Found",
    "ProviderGrounder",
    "Resolver",
    "match_ax",
    "make_backend",
    "LIVE_UNSET",
]

LIVE_UNSET = (
    "Live mode needs a realtime cloud model and none is set. Set live_provider in your config "
    '(for example "gemini-live:gemini-4-live"), or use push to talk, which stays on this computer'
)
LIVE_VENDORS = {
    "gemini-live": "gemini",
    "gemini": "gemini",
    "openai-realtime": "openai",
    "realtime": "openai",
    "openai": "openai",
    "qwen": "qwen",
    "qwen-omni": "qwen",
    "dashscope": "qwen",
    "fake": "fake",
}


def make_backend(spec: str | None, config, **kw) -> LiveBackend:
    if not spec:
        raise ValueError(LIVE_UNSET)
    vendor, model = split_spec(spec)
    if config.local_only and vendor != "fake":
        raise ValueError(f"local_only is on, so Live mode with {spec!r} is refused: it streams your screen and voice")
    mod = LIVE_VENDORS.get(vendor)
    if mod is None:
        raise ValueError(f"unknown live provider {vendor!r}; known: {', '.join(sorted(LIVE_VENDORS))}")
    module = importlib.import_module(f"{__name__}.{mod}")
    return module.create(model, config, **kw)
