"""Fetching the voice that reads the model's words aloud."""

import hashlib
import io
import json
import zipfile

import httpx
import pytest

from freeflow import spoken
from freeflow.audio import piper
from freeflow.audio.local_speech import LocalSpeechError
from freeflow.cli import main

VOICE = b"a voice"
CONFIG = json.dumps({"phoneme_id_map": {"a": [1], "aɪ": [2]}}).encode()


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def archive() -> bytes:
    packed = io.BytesIO()
    with zipfile.ZipFile(packed, "w") as z:
        z.writestr("piper/piper.exe", "program")
        z.writestr("piper/piper", "program")
    return packed.getvalue()


@pytest.fixture
def web(tmp_path, monkeypatch):
    """A small Piper and one voice; what is asked for is written down."""
    monkeypatch.setenv("FREEFLOW_MODELS_DIR", str(tmp_path))
    program = archive()
    monkeypatch.setattr(piper, "program", lambda: ("piper.zip", len(program), sha(program)))
    monkeypatch.setattr(piper, "VOICES", {"it-IT": ("it/paola.onnx", len(VOICE), sha(VOICE), sha(CONFIG))})
    files = {"piper.zip": program, "paola.onnx": VOICE, "paola.onnx.json": CONFIG}
    asked = []

    def answer(request):
        name = request.url.path.rsplit("/", 1)[1]
        asked.append(name)
        return httpx.Response(200, content=files[name])

    return httpx.Client(transport=httpx.MockTransport(answer)), files, asked


def test_a_voice_is_ready_once_all_of_it_is_here(web, tmp_path):
    client, _, asked = web
    shown = []
    assert piper.state("it-IT") == "missing" and piper.state("ja-JP") == ""
    piper.install("it-IT", shown.append, client)
    assert piper.state("it-IT") == "ready" and shown[-1] == 1.0 and shown == sorted(shown)
    config = json.loads((tmp_path / "piper/it-IT.json").read_text(encoding="utf-8"))
    assert config["phoneme_id_map"] == {"a": [1]}, "this Piper refuses sounds of two letters"
    piper.install("it-IT", http=client)
    assert asked.count("piper.zip") == asked.count("paola.onnx") == 1, "what is here is not fetched again"
    piper.remove("it-IT")
    assert piper.state("it-IT") == "missing"


@pytest.mark.parametrize("name", ["piper.zip", "paola.onnx", "paola.onnx.json"])
def test_a_file_that_is_not_the_expected_one_is_refused(web, tmp_path, name):
    client, files, _ = web
    files[name] = files[name][:-1] + b"!"
    with pytest.raises(LocalSpeechError, match="not the expected one"):
        piper.install("it-IT", http=client)
    assert piper.state("it-IT") == "missing"
    assert not list((tmp_path / "piper").glob("*.part"))


def test_the_languages_it_speaks_are_the_ones_of_the_settings():
    assert set(piper.VOICES) <= set(spoken.LANGUAGES)


def test_the_command_tells_why_it_failed(web, capsys):
    assert main(["voice", "install", "ja"]) == 1
    assert capsys.readouterr().out.startswith("error There is no Piper voice for ja-JP")
