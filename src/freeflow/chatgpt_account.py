"""Sign in with a ChatGPT plan (Plus, Pro, ...) instead of an API key.

This is OpenAI's own sign-in for Codex: the browser opens auth.openai.com, the
user signs in there, and the page sends a one-time code back to this computer
(http://localhost:1455, PKCE). FreeFlow never sees the password. The tokens
are kept in the vault (vault.py) and go to OpenAI only. Requests say they come
from FreeFlow (`originator`, `user-agent`); the plan's own limits apply.
"""

from __future__ import annotations

import asyncio
import base64
import hashlib
import json
import re
import secrets
import time
from typing import Any, Awaitable, Callable
from urllib.parse import parse_qs, urlencode, urlsplit

import httpx

from . import __version__, vault
from .net import tls
from .providers.base import ProviderError

# The public client id of the Codex sign-in; it is not a secret.
CLIENT_ID = "app_EMoamEEZ73f0CkXaXp7hrann"
AUTHORIZE_URL = "https://auth.openai.com/oauth/authorize"
TOKEN_URL = "https://auth.openai.com/oauth/token"
SCOPE = "openid profile email offline_access"
# Registered for this client id, so the port cannot change.
CALLBACK_PORT = 1455
CALLBACK_PATH = "/auth/callback"
BASE_URL = "https://chatgpt.com/backend-api/codex"
SIGN_IN_WAIT_S = 600.0
# The catalog leaves out models that need a newer Codex than the one named, so
# it is asked for as the latest release, and never as one older than this.
CODEX_VERSION = "0.170.0"
CODEX_LATEST_URL = "https://registry.npmjs.org/@openai/codex/latest"
SIGN_IN_AGAIN = "Your ChatGPT sign-in has ended. Sign in again in FreeFlow's settings, or run: freeflow sign-in"

_NOT_A_PLANNER = re.compile(
    r"auto[-_]?review|realtime|audio|transcrib|tts|embed|search|image|moderation|instruct", re.I
)
_refreshing = asyncio.Lock()


class SignInError(RuntimeError):
    """Shown to the user as it is."""


def _claims(token: Any) -> dict[str, Any]:
    try:
        part = str(token).split(".")[1]
        found = json.loads(base64.urlsafe_b64decode(part + "=" * (-len(part) % 4)))
        return found if isinstance(found, dict) else {}
    except (IndexError, ValueError):
        return {}


def account_from(tokens: dict[str, Any], old: dict[str, Any] | None = None) -> dict[str, Any]:
    """What is saved of a token answer. A refresh leaves some of it out."""
    old = old or {}
    access, refresh = tokens.get("access_token"), tokens.get("refresh_token") or old.get("refresh")
    lasts = tokens.get("expires_in")
    if not isinstance(access, str) or not isinstance(refresh, str) or not isinstance(lasts, (int, float)):
        raise SignInError("ChatGPT sent an incomplete sign-in. Try again.")
    who, what = _claims(tokens.get("id_token")), _claims(access)
    auth = who.get("https://api.openai.com/auth") or what.get("https://api.openai.com/auth") or {}
    account = who.get("chatgpt_account_id") or auth.get("chatgpt_account_id") or what.get("chatgpt_account_id")
    return {
        **old,
        "access": access,
        "refresh": refresh,
        "expires": time.time() + float(lasts),
        "account": account or old.get("account") or "",
        "email": who.get("email") or old.get("email") or "",
    }


def account() -> dict[str, Any] | None:
    """The saved sign-in, or None."""
    try:
        found = vault.load().get("chatgpt")
    except vault.VaultError:
        return None
    return found if isinstance(found, dict) and found.get("access") and found.get("refresh") else None


def sign_out() -> None:
    vault.update("chatgpt", None)


def _client() -> httpx.AsyncClient:
    return httpx.AsyncClient(timeout=30, verify=tls(), headers={"user-agent": f"freeflow/{__version__}"})


async def _tokens(**form: str) -> dict[str, Any]:
    async with _client() as c:
        answer = await c.post(TOKEN_URL, data={"client_id": CLIENT_ID, **form})
    if answer.status_code >= 400:
        error = SignInError(f"ChatGPT refused the sign-in (HTTP {answer.status_code}). Try again.")
        error.status = answer.status_code  # type: ignore[attr-defined]
        raise error
    return answer.json()


# ------------------------------------------------------------------ signing in
def authorize_url(state: str, verifier: str) -> str:
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode()
    return f"{AUTHORIZE_URL}?" + urlencode(
        {
            "response_type": "code",
            "client_id": CLIENT_ID,
            "redirect_uri": f"http://localhost:{CALLBACK_PORT}{CALLBACK_PATH}",
            "scope": SCOPE,
            "code_challenge": challenge,
            "code_challenge_method": "S256",
            "state": state,
            "id_token_add_organizations": "true",
            "codex_cli_simplified_flow": "true",
            "originator": "freeflow",
        }
    )


def _page(status: str, title: str, text: str) -> bytes:
    body = (
        "<!doctype html><meta charset=utf-8><title>FreeFlow</title><style>body{font:16px system-ui;background:#1e1f22;"
        "color:#eee;display:grid;place-content:center;min-height:95vh;text-align:center}</style>"
        f"<h1>{title}</h1><p>{text}</p>"
    ).encode()
    head = (
        f"HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {len(body)}\r\n"
        "cache-control: no-store\r\nreferrer-policy: no-referrer\r\n"
        "content-security-policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'\r\n"
        "connection: close\r\n\r\n"
    )
    return head.encode() + body


async def sign_in(show: Callable[[str], Awaitable[None] | None], *, wait: float = SIGN_IN_WAIT_S) -> dict[str, Any]:
    """Wait on the callback address, hand the sign-in link to `show`, and save
    the account once the user has signed in. Raises SignInError."""
    state, verifier = secrets.token_urlsafe(32), secrets.token_urlsafe(32)
    done: asyncio.Future[dict[str, Any]] = asyncio.get_running_loop().create_future()

    async def finish(query: dict[str, list[str]]) -> dict[str, Any]:
        if "error" in query:
            raise SignInError("The sign-in was declined.")
        tokens = await _tokens(
            grant_type="authorization_code",
            code=query.get("code", [""])[0],
            redirect_uri=f"http://localhost:{CALLBACK_PORT}{CALLBACK_PATH}",
            code_verifier=verifier,
        )
        saved = account_from(tokens)
        vault.update("chatgpt", saved)
        return saved

    async def callback(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            async with asyncio.timeout(10):
                line = (await reader.readline()).decode("latin-1").split(" ")
                while (await reader.readline()).strip():
                    pass
            target = urlsplit(line[1] if len(line) > 1 else "")
            query = parse_qs(target.query)
            if line[0] != "GET" or target.path != CALLBACK_PATH:
                writer.write(_page("404 Not Found", "FreeFlow", "Nothing is here."))
            elif not secrets.compare_digest(query.get("state", [""])[0].encode(), state.encode()):
                # Another page's request neither finishes nor ends this sign-in.
                writer.write(_page("400 Bad Request", "Not this sign-in", "Start again from FreeFlow."))
            elif not done.done():
                try:
                    saved = await finish(query)
                except (SignInError, httpx.HTTPError, ValueError, vault.VaultError) as exc:
                    why = str(exc) if isinstance(exc, (SignInError, vault.VaultError)) else "ChatGPT did not answer."
                    writer.write(_page("400 Bad Request", "The sign-in did not work", "Try again from FreeFlow."))
                    done.set_exception(SignInError(why))
                else:
                    writer.write(_page("200 OK", "Signed in", "You can close this page and go back to FreeFlow."))
                    done.set_result(saved)
            await writer.drain()
        except (OSError, TimeoutError, ValueError):
            pass
        finally:
            writer.close()

    try:
        server = await asyncio.start_server(callback, "127.0.0.1", CALLBACK_PORT)
    except OSError:
        raise SignInError(
            f"Port {CALLBACK_PORT} is in use by another sign-in (Codex or another app). Finish or close it, then try again."
        ) from None
    async with server:
        shown = show(authorize_url(state, verifier))
        if shown is not None:
            await shown
        try:
            async with asyncio.timeout(wait):
                return await done
        except TimeoutError:
            raise SignInError("Nobody signed in within 10 minutes. Try again.") from None


# ------------------------------------------------------------- using the plan
async def access() -> dict[str, Any]:
    """The account with a token that is good for at least another minute."""
    async with _refreshing:
        saved = account()
        if saved is None:
            raise ProviderError("Not signed in to ChatGPT. Sign in in FreeFlow's settings, or run: freeflow sign-in")
        if saved.get("expires", 0) > time.time() + 60:
            return saved
        try:
            fresh = account_from(await _tokens(grant_type="refresh_token", refresh_token=saved["refresh"]), saved)
        except SignInError as exc:
            if getattr(exc, "status", 0) not in (400, 401, 403):
                raise ProviderError(str(exc)) from None
            now = account()
            if now and now["refresh"] != saved["refresh"]:
                return now  # another FreeFlow process renewed it a moment ago
            sign_out()
            raise ProviderError(SIGN_IN_AGAIN) from None
        vault.update("chatgpt", fresh)
        return fresh


def headers(saved: dict[str, Any]) -> dict[str, str]:
    found = {"authorization": f"Bearer {saved['access']}", "originator": "freeflow"}
    if saved.get("account"):
        found["chatgpt-account-id"] = saved["account"]
    return found


def plan_models(catalog: Any) -> list[str]:
    """The models of a plan's catalog that can plan a task from a picture."""
    entries = catalog.get("models") if isinstance(catalog, dict) else None
    if not isinstance(entries, list):
        raise SignInError("ChatGPT sent no list of models.")
    out: list[str] = []
    for m in entries:
        name = str(m.get("slug") or m.get("id") or "").strip() if isinstance(m, dict) else ""
        if not re.match(r"gpt-|o\d|codex(?:-|$)", name, re.I) or _NOT_A_PLANNER.search(name):
            continue
        sees = m.get("input_modalities")
        hidden = m.get("disabled") is True or m.get("hidden") is True or m.get("show_in_picker") is False
        if hidden or m.get("visibility", "list") != "list" or (isinstance(sees, list) and "image" not in sees):
            continue
        if name not in out:
            out.append(name)
    return out


async def _latest_codex(c: httpx.AsyncClient) -> str:
    """The newest Codex release, as npm's public registry names it. Nothing
    about the user is sent; without an answer the version known here is used."""

    def parts(version: str) -> tuple[int, ...]:
        return tuple(int(n) for n in version.split("."))

    try:
        answer = await c.get(CODEX_LATEST_URL, timeout=4)
        found = re.match(r"\d{1,4}\.\d{1,4}\.\d{1,6}", str(answer.json().get("version")))
        return max(CODEX_VERSION, found.group(0), key=parts) if found else CODEX_VERSION
    except (httpx.HTTPError, ValueError, AttributeError):
        return CODEX_VERSION


async def models() -> list[str]:
    saved = await access()
    async with _client() as c:
        version = await _latest_codex(c)
        answer = await c.get(f"{BASE_URL}/models", params={"client_version": version}, headers=headers(saved))
    if answer.status_code >= 400:
        raise SignInError(f"ChatGPT did not list the models of your plan (HTTP {answer.status_code}).")
    return plan_models(answer.json())
