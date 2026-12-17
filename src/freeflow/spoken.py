"""The language the model's words are read aloud in.

The desktop app (clients/app) speaks, with a Piper voice (audio/piper.py) or
the one the system has: either way the words stay on this computer. This side
keeps the setting and has the model write in that language.
"""

from __future__ import annotations

from .platforms import computer_locale

# code: its name, and a sentence to try a voice with. The first one of a
# language is the one that a bare code ("pt") means.
LANGUAGES = {
    "ar-SA": ("Arabic", "مرحبًا، أنا FreeFlow."),
    "zh-CN": ("Chinese", "你好，我是 FreeFlow。"),
    "nl-NL": ("Dutch", "Hallo, ik ben FreeFlow."),
    "en-US": ("English (US)", "Hello, I am FreeFlow."),
    "en-GB": ("English (UK)", "Hello, I am FreeFlow."),
    "fr-FR": ("French", "Bonjour, je suis FreeFlow."),
    "de-DE": ("German", "Hallo, ich bin FreeFlow."),
    "hi-IN": ("Hindi", "नमस्ते, मैं FreeFlow हूँ।"),
    "it-IT": ("Italian", "Ciao, sono FreeFlow."),
    "ja-JP": ("Japanese", "こんにちは、FreeFlow です。"),
    "ko-KR": ("Korean", "안녕하세요, FreeFlow입니다."),
    "pl-PL": ("Polish", "Cześć, jestem FreeFlow."),
    "pt-BR": ("Portuguese (Brazil)", "Olá, eu sou o FreeFlow."),
    "pt-PT": ("Portuguese (Portugal)", "Olá, eu sou o FreeFlow."),
    "ru-RU": ("Russian", "Здравствуйте, я FreeFlow."),
    "es-ES": ("Spanish (Spain)", "Hola, soy FreeFlow."),
    "es-MX": ("Spanish (Mexico)", "Hola, soy FreeFlow."),
    "tr-TR": ("Turkish", "Merhaba, ben FreeFlow."),
    "uk-UA": ("Ukrainian", "Привіт, я FreeFlow."),
}


def known(code: str) -> str:
    """ "pt-BR", "pt_br.UTF-8" and "pt" -> "pt-BR"; "" when it is not here."""
    code = code.split(".")[0].replace("_", "-").lower()
    same = [c for c in LANGUAGES if c.lower() == code]
    return next(iter(same or [c for c in LANGUAGES if c[:2].lower() == code.split("-")[0]]), "")


def automatic(cfg) -> str:
    """The language the user speaks to FreeFlow, else the computer's."""
    first = cfg.stt_language.split(",")[0].strip()
    return known(first) or known(computer_locale()) or "en-US"


def language(cfg) -> str:
    return cfg.speak_language or automatic(cfg)


def name(cfg) -> str:
    """For the model; empty when nothing is read aloud."""
    return LANGUAGES[language(cfg)][0] if cfg.speak else ""
