"""Use the configured language for each utterance, including on a warm model."""

import asyncio
import sys
from types import SimpleNamespace
from unittest.mock import MagicMock

import pytest

from freeflow.audio import local_speech
from freeflow.audio.stt import make_stt
from freeflow.config import Config

CANARY = "canary:180m-flash"
PCM = bytes(6400)


@pytest.fixture
def runtime(monkeypatch):
    # A long enough wave for the recognizer, without the optional ONNX dependencies.
    numpy = MagicMock()
    wave = numpy.frombuffer.return_value.astype.return_value.__truediv__.return_value
    wave.__len__.return_value = len(PCM) // 2
    asr = MagicMock()
    asr.load_model.return_value.recognize.return_value = "test"
    monkeypatch.setitem(sys.modules, "numpy", numpy)
    monkeypatch.setitem(sys.modules, "onnx_asr", asr)
    monkeypatch.setitem(sys.modules, "onnxruntime", MagicMock())
    monkeypatch.setattr(local_speech, "_model", None)
    monkeypatch.setattr(local_speech, "problem", lambda _: None)
    monkeypatch.setenv("FREEFLOW_SPEECH_LANGUAGE", "en")
    return asr


def recognize(spec, code):
    stt = make_stt(spec, Config(stt_language=code))
    return asyncio.run(stt.transcribe(PCM, local_speech.RATE))


@pytest.mark.parametrize(
    "code,expected", [("fr-FR", "fr"), ("ES", "es"), ("de_DE", "de"), ("auto", "en"), ("ja", "en")]
)
def test_canary_uses_supported_language_or_system_default(runtime, code, expected):
    assert recognize(CANARY, code) == "test"
    assert runtime.load_model.return_value.recognize.call_args.kwargs["language"] == expected


def test_preloaded_model_does_not_keep_another_requests_language(runtime):
    local_speech._run(CANARY, None)
    for code in ("fr", "es", "", "fr"):
        recognize(CANARY, code)
    assert runtime.load_model.call_count == 1
    calls = runtime.load_model.return_value.recognize.call_args_list
    assert [call.kwargs["language"] for call in calls] == ["fr", "es", "en", "fr"]


@pytest.mark.parametrize("code,expected", [("fr", {"language": "fr"}), ("", {})])
def test_whisper_is_told_the_one_language_the_user_speaks(runtime, code, expected):
    assert recognize("whisper:small", code) == "test"
    kwargs = runtime.load_model.return_value.recognize.call_args.kwargs
    assert {k: v for k, v in kwargs.items() if k == "language"} == expected


def test_whisper_chooses_only_among_the_languages_the_user_speaks():
    np = pytest.importorskip("numpy")
    scores = np.zeros((1, 1, 4))
    scores[0, -1] = [9, 1, 2, 0]  # <|en|> is likeliest, but the user does not speak it
    inner = SimpleNamespace(
        _tokens={"<|en|>": 0, "<|pt|>": 1, "<|it|>": 2},
        _encode=lambda wave, n: "encoded",
        _detect_lang_input=None,
        _create_state=dict,
        _decode=lambda *_: (scores, {}),
        _transcribe_input=np.array([[7, 0, 8]]),
        _decoding=lambda encoded, start: start,
        _decode_tokens=lambda tokens: SimpleNamespace(text=f" language {tokens[1]}"),
    )
    model = local_speech.Model.__new__(local_speech.Model)
    model.np, model.asr = np, SimpleNamespace(asr=inner)
    assert model._whisper(np.zeros(16000), ("pt", "it")) == "language 2"


def spoken(text, score, start=0.0):
    words = text.split()
    at = [start + i for i in range(len(words))]
    return SimpleNamespace(text=text, tokens=[f" {w}" for w in words], timestamps=at, logprobs=[score] * len(words))


class Parakeet:
    def __init__(self, plain, guided):
        self.plain, self.guided, self.batches = plain, guided, []

    def with_timestamps(self):
        return self

    def recognize(self, waves, sample_rate):
        if not isinstance(waves, list):
            return self.plain
        self.batches.append(len(waves))
        return self.guided


def parakeet(plain, guided):
    model = local_speech.Model.__new__(local_speech.Model)
    model.np, model.spec, model.options = pytest.importorskip("numpy"), "parakeet:v3", {}
    model.asr = Parakeet(plain, guided)
    return model


def test_an_unsure_sentence_is_read_again_in_the_users_languages():
    # What stands before the end of the guide is the guide's own text.
    guided = [spoken("Abra A pila", -0.8, 2.5), spoken("Scrivi che arrivo alle nove", -0.05, 20)]
    model = parakeet(spoken("Screaming at you while you're not", -0.6), guided)
    reading = model.transcribe(bytes(32000), 16000, ("pt", "it"))
    assert reading.text == "Scrivi che arrivo alle nove" and reading.sure
    assert model.asr.batches == [2], "one batch, one guide for each language"


def test_a_sure_sentence_and_one_under_way_are_read_once():
    sure = parakeet(spoken("Abra o bloco de notas", -0.1), [])
    assert sure.transcribe(bytes(32000), 16000).text == "Abra o bloco de notas"
    half = parakeet(spoken("Okay the block", -0.7), [])
    assert not half.transcribe(bytes(32000), 16000, again=False).sure
    assert sure.asr.batches == half.asr.batches == []


def test_a_reading_that_drops_most_of_the_words_does_not_win():
    model = parakeet(spoken("Open notepad and write hello", -0.5), [spoken("note", -0.01, 20), spoken("", 0)])
    assert model.transcribe(bytes(32000), 16000, ("pt", "it")).text == "Open notepad and write hello"


def test_every_language_of_the_guides_has_one():
    pytest.importorskip("numpy")
    assert set(local_speech._guides()) == {"de", "en", "es", "fr", "it", "nl", "pl", "pt"}
