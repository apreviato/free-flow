"""A task ends once its result was seen, apps are opened by the names this
computer has, and a name that finds nothing is not the end of the task."""

import asyncio
from datetime import date

import pytest

from freeflow.brain.prompt import computer_prompt, system_prompt, this_computer
from freeflow.decide.local import LocalDecider
from freeflow.server.dispatch import recoverable
from test_brain import make


def run(script, **cfg):
    brain, provider, _, _ = make(script, decider=LocalDecider(), **{"max_turns": 4, "dry_run": False, **cfg})

    async def quiet():
        pass

    brain._quiet = quiet
    return asyncio.run(brain.run("open it")), brain, provider


def test_done_written_with_the_action_is_not_taken_unseen():
    result, brain, _ = run(['click 10 10\ndone "opened"\n', 'done "it is open"\n'])
    assert (result.status, result.summary, result.turns) == ("done", "it is open", 2)
    # The client is told once, so nothing is shown or spoken too early.
    assert [t.command for t in result.timings if t.command.startswith("done")][-1] == 'done "it is open"'


def test_the_first_way_failed_so_it_takes_another():
    result, _, _ = run(['click 10 10\ndone "opened"\n', "click 20 20\n", 'done "ok"\n'])
    assert (result.status, result.turns) == ("done", 3)


@pytest.mark.parametrize("cfg", [{"dry_run": True}, {"max_turns": 1}])
def test_a_preview_and_the_last_turn_end_as_written(cfg):
    result, _, _ = run(['click 10 10\ndone "ok"\n'], **cfg)
    # Without another turn nobody saw the result, and that is what it says.
    assert (result.status, result.turns) == ("done" if cfg.get("dry_run") else "unverified", 1)


def test_the_prompt_names_the_computers_language():
    text = computer_prompt("Windows 11", "it_IT", "windows", date(2026, 12, 16))
    assert "Windows 11" in text and "Wednesday 16 December 2026" in text and "Its language is Italian" in text
    assert "notepad" in text
    assert "Its language" not in computer_prompt("Linux", "", "linux", date(2026, 12, 16))


@pytest.mark.parametrize("platform", ["windows", "linux"])
def test_the_apps_replace_the_start_menu(platform):
    text = system_prompt(platform=platform, opens_apps=True, computer=this_computer(platform, ["Blocco note", "Paint"]))
    assert "Blocco note, Paint." in text and 'open "Name"' in text
    assert "To open an app, write all" not in text
    assert 'open "Name"' not in system_prompt(platform=platform)


def test_a_name_that_finds_nothing_goes_back_to_the_model():
    hint = recoverable("open_not_found: Blocco note, Paint", "drive")
    assert "Blocco note, Paint" in hint
    assert recoverable("off_target_app", "drive") is None
