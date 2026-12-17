"""The voices that read the model's words aloud: Piper, on this computer.

`freeflow voice install pt-BR` fetches the Piper program (once) and one voice,
each pinned and checked against the hashes below. After that nothing leaves
the machine to speak. The desktop app (clients/app/src/voice.rs) runs the
program itself: this side only puts the files in place and says what is there.

Piper reads text with eSpeak NG, which is GPL: it is a program of its own,
downloaded by the user and started by FreeFlow, not a part of it. Each voice
has its own licence, named in its MODEL_CARD at VOICES_URL.
"""

from __future__ import annotations

import hashlib
import json
import platform
import shutil
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path
from typing import Callable

import httpx

from ..net import tls
from .local_speech import CHUNK, LocalSpeechError, models_root, save_checked

PROGRAM_URL = "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/"
PROGRAMS = {  # (system, machine): file, bytes, sha256
    ("win32", "amd64"): (
        "piper_windows_amd64.zip",
        22477236,
        "f3c58906402b24f3a96d92145f58acba6d86c9b5db896d207f78dc80811efcea",
    ),
    ("linux", "x86_64"): (
        "piper_linux_x86_64.tar.gz",
        26460462,
        "a50cb45f355b7af1f6d758c1b360717877ba0a398cc8cbe6d2a7a3a26e225992",
    ),
}
VOICES_URL = "https://huggingface.co/rhasspy/piper-voices/resolve/614fc090ceb399b07c52e6c9e4c8cc6523a44b9f/"
# language: the voice, its bytes and sha256, and the same of its .json.
# Japanese and Korean voices need a newer Piper, so the system's voice reads those.
VOICES = {
    "ar-SA": (
        "ar/ar_JO/kareem/medium/ar_JO-kareem-medium.onnx",
        63221984,
        "4b8adef5312e5fce20abb2b10a2426f423b83a662e1dbb32aa12127a4af38bca",
        "09f4f2134f392f7bd006708252bead7e0b836c51d368df0133dbd0f8efce3f22",
    ),
    "zh-CN": (
        "zh/zh_CN/huayan/medium/zh_CN-huayan-medium.onnx",
        63201294,
        "9929917bf8cabb26fd528ea44d3a6699c11e87317a14765312420be230be0f3d",
        "d521dc45504a8ccc99e325822b35946dd701840bfb07e3dbb31a40929ed6a82b",
    ),
    "nl-NL": (
        "nl/nl_NL/ronnie/medium/nl_NL-ronnie-medium.onnx",
        63221984,
        "c6b69203247c9ff9aaadf59ec51147fffb16bb2c2892eb92d5b75d2f9d096622",
        "bc75a8810d25fe8e12f44b70f5964913ab7ffbc253cf342d82ed8f112cc527b8",
    ),
    "en-US": (
        "en/en_US/ljspeech/medium/en_US-ljspeech-medium.onnx",
        63531379,
        "6f52a751e2349abe7a76735eb09dc1875298c77ea2342ffd2fef79ff81b87f22",
        "141d612cc0a95ed7efc1ca936b845c2364967f2e9217c5dbfcf69fc4d6c65860",
    ),
    "en-GB": (
        "en/en_GB/cori/medium/en_GB-cori-medium.onnx",
        63221984,
        "2e0a55e140de672aa19b182602b407607bd2e6c35fc6020c0b1516053c02e995",
        "7204f5ead17759278419129290e51ebb414f09f7ac6cd0e567532592956bbbac",
    ),
    "fr-FR": (
        "fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx",
        63221984,
        "b1d946fd68d0347155fa59bce0a018924abbef3c1561181db45ca463d83963ef",
        "3b3efdbcdcae930c40d8255527170ec5c87bf05e510b67f53d75fd028df40f43",
    ),
    "de-DE": (
        "de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx",
        63221984,
        "fd270eb3d1ebf91d763f8a0f949b1b1bebdfefaea18c3aaf8577dd34536e064f",
        "e5bb7410dcbbcc0be6f4544f6bc66612b315ab5cb3099ec44bb46d860bc7cca9",
    ),
    "hi-IN": (
        "hi/hi_IN/pratham/medium/hi_IN-pratham-medium.onnx",
        63516050,
        "169964b0871667f6793416d4b35e97357a68ba1ad01df8580c28048989ee7693",
        "b68edd2cd7950dd436314013b7cd12e9699e5a3f6fe5af5af94294cf6aa7b9fd",
    ),
    "it-IT": (
        "it/it_IT/paola/medium/it_IT-paola-medium.onnx",
        63221984,
        "f9b8658aa8c01f8280aa88488f6e7643a639b6225a81514c40440a01f6364a20",
        "10e46e8534dd2d4051f1534ba6542f189f854454acea44a6d45ff464a83260fa",
    ),
    "pl-PL": (
        "pl/pl_PL/gosia/medium/pl_PL-gosia-medium.onnx",
        63221984,
        "d322ded1f1daffeab41bbacd43d6f62ac83a4a5d4d63a297aa39f345f506b358",
        "f0cc2f4f53d60274a79bf6ec9d8d17c02e188ae3c7cc170f6d308a97526c351b",
    ),
    "pt-BR": (
        "pt/pt_BR/faber/medium/pt_BR-faber-medium.onnx",
        63221984,
        "75e913eb463db0b6ac7ddf68d3e4c9ac19ace36dc3b710a81039b448352b8ffc",
        "6b6801319e5a70aa4d75c63343515f55d1cd671ecd1ac511586bc16216812261",
    ),
    "pt-PT": (
        "pt/pt_PT/tugão/medium/pt_PT-tugão-medium.onnx",
        63221984,
        "f90d87efaa88ba0d24018f7e74a0ea3feeddeb407bf46332322a3824e9451219",
        "511b014b3baeeb7dabc0c96b35ebdc1a039e9436f6912ec94cd85e6a7a6a533e",
    ),
    "ru-RU": (
        "ru/ru_RU/irina/medium/ru_RU-irina-medium.onnx",
        63221984,
        "4b728cb782e535c3042df35a7f29c08a720e72ceb3ad681d5bc786db4011fadd",
        "f525573fbc96f2f8c07cb4a1299496bd1aee3b807c81a27f408a6a282310491f",
    ),
    "es-ES": (
        "es/es_ES/davefx/medium/es_ES-davefx-medium.onnx",
        63221984,
        "d2c9224e122321aac3c33343957fff4d0f465226cb74c66b0f520ca3f8c0dd07",
        "7d82d069eccca0f87963bd23c33166fe1ef6d24a6b231543931bfe692397f256",
    ),
    "es-MX": (
        "es/es_MX/ald/medium/es_MX-ald-medium.onnx",
        63221984,
        "6ca4b9bc22b3fa19792c212822186fa0f34cb73c1bdced6be83e4038aa946e10",
        "94bd0137c7736b2b13ec5c04943e4a0a121b2793ad4bf20c64d625365839edc9",
    ),
    "tr-TR": (
        "tr/tr_TR/dfki/medium/tr_TR-dfki-medium.onnx",
        63221984,
        "2a1eeca0c95bbd0b941544c78f2e70403c12498f6f19a6b61c3f95aa2fed8e25",
        "78a1d043af1f005527a76cccdde27bd628264db66069f179631288cfc7c92094",
    ),
    "uk-UA": (
        "uk/uk_UA/ukrainian_tts/medium/uk_UA-ukrainian_tts-medium.onnx",
        76735663,
        "7920419ac5f6fd8b6450520f24b52ed5a319cb53dd018fbcd71c9e079cbac84f",
        "4e96e72917ca9b94edc77d6ccfee03a73f450ba2fc1ca93c2e562bc014e5aa55",
    ),
}


def folder() -> Path:
    return models_root() / "piper"


def program() -> tuple[str, int, str] | None:
    """The Piper for this computer, if there is one."""
    machine = platform.machine().lower()
    if sys.platform == "win32" and machine == "arm64":
        machine = "amd64"  # Windows on Arm runs it too
    return PROGRAMS.get((sys.platform, machine))


def _executable() -> Path:
    return folder() / "piper" / ("piper.exe" if sys.platform == "win32" else "piper")


def state(language: str) -> str:
    """ "ready", "missing" (it can be installed) or "" (there is none)."""
    if program() is None or language not in VOICES:
        return ""
    voice = folder() / f"{language}.onnx"
    here = voice.is_file() and voice.stat().st_size == VOICES[language][1]
    return "ready" if here and voice.with_suffix(".json").is_file() and _executable().is_file() else "missing"


def install(
    language: str, progress: Callable[[float], None] = lambda _: None, http: httpx.Client | None = None
) -> None:
    found = program()
    if found is None or language not in VOICES:
        raise LocalSpeechError(f"There is no Piper voice for {language} on this computer")
    archive, archive_size, archive_sha = found
    path, size, sha, config_sha = VOICES[language]
    root, total, done = folder(), archive_size + size, 0
    voice, config = root / f"{language}.onnx", root / f"{language}.json"
    client = http or httpx.Client(follow_redirects=True, timeout=httpx.Timeout(30.0), verify=tls())

    def fetch(url: str, target: Path, size: int, sha: str) -> None:
        with client.stream("GET", url) as resp:
            resp.raise_for_status()
            chunks = resp.iter_bytes(CHUNK)
            if not save_checked(chunks, target, size, sha, lambda got: progress(min(1.0, (done + got) / total))):
                raise LocalSpeechError(f"The downloaded file {target.name} is not the expected one. Try again.")

    try:
        root.mkdir(parents=True, exist_ok=True)
        if not _executable().is_file():
            packed = root / archive
            fetch(PROGRAM_URL + archive, packed, archive_size, archive_sha)
            _unpack(packed, root)
        done = archive_size
        if not (voice.is_file() and voice.stat().st_size == size):
            fetch(VOICES_URL + path, voice, size, sha)
        resp = client.get(VOICES_URL + path + ".json")
        resp.raise_for_status()
        if hashlib.sha256(resp.content).hexdigest() != config_sha:
            raise LocalSpeechError(f"The downloaded file {config.name} is not the expected one. Try again.")
        # Last: state() takes it as the sign that all of it is there.
        config.write_text(_readable(resp.json()), encoding="utf-8")
    except httpx.HTTPError as exc:
        raise LocalSpeechError(f"Download failed ({type(exc).__name__}). Check your connection and try again.") from exc
    except OSError as exc:
        raise LocalSpeechError(f"Cannot save the voice: {exc.strerror or exc}") from exc
    finally:
        if http is None:
            client.close()


def _readable(config: dict) -> str:
    """Voices made lately list sounds of two letters, which this Piper refuses
    although no text uses them."""
    sounds = config.get("phoneme_id_map", {})
    config["phoneme_id_map"] = {k: v for k, v in sounds.items() if len(k) == 1}
    return json.dumps(config, ensure_ascii=False)


def _unpack(archive: Path, root: Path) -> None:
    """The archive holds one folder, `piper`. It appears whole or not at all."""
    with tempfile.TemporaryDirectory(dir=root) as temp:
        if archive.suffix == ".zip":
            with zipfile.ZipFile(archive) as z:
                z.extractall(temp)
        else:
            with tarfile.open(archive) as t:
                t.extractall(temp, filter="data")
        shutil.rmtree(root / "piper", ignore_errors=True)
        (Path(temp) / "piper").replace(root / "piper")
    archive.unlink(missing_ok=True)


def remove(language: str) -> None:
    for suffix in (".json", ".onnx"):
        (folder() / f"{language}{suffix}").unlink(missing_ok=True)
