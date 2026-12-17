"""Golden verdicts of the safety gate.

tests/fixtures/gate_cases.json holds the gate's verdict for thousands of rule
inputs (deny texts, shortcuts, held keys, per platform). This test runs each
one again, so a change to the rules that moves any verdict fails here and has
to be made on purpose. The code point sweeps depend on the Unicode tables, so
each code point is checked when this Python reads it the way the fixture's
Python (3.13) did.
"""

from __future__ import annotations

import json
from functools import lru_cache
from pathlib import Path

from brain_host import as_brain_host

from freeflow.commands import Command
from freeflow.safety import gate as g

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "tests/fixtures/gate_cases.json"
REGENERATE = "if the change is meant, update the cases in tests/fixtures/gate_cases.json"


@lru_cache(maxsize=1)
def fixture() -> dict:
    return json.loads(FIXTURE.read_text(encoding="utf-8"))


def _gate(platform: str, gate_held: list[str], mode: str) -> g.SafetyGate:
    gate = g.SafetyGate(platform=platform, mode=mode)
    gate.held = set(gate_held)
    return gate


def _command(c: dict) -> Command:
    return Command(c["verb"], {k: v for k, v in c.items() if k != "verb"}, raw="")


def test_every_text_gets_the_same_deny_verdicts():
    bad = []
    for case in fixture()["texts"]:
        text, flags = case[0], case[1]
        n = g.normalize_for_deny(text)
        want_n = case[2] if len(case) > 2 else text
        got = int(bool(g.DENY_TEXT.search(n))) | int(g.windows_deny(text)) << 1
        if n != want_n or got != flags:
            bad.append((text, flags, got))
    assert not bad, f"{len(bad)} texts changed verdict; {REGENERATE}: {bad[:5]}"
    assert len(fixture()["texts"]) > 5_000


def test_every_rule_case_gets_the_same_verdict(monkeypatch):
    # The rule layer reads parsed commands only, so the brain's own OS does
    # not change a verdict; each gate is still built under a matching host.
    bad = []
    for c in sorted(fixture()["cases"], key=lambda c: c["p"]):
        p, gh, cmd, h = c["p"], c.get("g", []), c["c"], c.get("h", [])
        as_brain_host(monkeypatch, p)
        v = _gate(p, gh, "mutating").rule_check(_command(cmd), list(h))
        got = None if v is None else [v.action, v.reason]
        r = int(_gate(p, gh, "mutating").needs_risk_check(_command(cmd), list(h)))
        o = int(_gate(p, gh, "off").needs_risk_check(_command(cmd), list(h)))
        x = _confirmations_off(p, gh, cmd, h)
        if [got, r, o, x] != [c["v"], c["r"], c["o"], c.get("x")]:
            bad.append((c, got, r, o, x))
    assert not bad, f"{len(bad)} cases changed; {REGENERATE}: {bad[:5]}"
    assert sum("x" in c for c in fixture()["cases"]) > 300, "the quit and close cases are missing"


OFF_REASON = "risk 0.90 >= 0.5"  # the generator's confirm verdict


def _confirmations_off(p: str, gate_held: list[str], cmd: dict, held: list[str]) -> str | None:
    """A confirm with confirmations off: the reason when it still asks (a
    quit or close shortcut), None when it runs."""
    gate = g.SafetyGate(platform=p, confirmations=False)
    gate.held = set(gate_held) | set(held)
    v = gate.ordered_verdict(_command(cmd), g.Verdict("confirm", OFF_REASON))
    if v.action == "allow" and v.reason == OFF_REASON + " (confirmations off)":
        return None
    return v.reason if v.action == "confirm" else f"{v.action}: {v.reason}"


def test_reported_held_names_are_unchanged(monkeypatch):
    """server/dispatch.py's `_reported_name` (the generator runs it from its
    source) on the Mac and on Windows. The code point sweeps are compared in
    full only on the fixture's Unicode version; elsewhere below U+0530."""
    import unicodedata

    from freeflow.act import keys
    from freeflow.server.dispatch import _reported_name

    def name(n: str, windows: bool) -> str:
        monkeypatch.setattr(keys, "sys", type("S", (), {"platform": "win32" if windows else "darwin"}))
        return _reported_name(n)

    f = fixture()
    rep = f["reported"]
    assert len(rep["names"]) > 500
    for n in rep["names"]:
        want_win = n[2] if len(n) > 2 else n[1]
        assert (name(n[0], False), name(n[0], True)) == (n[1], want_win), n
    changed = {cp: s for cp, s in rep["chars"]}
    same_unicode = unicodedata.unidata_version == f["unidata"]
    cps = [cp for a, b in f["domain"] for cp in range(a, b + 1)]
    for i, cp in enumerate(cps):
        if not same_unicode and cp >= 0x530:
            continue
        ch = chr(cp)
        assert name(ch, False) == changed.get(cp, ch), hex(cp)
        pad = bool(int(rep["pad"][i // 4], 16) >> (i % 4) & 1)
        assert (name(f"{ch}ctrl{ch}", False) == "control") == pad, hex(cp)
