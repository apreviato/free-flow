"""Small shared HTTP helpers for adapters (httpx only, no vendor SDKs)."""

from __future__ import annotations

import asyncio
import json
import time
from contextlib import aclosing, asynccontextmanager
from typing import Any, AsyncIterator

import httpx

from .. import __version__
from ..config import _is_loopback
from ..net import tls
from ..redact import redact_provider_text
from .base import ProviderError, StreamTiming

DEFAULT_TIMEOUT = httpx.Timeout(connect=10.0, read=60.0, write=30.0, pool=10.0)
# A model on this computer may first have to load from disk (tens of seconds),
# and a big one reads a screenshot slowly on a CPU.
LOCAL_TIMEOUT = httpx.Timeout(connect=10.0, read=300.0, write=30.0, pool=10.0)
# How long a server on this computer may take to load its model.
LOADING_MAX_S = 180.0
LOADING_EVERY_S = 1.0
USER_AGENT = f"freeflow/{__version__}"

# base URL -> (event loop, pooled client). An httpx.AsyncClient belongs to
# the loop that first used it (its pool holds loop-owned sockets and locks),
# so a client from a finished loop must never be handed to the next one: the
# CLI runs several asyncio.run() blocks in one process.
_clients: dict[str, tuple[asyncio.AbstractEventLoop, httpx.AsyncClient]] = {}


def _origin(url: str) -> str:
    """Keep local and remote pools separate without caching paths or query strings."""
    target = httpx.URL(url)
    return f"{target.scheme}://{target.netloc.decode('ascii')}"


def client(base_url: str = "") -> httpx.AsyncClient:
    """One pooled client per base URL and event loop so TLS sessions are reused."""
    loop = asyncio.get_running_loop()
    entry = _clients.get(base_url)
    if entry is None or entry[0] is not loop or entry[1].is_closed:
        # Match doctor: a local model should not require NO_PROXY to be reachable.
        local = _is_loopback(httpx.URL(base_url).host)
        c = httpx.AsyncClient(
            timeout=LOCAL_TIMEOUT if local else DEFAULT_TIMEOUT,
            headers={"user-agent": USER_AGENT},
            trust_env=not local,
            # Plain http to this computer needs no certificates.
            verify=True if local else tls(),
        )
        _clients[base_url] = (loop, c)
    else:
        c = entry[1]
    return c


async def aclose_all() -> None:
    """Close this loop's pooled clients. Clients from another loop cannot be
    closed safely from here; they are dropped and reclaimed by the GC."""
    loop = asyncio.get_running_loop()
    for key in [k for k, (owner, _) in _clients.items() if owner is loop]:
        await _clients.pop(key)[1].aclose()


def _safe_error_text(body: bytes, limit: int = 400) -> str:
    """Error message only, with credentials scrubbed. Drops account ids and
    other echoed fields; keeps the error code when the body has one."""
    text = body.decode("utf-8", "replace")
    try:
        data = json.loads(text)
        err = data.get("error", data) if isinstance(data, dict) else data
        if isinstance(err, list) and err and isinstance(err[0], dict):
            err = err[0].get("error", err[0])
        if isinstance(err, dict):
            text = str(err.get("message") or err.get("type") or err.get("status") or err)
            code = err.get("code") or err.get("status")
            if isinstance(code, (str, int)) and str(code) not in text:
                # After the message, not before: "invalid_api_key: Incorrect..."
                # reads to redact() as "api_key: <value>" and loses a word.
                text = f"{text} ({code})"
        else:
            text = str(err)
    except (ValueError, AttributeError):
        pass
    # Scrub before cutting, so a key is never left half-visible at the limit.
    return redact_provider_text(text)[:limit]


@asynccontextmanager
async def _post(url: str, headers: dict, payload: dict, base_url: str, server=None, hint: str = ""):
    """One streamed POST. `server` (local_models.Server) names the local model
    server, so a refused connection says what to start instead of an errno;
    `hint` is added to a 404 (the model is not downloaded)."""
    c = client(base_url or _origin(url))
    name = server.label if server else httpx.URL(url).host
    local = _is_loopback(httpx.URL(url).host)
    until = time.monotonic() + LOADING_MAX_S
    try:
        while True:
            request = c.build_request("POST", url, headers=headers, json=payload)
            resp = await c.send(request, stream=True)
            # A server on this computer answers 503 while it reads the model
            # from disk. It did nothing with the request: ask again.
            if not local or resp.status_code != 503 or time.monotonic() > until:
                break
            await resp.aclose()
            await asyncio.sleep(LOADING_EVERY_S)
        async with aclosing(resp):
            if resp.status_code >= 400:
                body = await resp.aread()
                text = f"HTTP {resp.status_code} from {httpx.URL(url).host}: {_safe_error_text(body)}"
                raise ProviderError(f"{text}. {hint}" if hint and resp.status_code == 404 else text)
            yield resp
    except httpx.ConnectError as exc:
        if server is None:
            raise
        raise ProviderError(
            f"{server.label} is not running at {_origin(url)}. Start it ({server.start}), then try again."
        ) from exc
    except httpx.ReadTimeout as exc:
        if not local:
            raise
        raise ProviderError(
            f"{name} did not answer for {LOCAL_TIMEOUT.read / 60:.0f} minutes. A smaller model or picture is faster."
        ) from exc
    except (httpx.ReadError, httpx.RemoteProtocolError) as exc:
        if not local:
            raise
        raise ProviderError(
            f"{name} closed the connection in the middle of its work. It may have crashed or run out of memory: "
            "restart it, then try again."
        ) from exc


async def ndjson(
    url: str,
    *,
    headers: dict[str, str],
    payload: dict[str, Any],
    timing: StreamTiming | None = None,
    base_url: str = "",
    server=None,
    hint: str = "",
) -> AsyncIterator[dict[str, Any]]:
    """POST `payload` and yield each JSON line as it arrives (Ollama)."""
    async with _post(url, headers, payload, base_url, server, hint) as resp:
        if timing:
            timing.mark_headers()
        async for line in resp.aiter_lines():
            if not line.strip():
                continue
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                continue
            if isinstance(event, dict):
                yield event


async def _sse_data(resp: httpx.Response) -> AsyncIterator[str | None]:
    """Mark event boundaries with None, including a missing final blank line."""
    async for line in resp.aiter_lines():
        if not line:
            yield None
        elif line.startswith("data:"):
            data = line[5:].strip()
            if data == "[DONE]":
                break
            if data:
                yield data
    yield None


async def sse_json(
    url: str,
    *,
    headers: dict[str, str],
    payload: dict[str, Any],
    timing: StreamTiming | None = None,
    base_url: str = "",
    server=None,
) -> AsyncIterator[dict[str, Any]]:
    """POST `payload` and yield each SSE `data:` JSON object as it arrives."""
    async with _post(url, headers, payload, base_url, server) as resp:
        if timing:
            timing.mark_headers()
        pending: list[str] = []
        async for data in _sse_data(resp):
            if data is None:
                if not pending:
                    continue
                raw = "\n".join(pending)
                pending.clear()
            elif pending:
                pending.append(data)
                continue
            else:
                # Some compatible servers omit separators between complete objects.
                raw = data
            try:
                event = json.loads(raw)
            except json.JSONDecodeError as exc:
                # Only an incomplete first line can continue after a newline.
                if data is not None and exc.pos == len(raw):
                    pending.append(data)
                continue
            if isinstance(event, dict):
                yield event


async def post_json(
    url: str, *, headers: dict[str, str], payload: dict[str, Any], base_url: str = "", timeout: float | None = None
) -> dict[str, Any]:
    c = client(base_url or _origin(url))
    resp = await c.post(url, headers=headers, json=payload, timeout=timeout or DEFAULT_TIMEOUT)
    if resp.status_code >= 400:
        raise ProviderError(f"HTTP {resp.status_code} from {httpx.URL(url).host}: {_safe_error_text(resp.content)}")
    return resp.json()
