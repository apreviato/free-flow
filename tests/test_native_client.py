"""`freeflow run` through the native desktop client (native.py), with a
stand-in client script; nothing on this computer is captured or touched."""

import argparse
import os
import subprocess
import sys

import pytest

from freeflow import native


def run_args(**kw):
    base = dict(
        text="hi", live=False, voice=False, voice_file=None, no_confirm=False, no_tap=False, display=None,
        max_turns=None, config=None, provider=None, decider=None, runs_dir=None, key_env=None, local_only=False,
    )  # fmt: skip
    return argparse.Namespace(**{**base, **kw})


def test_linux_always_uses_the_client_and_windows_for_plain_live_runs(monkeypatch):
    monkeypatch.setattr(native, "find_client", lambda: "client")
    monkeypatch.setattr(native.sys, "platform", "linux")
    assert native.wanted(run_args()) and native.wanted(run_args(voice=True))
    monkeypatch.setattr(native.sys, "platform", "win32")
    assert native.wanted(run_args(live=True))
    for kw in ({}, {"live": True, "voice": True}, {"live": True, "no_confirm": True}, {"live": True, "display": 2}):
        assert not native.wanted(run_args(**kw)), kw
    monkeypatch.setattr(native, "find_client", lambda: None)
    assert not native.wanted(run_args(live=True)), "without the client the Python backend runs it"
    monkeypatch.setattr(native.sys, "platform", "darwin")
    monkeypatch.setattr(native, "find_client", lambda: "client")
    assert not native.wanted(run_args(live=True))


def test_the_client_and_its_brain_get_what_the_run_asked_for():
    a = run_args(live=True, provider="local:qwen3-vl:4b", local_only=True, key_env=["openai=K"], runs_dir="r")
    brain = native.brain_argv(a, 5)
    assert brain[-11:] == [
        "--port", "5", "--no-speech", "--provider", "local:qwen3-vl:4b", "--runs-dir", "r", "--key-env", "openai=K", "--local-only",
        "--allow-live",
    ]  # fmt: skip
    assert native.client_argv("c", a, 5, 600) == [
        "c", "--brain", "ws://127.0.0.1:5/v1/session", "--seconds", "600", "--text", "hi", "--live", "--yes-live",
    ]  # fmt: skip
    waiting = native.client_argv("c", run_args(text=""), 5, app=True)
    assert waiting[-1] == "--app" and "--text" not in waiting, "the app sends the task on standard input"
    dry = run_args()
    assert "--allow-live" not in native.brain_argv(dry, 5)
    assert "--live" not in native.client_argv("c", dry, 5)


def test_the_client_is_found_by_variable_and_path_and_its_absence_says_what_to_do(tmp_path, monkeypatch, capsys):
    exe = tmp_path / native.client_name()
    exe.write_text("")
    exe.chmod(0o755)
    monkeypatch.delenv("FREEFLOW_CLIENT", raising=False)
    monkeypatch.setenv("PATH", str(tmp_path))
    assert os.path.samefile(native.find_client(), exe)
    monkeypatch.setenv("FREEFLOW_CLIENT", str(tmp_path / "gone"))
    assert native.find_client() is None
    assert native.run(run_args()) == 2
    assert "make build-clients" in capsys.readouterr().err


def test_voice_is_refused_with_a_reason(capsys):
    assert native.run(run_args(voice=True)) == 2
    assert "not available on Linux yet" in capsys.readouterr().err


@pytest.mark.parametrize("code", [0, 1])
def test_a_run_starts_a_brain_runs_the_client_and_stops_the_brain(monkeypatch, code):
    started = []

    def brain(args, port, ask):
        script = (
            "import socket, time; s = socket.socket(); "
            f"s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind(('127.0.0.1', {port})); s.listen(); "
            "time.sleep(60)"
        )
        return [sys.executable, "-c", script]

    real = subprocess.Popen

    def popen(*a, **kw):
        p = real(*a, **kw)
        started.append(p)
        return p

    monkeypatch.setattr(native, "brain_argv", brain)
    monkeypatch.setattr(native, "find_client", lambda: "client")
    monkeypatch.setattr(native, "client_argv", lambda *a: [sys.executable, "-c", f"raise SystemExit({code})"])
    monkeypatch.setattr(native.subprocess, "Popen", popen)
    assert native.run(run_args()) == code
    assert started[0].poll() is not None, "the brain ended with the run"
