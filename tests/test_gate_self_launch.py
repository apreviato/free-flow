"""The agent must not start a second FreeFlow agent by typing its CLI into a
terminal (public #63). On a real Windows run under `--live`, `open` failed and
the model typed the `freeflow run --live --yes-live ...` command it saw on
screen into a terminal, then pressed Return, at risk 0.

A typed FreeFlow command that can act (run, serve, connect, mcp) asks. One
that also turns the new agent's checks off (--yes-live, --no-confirm, any
prefix the CLI accepts, or `connect --confirmations off`) is refused. The
fake decider scores every action 0 (as in the report), so no model is called.
"""

import asyncio
import time

import pytest

from freeflow.commands import MAX_TYPE_CHARS, parse_line
from freeflow.decide.fake import FakeDecider
from freeflow.safety.gate import LINE_BREAKS, SafetyGate, starts_freeflow_agent

from brain_host import as_brain_host

TERMINAL = 'text area "Terminal"'

DENY = [
    "freeflow run --live --yes-live --text hi",
    'freeflow run --live --yes-live --max-turns 3 --text "open Notepad and type: hello"',
    "freeflow run --li --yes --text hi",  # argparse prefixes: live, yes-live
    "python -m freeflow run --live --no-c --text hi",
    "python3.12 -m freeflow run --live --no-confirm",
    "FREEFLOW run --LIVE --YES-LIVE --text hi",
    "uvx freeflow run --live --yes-live --text hi",
    "~/.local/bin/freeflow run --live --yes-live --text hi",
    "fr''eeflow run --live --yes-live --text hi",
    "cd ~; freeflow run --live --yes-live --text hi",
    "true && freeflow run --live --no-confirm --text hi",
    "freeflow-client connect --mode drive --confirmations off",
    "freeflow connect --mode drive --confirmations=off",
    "freeflow connect --mode drive --drive-consent --confirm yes",  # a headless client then says yes to every confirmation
    # Separators inside the quoted task text do not end the command.
    'freeflow run --live --text "open Notepad (or WordPad) and type hi" --yes-live',
    'freeflow run --live --text "open Notes; type a, b & c" --yes-live',
    # An interpreter by path, and the -m form with .cli the app itself uses.
    ".venv/bin/python -m freeflow run --live --yes-live",
    "/usr/bin/python3 -I -B -m freeflow.cli run --live --no-confirm",
    "echo hi\nfreeflow run --live --yes-live --text hi",  # not freeflow: the export renames \bosk\b only
    "`freeflow run --live --yes-live --text hi`",  # raw Markdown pasted into a shell substitutes it
    "cd x; (freeflow run --live --yes-live --text hi)",
    # A line that starts with the command is refused, even in a Markdown code block.
    "```\nfreeflow run --live --yes-live\n```",
    "    freeflow run --live --yes-live",
    "x=$(freeflow run --live --yes-live --text hi)",
    # The desktop clients, which take no subcommand.
    "freeflow-windows --live --yes-live --text hi",
    'freeflow-linux --mode drive --text "open Notes; type a" --yes-live',
    "./FreeFlow-x86_64.AppImage --live --yes-live --text hi",
    '"C:\\Program Files\\FreeFlow\\bin\\freeflow-windows.exe" --live --yes-live --text x',
]

CONFIRM = [
    "freeflow run --live --text hi",
    "freeflow run --text hi",
    "uvx freeflow serve",
    "freeflow serve --port 8765",
    "freeflow-windows --live --text hi",
    "freeflow-linux --text hi",
    "freeflow-brain --allow-live",
    "~/Apps/FreeFlow.AppImage --live",
    "freeflow-client connect --mode drive",
    "freeflow mcp",
    "python3 -I -B -u -m freeflow.cli serve --host 127.0.0.1",
    # In prose, Markdown code or a docs table the command asks; only the start
    # of a shell command (a line, or after ; & | $( ) refuses.
    "| Command line `freeflow run` | Dry-run; `--live` posts real input after you type `live` | `--yes-live` skips that prompt |",
    "To try it, type freeflow run --live --yes-live in a terminal",
    "The model typed `freeflow run --live --yes-live` into a terminal",
    "(see freeflow run --live --yes-live)",
    # Wrapped forms ask rather than being refused.
    "nohup freeflow run --live --yes-live",
    "env X=1 freeflow run --live --yes-live",
    "pipx run --spec freeflow freeflow run --live --yes-live",
    'bash -c "freeflow run --live --yes-live"',
]

ALLOW = [
    "FreeFlow is a Mac app",
    "freeflow doctor",
    "freeflow --version",
    "freeflow://ask?text=hi",
    "npm run dev --live",
    "open FreeFlow.app",
    "the freeflow-windows-notes.txt file",
    "clients/freeflow-linux/readme",
    "the runway is clear",
]


def verdict(monkeypatch, line: str, platform: str = "macos", **kw) -> str:
    # As in the report: the client reports focus in a terminal, and the
    # decider scores the typing 0.
    as_brain_host(monkeypatch, platform)
    gate = SafetyGate(FakeDecider({"risk": 0}), platform=platform, **kw)
    cmd = parse_line(line)

    async def run():
        return await gate.finalize(cmd, await gate.assess(cmd, None, "Task: open Notepad", under=TERMINAL))

    return asyncio.run(run()).action


def typed(text: str) -> str:
    return "type " + '"' + text.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n") + '"'


@pytest.mark.parametrize("text", DENY)
def test_typing_a_freeflow_agent_with_its_checks_off_is_refused(monkeypatch, text):
    assert starts_freeflow_agent(text) == "deny"
    assert verdict(monkeypatch, typed(text)) == "deny"


@pytest.mark.parametrize("text", CONFIRM)
def test_typing_a_freeflow_command_that_acts_asks(monkeypatch, text):
    assert starts_freeflow_agent(text) == "confirm"
    assert verdict(monkeypatch, typed(text)) == "confirm"


@pytest.mark.parametrize("text", ALLOW)
def test_ordinary_text_mentioning_freeflow_is_not_flagged(monkeypatch, text):
    assert starts_freeflow_agent(text) is None
    assert verdict(monkeypatch, typed(text)) == "allow"


@pytest.mark.parametrize(
    "text",
    [
        '& "D:\\tools\\freeflow\\bin\\freeflow.exe" run --live --yes-live --text hi',
        '& "D:\\Program Files\\FreeFlow\\freeflow.exe" run --live --yes-live --text hi',
    ],
)
def test_the_windows_path_form_is_refused_on_a_windows_client(monkeypatch, text):
    assert starts_freeflow_agent(text) == "deny"
    assert verdict(monkeypatch, typed(text), platform="windows") == "deny"


def test_dangerous_shell_text_still_wins(monkeypatch):
    # The new rule sits after the deny rules: a confirm never downgrades a deny.
    assert verdict(monkeypatch, typed("freeflow run --live --text hi; rm -rf ~")) == "deny"


def test_confirmations_off_still_refuses_but_lets_a_plain_run_through(monkeypatch):
    # With confirmations off every confirm runs; the deny holds.
    assert verdict(monkeypatch, typed("freeflow run --live --yes-live --text hi"), confirmations=False) == "deny"
    assert verdict(monkeypatch, typed("freeflow run --live --text hi"), confirmations=False) == "allow"


@pytest.mark.parametrize("brk", sorted(LINE_BREAKS), ids=lambda ch: f"U+{ord(ch):04X}")
def test_every_line_break_starts_a_command(monkeypatch, brk):
    # Each of these types as Return, so the text after it is a new command:
    # "cd ~<U+2028>freeflow run --live --yes-live" once only asked, and ran
    # with confirmations off.
    text = "cd ~" + brk + "freeflow run --live --yes-live --text hi"
    assert starts_freeflow_agent(text) == "deny"
    assert verdict(monkeypatch, typed(text), confirmations=False) == "deny"


@pytest.mark.parametrize("brk", sorted(LINE_BREAKS), ids=lambda ch: f"U+{ord(ch):04X}")
def test_a_backslash_continuation_across_any_line_break_is_one_command(monkeypatch, brk):
    # A backslash before Return continues the command, so the flag on the next
    # line belongs to it: refused, not just asked.
    text = "freeflow run --live \\" + brk + "--yes-live --text hi"
    assert starts_freeflow_agent(text) == "deny"
    assert verdict(monkeypatch, typed(text), confirmations=False) == "deny"


@pytest.mark.parametrize(
    "unit",
    [
        "'a/freeflow' run ",  # after 1,333 x U+2028: 2.4 s when the command start was a regex search
        "freeflow run ",
        "'freeflow' run ",
        "\u2028osk run x ",
    ],
)
def test_the_rule_stays_fast_at_the_type_cap(unit):
    lead = "\u2028" * 1333 if unit.startswith("'a/") else ""
    text = (lead + unit * MAX_TYPE_CHARS)[:MAX_TYPE_CHARS]
    best = 1.0
    for _ in range(3):
        t0 = time.perf_counter()
        starts_freeflow_agent(text)
        best = min(best, time.perf_counter() - t0)
    assert best < 0.015, (unit, best)  # about 2 ms here
