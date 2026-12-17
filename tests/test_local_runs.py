"""What a run with a model on this computer depends on: short lines that are
sent as they were meant, and a server that is still loading."""

import asyncio
import json
import socket

import httpx
import pytest

from freeflow import server
from freeflow.act import windows
from freeflow.commands import parse_line, verb_of
from freeflow.providers import _http
from freeflow.server.dispatch import _as_sent, strokes


def typed(line):
    return parse_line(line).args["text"]


def test_a_windows_path_is_typed_as_it_was_written():
    assert typed(r'type "C:\new\table.txt"') == r"C:\new\table.txt"
    assert typed(r'type "C:\\new\\table.txt"') == r"C:\new\table.txt"
    assert typed(r'type "cd D:\temp\n"') == "cd D:\\temp\n", "the Return at the end stays one"
    assert typed(r'type "Plan B:\nbuy milk"') == "Plan B:\nbuy milk"
    assert typed(r'type "one\ntwo"') == "one\ntwo"


def test_the_verb_of_a_line_that_does_not_parse():
    assert verb_of("click somewhere") == "click"
    assert verb_of("  SCROLL up") == "scroll"
    assert verb_of("12 34") == ""


def test_the_wheel_turns_by_whole_notches():
    assert [windows._wheel(n) for n in (1, 3, -3, 10)] == [120, 120, -120, 360]


def test_keys_go_to_the_client_by_the_names_that_were_checked(monkeypatch):
    monkeypatch.setattr("freeflow.act.keys.sys.platform", "win32")
    assert _as_sent(parse_line("press ctrl+delete"), "windows") == "press ctrl+forwarddelete"
    assert _as_sent(parse_line("press backspace"), "windows") == "press backspace"
    monkeypatch.setattr("freeflow.act.keys.sys.platform", "darwin")
    assert _as_sent(parse_line("press cmd+backspace"), "macos") == "press cmd+backspace"


def test_the_strokes_of_one_drawing():
    assert strokes(parse_line("drag 1 2 3 4"))
    assert not strokes(parse_line("click 1 2"))


def test_control_files_of_brains_that_are_gone_are_removed(tmp_path):
    with socket.socket() as used:
        used.bind(("127.0.0.1", 0))
        used.listen()
        port = used.getsockname()[1]
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            free = s.getsockname()[1]
        for p in (port, free):
            (tmp_path / f"control-{p}.json").write_text(json.dumps({"port": p}))
        (tmp_path / "control-odd.json").write_text("{")
        server._sweep(tmp_path)
    assert {p.name for p in tmp_path.iterdir()} == {f"control-{port}.json", "control-odd.json"}


def answers(monkeypatch, *codes):
    """A server that gives these answers, one after the other."""
    left = list(codes)
    transport = httpx.MockTransport(lambda request: httpx.Response(left.pop(0), text="Loading model"))
    monkeypatch.setattr(_http, "client", lambda base_url="": httpx.AsyncClient(transport=transport))
    monkeypatch.setattr(_http, "LOADING_EVERY_S", 0.0)
    return left


async def ask(url):
    async with _http._post(url, {}, {}, "") as resp:
        return resp.status_code


def test_a_server_that_loads_its_model_is_waited_for(monkeypatch):
    left = answers(monkeypatch, 503, 503, 200)
    assert asyncio.run(ask("http://127.0.0.1:8080/v1/chat/completions")) == 200
    assert not left


def test_a_cloud_service_is_not_waited_for(monkeypatch):
    answers(monkeypatch, 503, 200)
    with pytest.raises(_http.ProviderError, match="503"):
        asyncio.run(ask("https://example.com/v1/chat/completions"))
