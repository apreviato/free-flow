"""Keys and sign-ins the user saved in the app's settings.

They are kept in `secrets.json` next to the user's config file. On Windows the
content is encrypted for this Windows account (DPAPI); elsewhere the file can
be read by its owner only (mode 0600), as other command line tools keep theirs.
A key in the environment always wins over a saved one, so nothing has to be
saved at all. Values are never printed, logged or put in the config file, and
`redact` scrubs them from errors.
"""

from __future__ import annotations

import base64
import json
import os
import sys
import tempfile
import threading
from pathlib import Path
from typing import Any

from . import config

_lock = threading.Lock()
# (path, size, mtime) -> content: errors ask for every saved value to scrub it.
_cache: tuple[tuple[str, int, int], dict[str, Any]] | None = None


class VaultError(RuntimeError):
    pass


def path() -> Path:
    return config.CONFIG_PATHS[0].parent / "secrets.json"


def _dpapi(data: bytes, protect: bool) -> bytes:
    """Encrypt or decrypt for the signed-in Windows account."""
    import ctypes
    from ctypes import wintypes

    class Blob(ctypes.Structure):
        _fields_ = [("size", wintypes.DWORD), ("data", ctypes.POINTER(ctypes.c_char))]

    crypt32 = ctypes.WinDLL("crypt32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.LocalFree.argtypes = [ctypes.c_void_p]
    call = crypt32.CryptProtectData if protect else crypt32.CryptUnprotectData
    source = ctypes.create_string_buffer(data, len(data))
    given, result = Blob(len(data), ctypes.cast(source, ctypes.POINTER(ctypes.c_char))), Blob()
    no_prompt = 1  # CRYPTPROTECT_UI_FORBIDDEN
    if not call(ctypes.byref(given), None, None, None, None, no_prompt, ctypes.byref(result)):
        raise VaultError(f"Windows could not {'protect' if protect else 'read'} the saved keys")
    try:
        return ctypes.string_at(result.data, result.size)
    finally:
        kernel32.LocalFree(result.data)


def load() -> dict[str, Any]:
    """{"keys": {vendor: key}, "chatgpt": {...}}; empty when nothing is saved.
    Raises VaultError when there is a file that cannot be read."""
    global _cache
    file = path()
    try:
        stat = file.stat()
        mark = (str(file), stat.st_size, stat.st_mtime_ns)
        if _cache is not None and _cache[0] == mark:
            return json.loads(json.dumps(_cache[1]))
        outer = json.loads(file.read_text(encoding="utf-8"))
        data = json.loads(_dpapi(base64.b64decode(outer["dpapi"]), False)) if "dpapi" in outer else outer["plain"]
        if not isinstance(data, dict):
            raise ValueError
    except FileNotFoundError:
        return {}
    except (OSError, ValueError, KeyError, TypeError) as exc:
        raise VaultError(f"the saved keys in {file} cannot be read ({type(exc).__name__}); delete the file") from None
    _cache = (mark, data)
    return json.loads(json.dumps(data))


def save(data: dict[str, Any]) -> None:
    """Replace the whole file at once, so a reader never sees half of it."""
    file = path()
    file.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(data)
    if sys.platform == "win32":
        outer = {"dpapi": base64.b64encode(_dpapi(text.encode(), True)).decode()}
    else:
        outer = {"plain": data}
    # mkstemp: only the owner can read it, from the first byte on.
    handle, temp = tempfile.mkstemp(dir=file.parent, prefix=".secrets-")
    try:
        with os.fdopen(handle, "w", encoding="utf-8") as f:
            json.dump(outer, f)
        os.replace(temp, file)
    except OSError as exc:
        Path(temp).unlink(missing_ok=True)
        raise VaultError(f"the key could not be saved ({exc.strerror})") from None


def update(section: str, value: Any) -> None:
    """Set one section; None removes it."""
    with _lock:
        data = load()
        if value is None:
            data.pop(section, None)
        else:
            data[section] = value
        save(data)


def key(vendor: str) -> str | None:
    """The key saved for `vendor`; None also when the file cannot be read (the
    run then says that the key is missing)."""
    try:
        saved = load().get("keys")
    except VaultError:
        return None
    value = saved.get(vendor) if isinstance(saved, dict) else None
    return value if isinstance(value, str) and value else None


def set_key(vendor: str, value: str | None) -> None:
    keys = dict(load().get("keys") or {})
    if value:
        keys[vendor] = value
    else:
        keys.pop(vendor, None)
    update("keys", keys or None)


def secrets() -> list[str]:
    """Every saved value, to scrub it from text."""
    try:
        data = load()
    except VaultError:
        return []
    account = data.get("chatgpt") or {}
    values = [*(data.get("keys") or {}).values(), account.get("access"), account.get("refresh")]
    return [v for v in values if isinstance(v, str)]
