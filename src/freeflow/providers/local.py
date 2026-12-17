"""`local` and `local:<model>`: the vision model on this computer.

Finds it (freeflow.local_models) and hands over to that server's own adapter,
so logs and errors name the real model, e.g. `ollama:qwen3-vl:8b`.
"""

from __future__ import annotations

from ..local_models import resolve


def create(model: str, config):
    from . import get_provider

    return get_provider(resolve(config, model).spec, config)
