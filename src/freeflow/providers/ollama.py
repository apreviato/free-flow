"""Ollama through its own API (/api/chat).

Not /v1: the OpenAI-compatible endpoint cannot set the context length, so the
prompt plus a screenshot is silently cut to the server's default and the model
loses its instructions. Here num_ctx, keep_alive and think are set per request.
"""

from __future__ import annotations

import base64
from typing import AsyncIterator, Sequence

from ..commands import model_space
from ..local_models import SERVERS, server_root
from ..redact import redact_provider_text
from ._http import client, ndjson
from .base import Frame, Message, ProviderError, StreamTiming, ToolSpec

NUM_CTX = 8192
KEEP_ALIVE = "15m"


class OllamaProvider:
    supports_images = True
    supports_audio_in = False
    vendor = "ollama"

    def __init__(
        self,
        model: str,
        base_url: str,
        *,
        think_off: bool = True,
        num_ctx: int = NUM_CTX,
        keep_alive: str = KEEP_ALIVE,
        api_key: str | None = None,
    ):
        self.model = model
        self.name = f"ollama:{model}"
        self.base_url = server_root(base_url)
        self.think_off = think_off
        self.num_ctx = num_ctx
        self.keep_alive = keep_alive
        self._key = api_key
        self.timing = StreamTiming()
        self.coordinate_space = model_space(model)

    def headers(self) -> dict[str, str]:
        # Ollama itself needs no key; a reverse proxy in front of it may.
        return {"authorization": f"Bearer {self._key}"} if self._key else {}

    def payload(self, messages: list[Message], images: Sequence[Frame], max_tokens: int) -> dict:
        out: list[dict] = [{"role": m.role, "content": m.content} for m in messages]
        if images:
            if not out or out[-1]["role"] != "user":
                out.append({"role": "user", "content": ""})
            out[-1]["images"] = [base64.b64encode(f.jpeg).decode("ascii") for f in images]
        body = {
            "model": self.model,
            "messages": out,
            "stream": True,
            "keep_alive": self.keep_alive,
            "options": {"temperature": 0.2, "num_predict": max_tokens, "num_ctx": self.num_ctx},
        }
        if self.think_off:
            body["think"] = False
        return body

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        self.timing = StreamTiming()
        async for ev in ndjson(
            f"{self.base_url}/api/chat",
            headers=self.headers(),
            payload=self.payload(messages, images, max_tokens),
            timing=self.timing,
            base_url=self.base_url,
            server=SERVERS["ollama"],
            hint=f"Download the model with: ollama pull {self.model}",
        ):
            if "error" in ev:
                raise ProviderError(f"ollama error: {redact_provider_text(str(ev['error']))[:200]}")
            text = (ev.get("message") or {}).get("content")
            if text:
                self.timing.mark_token()
                yield text
            if ev.get("done"):
                self.timing.cut = ev.get("done_reason") == "length"
                self.timing.input_tokens = ev.get("prompt_eval_count")
                self.timing.output_tokens = ev.get("eval_count")
        self.timing.mark_done()

    async def warm(self) -> None:
        """Load the model into memory while the user is still speaking. No
        prompt and no frame: an empty chat only loads the weights."""
        body = {
            "model": self.model,
            "messages": [],
            "keep_alive": self.keep_alive,
            "options": {"num_ctx": self.num_ctx},
            "stream": False,
        }
        await client(self.base_url).post(f"{self.base_url}/api/chat", json=body, headers=self.headers())


def create(model: str, config) -> OllamaProvider:
    return OllamaProvider(
        model,
        config.base_url("ollama"),
        think_off=not config.ollama_think(model),
        num_ctx=config.ollama.get("num_ctx", NUM_CTX),
        keep_alive=config.ollama.get("keep_alive", KEEP_ALIVE),
        api_key=config.api_key("ollama"),
    )
