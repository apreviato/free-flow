"""A task that is acted on while it is still being said, and a model on this
computer that reads the screen before the task is written."""

import array
import asyncio
import io
import json
import math

import pytest
from PIL import Image, ImageDraw

from test_server import ack, client, frame, send, until

from freeflow.audio.local_speech import LocalTranscription, Reading
from freeflow.audio.stt import FakeSTT
from freeflow.brain.prompt import build_context
from freeflow.capture.gate import alike
from freeflow.config import Config
from freeflow.desktop import Dictation, listen
from freeflow.providers.fake import FakeProvider
from freeflow.server import session as session_module
from freeflow.types import Frame

RATE = 16000


def sound(seconds, loud=True):
    n = int(RATE * 0.03)
    wave = array.array("h", [int(9000 * math.sin(i / 5)) if loud else 0 for i in range(n)]).tobytes()
    return [(wave, RATE)] * round(seconds / 0.03)


async def microphone(*parts):
    for chunk in [c for part in parts for c in part]:
        await asyncio.sleep(0)  # transcriptions run between chunks
        yield chunk


class ScriptedSTT(FakeSTT):
    """Says the next line each time it is asked."""

    def __init__(self, *lines):
        self.lines, self.seconds = list(lines), []

    async def transcribe(self, pcm, rate):
        self.seconds.append(len(pcm) / 2 / rate)
        return self.lines.pop(0) if self.lines else ""


def hear(monkeypatch, stt, *parts, **cfg):
    said = []
    monkeypatch.setattr("freeflow.audio.stt.make_stt", lambda *_: stt)

    async def go():
        return await listen(
            Config(stt="fake:x", **cfg), asyncio.Event(), microphone(*parts), lambda **kw: said.append(kw)
        )

    code = asyncio.run(go())
    return code, [s for s in said if "level" not in s]


def test_the_task_goes_at_the_first_pause_and_grows_after_it(monkeypatch):
    stt = ScriptedSTT("Open the notes.", "And write hello.")
    code, said = hear(
        monkeypatch, stt, sound(0.5, False), sound(1), sound(0.8, False), sound(1), sound(2.5, False), stt_early="off"
    )
    assert code == 0
    assert [s["go"] for s in said if "go" in s] == ["Open the notes.", "Open the notes. And write hello."]
    assert said[-1] == {"text": "Open the notes. And write hello."}
    assert len(stt.seconds) == 2 and max(stt.seconds) < 2, "each stretch is written once"


def test_a_long_sentence_goes_before_its_end_without_its_unsure_words():
    said = []
    stt = ScriptedSTT(
        "open the", "open the notes and", "open the notes and right hel", "Open the notes and write hello."
    )
    d = Dictation(stt, lambda **kw: said.append(kw), partials=True)

    async def go():
        for _ in range(3):
            await d.partial(b"", RATE)
        await d.finish(b"", RATE)

    asyncio.run(go())
    assert [s["go"] for s in said if "go" in s] == ["open the notes and", "Open the notes and write hello."]
    assert said[0] == {"heard": "open the"}


class UnsureSTT(LocalTranscription):
    """A model on this computer, with how sure it is of each reading."""

    def __init__(self, *readings):
        super().__init__("parakeet:v3")
        self.readings, self.again = list(readings), []

    async def read(self, pcm, rate, *, again=True):
        self.again.append(again)
        return self.readings.pop(0)


def test_a_guess_is_neither_shown_nor_acted_on_while_speaking():
    said = []
    stt = UnsureSTT(Reading("Okay the block now", -0.8), Reading("Apri il blocco note.", -0.1))
    d = Dictation(stt, lambda **kw: said.append(kw), partials=True)

    async def go():
        await d.partial(b"", RATE)
        assert said == []
        await d.finish(b"", RATE)

    asyncio.run(go())
    assert said == [{"heard": "Apri il blocco note."}, {"go": "Apri il blocco note."}]
    assert stt.again == [False, True]


def test_a_task_that_was_only_guessed_is_asked_for_again(monkeypatch):
    stt = UnsureSTT(Reading("I'll get more con.", -0.9))
    code, said = hear(monkeypatch, stt, sound(1), sound(2.5, False), stt_early="off")
    assert code == 1 and "I'll get more con." in said[-1]["error"]
    assert not any("go" in s or "text" in s for s in said)


def test_stop_said_at_the_end_stops(monkeypatch):
    stt = ScriptedSTT("Open the notes.", "Stop.")
    code, said = hear(monkeypatch, stt, sound(1), sound(0.8, False), sound(0.6), sound(2, False), stt_early="off")
    assert code == 0 and said[-1] == {"stop": True} and not any("text" in s for s in said)


def test_silence_and_failures_are_told(monkeypatch):
    code, said = hear(monkeypatch, ScriptedSTT(), sound(13, False))
    assert code == 1 and said[-1] == {"error": "No speech was heard"}

    class Broken(FakeSTT):
        async def transcribe(self, pcm, rate):
            raise RuntimeError("no speech server")

    code, said = hear(monkeypatch, Broken("x"), sound(1), sound(2, False), stt_early="off")
    assert code == 1 and said[-1] == {"error": "no speech server"}


def test_the_button_again_writes_down_what_was_said(monkeypatch):
    """While the microphone waits for its next sound, as it nearly always does."""
    said = []
    monkeypatch.setattr("freeflow.audio.stt.make_stt", lambda *_: ScriptedSTT("Open the notes."))

    async def go():
        stop = asyncio.Event()

        async def talking():
            for chunk in sound(1):
                yield chunk
            asyncio.get_running_loop().call_later(0.05, stop.set)
            await asyncio.sleep(60)

        return await listen(Config(stt="fake:x", stt_early="off"), stop, talking(), lambda **kw: said.append(kw))

    assert asyncio.run(asyncio.wait_for(go(), 20)) == 0
    assert said[-1] == {"text": "Open the notes."} and not any("error" in s for s in said)


def test_a_microphone_without_sound_is_told_and_never_called_open(monkeypatch):
    said = []
    monkeypatch.setattr("freeflow.audio.stt.make_stt", lambda *_: ScriptedSTT())
    monkeypatch.setattr("freeflow.desktop.SOUND_S", 0.1)

    async def mute():
        await asyncio.sleep(60)
        yield b"", RATE

    async def go():
        return await listen(Config(stt="fake:x"), asyncio.Event(), mute(), lambda **kw: said.append(kw))

    assert asyncio.run(asyncio.wait_for(go(), 20)) == 1
    assert len(said) == 1 and "sends no sound" in said[0]["error"]


# ------------------------------------------------------------- the running task
def scripted(monkeypatch, planner):
    monkeypatch.setattr("freeflow.server.session.get_provider", lambda *_: planner)


def test_done_waits_for_the_end_of_the_sentence(monkeypatch):
    planner = FakeProvider(script=['press win\ndone "opened"\n', 'type "hi"\ndone "all"\n'])
    scripted(monkeypatch, planner)

    async def run():
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="open the notes", more=True)
            c = (await until(ws, "computer.commands"))["cmds"][0]
            assert c["line"] == "press win"
            await ack(ws, c)
            c = (await until(ws, "computer.commands"))["cmds"][0]
            assert c["line"].startswith("done")
            await ack(ws, c)
            await asyncio.sleep(0.3)
            assert s.turn_busy(), "the user is still speaking"
            await send(ws, "input.text.append", text="open the notes and write hi", more=False)
            c = (await until(ws, "computer.commands"))["cmds"][0]
            assert c["line"] == 'type "hi"'
            await ack(ws, c)
            await ack(ws, (await until(ws, "computer.commands"))["cmds"][0])
            done = await until(ws, "task.updated", state="done")
            assert done["title"] == "open the notes and write hi"
            assert s._history == [] or s._history[-1][2] == "open the notes and write hi"

    asyncio.run(run())
    first, second = (c["messages"][-1].content for c in planner.calls)
    assert "still speaking" in first and "Task: open the notes\n" in first
    assert "still speaking" not in second and "Task: open the notes and write hi\n" in second


def test_the_end_of_the_sentence_alone_ends_the_task(monkeypatch):
    planner = FakeProvider(script=['done "opened"\n'])
    scripted(monkeypatch, planner)

    async def run():
        async with client() as (ws, _):
            await send(ws, "input.text.append", text="open the notes", more=True)
            await ack(ws, (await until(ws, "computer.commands"))["cmds"][0])
            await send(ws, "input.text.append", text="open the notes", more=False)
            await until(ws, "task.updated", state="done")

    asyncio.run(run())
    assert len(planner.calls) == 1, "the same words are planned once"


def test_an_instant_command_waits_for_the_end_of_the_sentence(monkeypatch):
    planner = FakeProvider(script=['done "x"\n'])
    scripted(monkeypatch, planner)

    async def run():
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="scroll down", more=True)
            c = (await until(ws, "computer.commands"))["cmds"][0]
            assert c["line"].startswith("done"), "the model got it, not the shortcut"

    asyncio.run(run())


# ------------------------------------------------------- reading the screen first
def screen(*marks):
    img = Image.new("RGB", (1024, 640), "white")
    draw = ImageDraw.Draw(img)
    draw.rectangle((100, 100, 500, 400), fill="navy")
    for box in marks:
        draw.rectangle(box, fill="black")
    buf = io.BytesIO()
    img.save(buf, "JPEG", quality=80)
    return Frame(buf.getvalue(), 1024, 640, 0.0)


def test_a_caret_or_a_clock_is_the_same_screen_and_a_dialog_is_not():
    assert alike(screen(), screen((700, 500, 702, 520), (950, 620, 980, 632)))
    assert not alike(screen(), screen((600, 200, 800, 330)))
    assert not alike(screen(), Frame(b"not a picture", 1024, 640, 0.0))


@pytest.mark.parametrize("local", [True, False])
def test_a_local_model_reads_the_screen_before_the_task(monkeypatch, local):
    planner = FakeProvider(script=["", 'done "x"\n'])
    scripted(monkeypatch, planner)
    monkeypatch.setattr(session_module.egress, "is_local", lambda *_: local)

    async def run():
        async with client(capabilities=["waits"]) as (ws, s):
            if s.warming:
                await s.warming
            assert len(planner.calls) == int(local), "only a model on this computer"
            await ws.send(frame(18))
            await send(ws, "input.text.append", text="say hi")
            c = (await until(ws, "computer.commands"))["cmds"][0]
            assert c["seq"] == (17 if local else 18), "the picture it already read"
            await ack(ws, c)
            await until(ws, "task.updated", state="done")

    asyncio.run(run())
    if local:
        before, after = (c["messages"] for c in planner.calls)
        assert before[0].content == after[0].content, "the same instructions"
        assert after[1].content.startswith(before[1].content)


def test_a_client_that_does_not_wait_gets_no_early_request(monkeypatch):
    planner = FakeProvider(script=['done "x"\n'])
    scripted(monkeypatch, planner)

    async def run():
        async with client() as (_, s):
            await asyncio.sleep(0.05)
            assert s.warming is None and not planner.calls

    asyncio.run(run())


def test_the_context_says_that_the_user_still_speaks():
    parts = dict(task="t", frame=screen(), turn=1, max_turns=2, held="none", confirmed=[], feedback=[])
    assert "still speaking" in build_context(**parts, more=True) and "still speaking" not in build_context(**parts)
    json.dumps(build_context(**parts, more=True))
