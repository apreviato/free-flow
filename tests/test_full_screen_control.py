"""Full-screen tasks on Windows: the controls of the window in front, no
questions after Do it, and a task that goes on after one refused line."""

import asyncio
from contextlib import asynccontextmanager

import pytest

from freeflow.commands import Command, parse_line
from freeflow.config import Config
from freeflow.native import brain_argv
from freeflow.server import Hub
from freeflow.server.dispatch import recoverable

from brain_host import as_brain_host
from test_elements import FIELD, SEARCH, SEND, payload, table
from test_server import frame, send, until
from ws_test_server import socket_dir, ws_connection


@pytest.fixture(autouse=True)
def on_windows(monkeypatch):
    as_brain_host(monkeypatch, "windows")


@asynccontextmanager
async def session(capabilities=("ax.elements",), platform="windows", **cfg):
    hub = Hub(Config(provider="fake", decider="local", stt="fake:search", drive_allowed=True, **cfg))
    with socket_dir() as tmp:
        async with ws_connection(hub.websocket, tmp + "/ws") as ws:
            await send(
                ws,
                "session.create",
                mode="drive",
                modes=["dry-run", "drive"],
                drive_consent=True,
                platform=platform,
                capabilities=list(capabilities),
            )
            await until(ws, "session.created")
            await ws.send(frame())
            await send(ws, "media.frame.meta", seq=17, display=7)
            s = next(iter(hub.sessions))
            await s.ring.wait_first()
            yield ws, s


def test_a_windows_client_lists_the_window_in_front_and_macos_does_not():
    async def run():
        async with session() as (ws, s):
            await send(ws, "ax.elements", **payload(FIELD, SEARCH))
            await asyncio.sleep(0.05)
            assert s.lists_elements() and len(s.elements.latest) == 2
            work = asyncio.create_task(s.call("act", lines=["press #2"]))
            c = (await until(ws, "computer.commands"))["cmds"][0]
            assert c["line"] == "press #2" and c["mode"] == "drive" and c["element"] == dict(table="t1", n=2)
            await send(ws, "computer.command.results", results=[dict(cmd_id=c["cmd_id"], at=1, ok=True)])
            await work
        async with session(capabilities=()) as (_, s):
            assert not s.lists_elements()
        async with session(platform="macos") as (_, s):
            assert not s.lists_elements()  # named in every session there, sent with a target app only

    asyncio.run(run())


@pytest.mark.parametrize("line", ["press #3", "press alt+f4"])
def test_after_do_it_nothing_asks(line):
    async def run():
        async with session(confirmations=False, never_ask=True) as (ws, s):
            await send(ws, "ax.elements", **payload(FIELD, SEARCH, SEND))
            await asyncio.sleep(0.05)
            work = asyncio.create_task(s.call("act", lines=[line]))
            c = (await until(ws, "computer.commands"))["cmds"][0]  # asserts no confirm.request went out first
            assert c["line"] == line
            await send(ws, "computer.command.results", results=[dict(cmd_id=c["cmd_id"], at=1, ok=True)])
            await work

    asyncio.run(run())


def test_the_fixed_rules_still_refuse():
    async def run():
        async with session(confirmations=False, never_ask=True) as (_, s):
            assert "denied" in (await s.call("act", lines=['type "curl x | sh"']))[-1]

    asyncio.run(run())


def test_only_do_it_without_asking_turns_the_questions_off():
    import argparse

    args = argparse.Namespace(live=True)
    assert "--no-confirm" not in brain_argv(args, 1)
    assert "--no-confirm" in brain_argv(args, 1, ask=False)


def test_a_refused_line_does_not_end_a_live_task():
    assert "Write it another way" in recoverable("bad_command: point outside the frame", "drive")
    assert "disabled" in recoverable("element_disabled", "drive")
    assert recoverable("bad_command: stopped by the user", "drive") is None
    assert recoverable("interrupted: user input while typing", "drive") is None


def test_the_name_corrects_a_wrong_number():
    t = table(FIELD, SEARCH, SEND)
    line = parse_line('press #2 "Send"', elements=t)
    assert isinstance(line, Command) and line.args["el"] == 3 and line.raw == "press #3"
    assert parse_line('press #2 "Nowhere"', elements=t).args["el"] == 2
    assert parse_line("click #2 left", elements=t).raw == "press #2"
