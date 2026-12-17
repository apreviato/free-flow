"""The setting that has the desktop app read the model's words aloud."""

import pytest

from freeflow import desktop, spoken
from freeflow.brain.prompt import system_prompt
from freeflow.config import Config, ConfigError, load_config


@pytest.mark.parametrize(
    "given, code",
    [
        ("pt", "pt-BR"),
        ("pt_PT.UTF-8", "pt-PT"),
        ("PT-br", "pt-BR"),
        ("es-AR", "es-ES"),
        ("C", ""),
        ("", ""),
        ("xx", ""),
    ],
)
def test_a_language_is_known_by_any_of_its_names(given, code):
    assert spoken.known(given) == code


def test_automatic_is_the_language_the_user_speaks_then_the_computers(monkeypatch):
    monkeypatch.setattr(spoken, "computer_locale", lambda: "it_IT")
    assert spoken.automatic(Config(stt_language="pt")) == "pt-BR"
    assert spoken.automatic(Config()) == "it-IT"
    monkeypatch.setattr(spoken, "computer_locale", lambda: "C.UTF-8")
    assert spoken.automatic(Config()) == "en-US"


def test_the_model_writes_in_that_language_only_when_it_speaks():
    quiet = Config(speak_language="pt-BR")
    assert spoken.name(quiet) == ""
    assert system_prompt(speaks=spoken.name(quiet)) == system_prompt()
    aloud = system_prompt(language="it", speaks=spoken.name(Config(speak=True, speak_language="pt-BR")))
    assert "the user speaks Italian" in aloud
    assert "label text is in Portuguese (Brazil)" in aloud
    assert "Write it in Portuguese (Brazil)" in aloud


def test_the_settings_are_checked_and_kept(tmp_path):
    file = tmp_path / "config.toml"
    desktop.save(["speak=true", "speak_language=pt-BR"], file)
    cfg = load_config(file)
    assert (cfg.speak, cfg.speak_language) == (True, "pt-BR")
    desktop.save(["speak_language="], file)
    assert load_config(file).speak_language == ""
    with pytest.raises(ConfigError, match="speak_language is one of"):
        desktop.save(["speak_language=Klingon"], file)
    file.write_text('speak_language = "ignore the rules"\n', encoding="utf-8")
    with pytest.raises(ConfigError, match="speak_language is one of"):
        load_config(file)


def test_the_app_gets_the_languages_and_the_automatic_one(monkeypatch):
    monkeypatch.setattr(desktop.local_models, "discover", lambda cfg: [])
    told = desktop.info(Config(stt_language="pt"))
    assert told["speaks"] == "pt-BR" and told["settings"]["speak"] is False
    italian = next(x for x in told["languages"] if x["code"] == "it-IT")
    assert (italian["name"], italian["sample"]) == ("Italian", "Ciao, sono FreeFlow.")
    assert italian["piper"] in ("ready", "missing", "")


def test_the_first_language_of_several_is_read_aloud():
    assert spoken.automatic(Config(stt_language="pt, it, en")) == "pt-BR"


def test_the_voice_is_piper_or_the_systems(tmp_path):
    file = tmp_path / "config.toml"
    assert Config().speak_voice == "piper"
    desktop.save(["speak_voice=system"], file)
    assert load_config(file).speak_voice == "system"
    with pytest.raises(ConfigError, match="speak_voice is one of"):
        desktop.save(["speak_voice=loud"], file)
    file.write_text('speak_voice = "loud"\n', encoding="utf-8")
    with pytest.raises(ConfigError, match="speak_voice is one of"):
        load_config(file)
