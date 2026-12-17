"""`freeflow run` through the native desktop client (clients/linux, clients/windows).

Linux has no Python screen or input backend, so every run goes this way. On
Windows a live run does when the client is there: it knows which element has
the keyboard focus, and asks in a dialog instead of the terminal, so the app
being worked on stays in front. `run` starts a brain of its own on a free
loopback port, runs the client against it, and stops the brain when it ends.
"""

from __future__ import annotations

import os
import shutil
import socket
import subprocess
import sys
import time
from contextlib import suppress
from pathlib import Path

START_WAIT_S = 60.0


def client_name(platform: str = sys.platform) -> str:
    return "freeflow-windows.exe" if platform == "win32" else "freeflow-linux"


def build_hint() -> str:
    return (
        f"{client_name()} (the program that sees and controls this desktop) was not found. Use the installer or the "
        "AppImage, or build it from the source folder with: make build-clients (needs Rust). FREEFLOW_CLIENT can "
        "point to it"
    )


def find_client() -> str | None:
    """FREEFLOW_CLIENT, then PATH, then next to this Python (.venv/bin) or in
    the Windows installer's bin folder, then a build in this source folder."""
    if named := os.environ.get("FREEFLOW_CLIENT"):
        return named if os.access(named, os.X_OK) else None
    name = client_name()
    if found := shutil.which(name):
        return found
    here = Path(__file__).resolve()
    places = [Path(sys.executable).parent / name, here.parents[2] / "clients" / "target" / "release" / name]
    if sys.platform == "win32" and len(Path(sys.prefix).parents) > 1:
        places.insert(0, Path(sys.prefix).parents[1] / "bin" / name)  # <install>/brain/python
    return next((str(p) for p in places if os.access(p, os.X_OK)), None)


def wanted(args) -> bool:
    """Whether this run goes through the client."""
    if sys.platform.startswith("linux"):
        return True
    only_here = args.voice or args.voice_file or args.no_confirm or args.no_tap or args.display
    return sys.platform == "win32" and bool(args.live) and not only_here and find_client() is not None


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def brain_argv(args, port: int, ask: bool = True) -> list[str]:
    argv = [
        sys.executable,
        *(["-I"] if sys.flags.isolated else []),
        "-m",
        "freeflow.cli",
        "serve",
        "--port",
        str(port),
        "--no-speech",
    ]
    for flag in ("config", "provider", "decider", "runs_dir"):
        if value := getattr(args, flag, None):
            argv += ["--" + flag.replace("_", "-"), value]
    for pair in getattr(args, "key_env", None) or []:
        argv += ["--key-env", pair]
    if getattr(args, "local_only", False):
        argv.append("--local-only")
    if args.live:
        argv.append("--allow-live")
    if not ask:
        argv.append("--no-confirm")
    return argv


def client_argv(client: str, args, port: int, seconds: float = 300, app: bool = False) -> list[str]:
    argv = [client, "--brain", f"ws://127.0.0.1:{port}/v1/session", "--seconds", str(max(1, round(seconds)))]
    if args.text:
        argv += ["--text", args.text]
    if args.live:
        argv += ["--live", "--yes-live"]  # cli.cmd_run or the app already asked
    if app:
        argv.append("--app")
    return argv


def _listening(port: int) -> bool:
    with socket.socket() as s:
        s.settimeout(0.3)
        return s.connect_ex(("127.0.0.1", port)) == 0


def run(args, seconds: float = 300, app: bool = False, ask: bool = True) -> int:
    """`app`: run by the desktop app. The client prints status lines, reads the
    task from our standard input, and stops (letting go of every key) when the
    app closes it. `ask`: confirm each risky step."""
    if args.voice or args.voice_file or args.no_confirm:
        print("error: --voice, --voice-file and --no-confirm are not available on Linux yet", file=sys.stderr)
        return 2
    client = find_client()
    if client is None:
        print(f"error: {build_hint()}", file=sys.stderr)
        return 2
    env = {**os.environ, "FREEFLOW_EXIT_WITH_APP": "1"}  # the brain ends with this process, even after a crash
    env.pop("FREEFLOW_OWNER_TOKEN", None)
    if args.max_turns:
        env["FREEFLOW_MAX_TURNS"] = str(args.max_turns)
    port = free_port()
    # The app shows the client's lines as the task's steps; the brain's own go
    # to stderr there, which it shows only when something went wrong.
    brain = subprocess.Popen(
        brain_argv(args, port, ask), stdin=subprocess.PIPE, stdout=sys.stderr if app else None, env=env
    )
    try:
        deadline = time.monotonic() + START_WAIT_S
        while not _listening(port):
            if brain.poll() is not None or time.monotonic() > deadline:
                print("error: the brain did not start", file=sys.stderr)
                return 2
            time.sleep(0.02)
        try:
            return subprocess.run(
                client_argv(client, args, port, seconds, app), stdin=sys.stdin if app else None
            ).returncode
        except KeyboardInterrupt:  # the client got it too and has let go of everything
            return 130
    finally:
        brain.terminate()
        try:
            brain.wait(10)
        except subprocess.TimeoutExpired:
            brain.kill()
        # A brain ended like this leaves its control endpoint (server/__init__.py).
        with suppress(OSError):
            name = f"control-{port}" + (".json" if sys.platform == "win32" else ".sock")
            (Path.home() / ".freeflow" / name).unlink(missing_ok=True)
