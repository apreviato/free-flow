"""The client's OS, from `platform` in session.create: macos, windows, linux.

It decides which keyboard the planner writes for (ctrl shortcuts on Windows
and Linux, where `cmd` is the Windows or Super key), which key combos the
safety gate treats as deleting or as plain navigation, and which shell text
it denies. A client that names no platform gets the brain's own OS.
"""

from __future__ import annotations

import locale
import os
import platform as system
import sys

PLATFORMS = ("macos", "windows", "linux")
PLATFORM_NAMES = {"macos": "macOS", "windows": "Windows", "linux": "Linux"}


def local_platform() -> str:
    """The brain's own OS."""
    return {"win32": "windows", "linux": "linux"}.get(sys.platform, "macos")


def resolve_platform(platform: str | None) -> str:
    if platform is None:
        return local_platform()
    if platform not in PLATFORMS:
        raise ValueError(f"unknown platform {platform!r}")
    return platform


def computer_locale() -> str:
    """The language this computer shows its menus in, such as "it_IT"; "" when
    it does not say."""
    if sys.platform == "win32":
        import ctypes

        windll = getattr(ctypes, "windll", None)  # None: a test that plays Windows
        return locale.windows_locale.get(windll.kernel32.GetUserDefaultUILanguage(), "") if windll else ""
    said = (os.environ.get(v) for v in ("LC_ALL", "LC_MESSAGES", "LANG"))
    code = next((v for v in said if v), "").split(".")[0]
    return "" if code in ("C", "POSIX") else code


def computer_name() -> str:
    """The system and its version, such as "Windows 11"."""
    if sys.platform == "win32":
        return f"Windows {system.release()}"
    if sys.platform == "darwin":
        return f"macOS {system.mac_ver()[0]}".strip()
    try:
        name = system.freedesktop_os_release().get("PRETTY_NAME", "Linux")
    except OSError:
        name = "Linux"
    desktop = os.environ.get("XDG_CURRENT_DESKTOP", "")
    return f"{name}, {desktop} desktop" if desktop else name
