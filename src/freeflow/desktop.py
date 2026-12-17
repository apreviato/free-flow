"""What the desktop app (clients/app) asks this brain: `freeflow desktop ...`.

    info      one JSON object: the settings, the models here, what is missing
    set K=V   save settings to the user's config file
    run       get ready for a task (--live: to do it for real) through the
              native client, take it from the first line of standard input,
              and do it until it ends or standard input closes
    listen    write down a spoken task while it is spoken, as JSON lines:
              "heard" is everything so far, "go" what is certain enough to
              start on, "text" the whole task. --wait: get ready, and open the
              microphone only when a line comes in on standard input
    key S          save the key of service S; it comes in on standard input
                   (an empty one forgets it)
    models S       the models of service S
    add-service    save a service of the user's own: one JSON object on
                   standard input, {label, base_url, api, key}
    forget S       remove such a service and its key
    sign-in        use the user's ChatGPT plan, through the browser
    sign-out       forget that sign-in

The app holds no settings of its own about models or privacy: it shows and
changes the same config file the command line reads. A key goes to vault.py,
never into the config file, a command line or any output.
"""

from __future__ import annotations

import asyncio
import itertools
import json
import sys
import threading
from contextlib import aclosing
from pathlib import Path
from typing import Any

from . import __version__, chatgpt_account, config, local_models, native, services, spoken, standard_input, vault
from .audio import piper
from .audio.local_speech import LocalTranscription, Reading
from .audio.utterance import clean_transcript, is_stop
from .config import Config, ConfigError, load_config, split_spec

# What the app may change, with the type each value must have. Nothing here
# can turn a confirmation off.
SETTINGS: dict[str, type] = {
    "provider": str,
    "local_only": bool,
    "max_edge": int,
    "coordinate_space": str,
    "max_turns": int,
    "max_seconds": int,
    "stt": str,
    "stt_language": str,
    "speak": bool,
    "speak_language": str,
    "speak_voice": str,
}
SPACES = ("auto", "pixels", "norm1000")
# No words for this long after "listening": the microphone is off or muted.
SILENCE_S = 12.0
# Sound comes many times a second from a microphone that works.
SOUND_S = 8.0
# The microphone stays open this long after the last word, for the next one.
END_S = 1.6
# New sound before speech under way is read again.
PARTIAL_S = 0.5
# Fewer words than this are not a task yet.
MIN_WORDS = 3
EDGES = (256, 3840)


def info(cfg: Config) -> dict[str, Any]:
    from .cli import _vendor_has_key, privacy_line
    from .safety.egress import NotLocal, require_local

    states = local_models.discover(cfg)
    vendor, model = split_spec(cfg.provider)
    selected, problem = cfg.provider, ""
    try:
        require_local("provider", cfg.provider, cfg)
        if vendor == "local":
            selected = local_models.pick(cfg, model, states).spec
        elif vendor in local_models.SERVERS:
            state = next(s for s in states if s.vendor == vendor)
            if not state.up:
                problem = f"{local_models.SERVERS[vendor].label}: {state.problem}"
        elif vendor in ("chatgpt", "codex") and not chatgpt_account.account():
            from .providers import chatgpt

            if not chatgpt.find_codex(cfg):
                problem = "Sign in to ChatGPT in Settings"
        elif not _vendor_has_key(cfg, cfg.provider):
            problem = f"{services.BUILT_IN.get(vendor, vendor)} needs a key: add it in Settings"
    except (local_models.NoLocalModel, NotLocal) as exc:
        selected, problem = "", str(exc)
    return {
        "version": __version__,
        "config": str(config.CONFIG_PATHS[0]),
        "settings": {k: getattr(cfg, k) for k in SETTINGS},
        "selected": selected,
        "problem": problem,
        "models": [
            {"spec": m.spec, "server": local_models.SERVERS[m.vendor].label, "loaded": m.loaded}
            for m in local_models.vision_models(states)
        ],
        "services": services.listed(cfg),
        "presets": [p for p in services.PRESETS if p["name"] not in cfg.providers],
        "chatgpt": _account(chatgpt_account.account()),
        "private": privacy_line(cfg).startswith("Privacy: everything stays"),
        "client": native.find_client() or "",
        "voice": voice_problem(cfg),
        "languages": [
            {"code": c, "name": n, "sample": s, "piper": piper.state(c)} for c, (n, s) in spoken.LANGUAGES.items()
        ],
        "piper": str(piper.folder()) if piper.program() else "",
        "speaks": spoken.automatic(cfg),
    }


def _account(saved: dict[str, Any] | None) -> dict[str, Any] | None:
    """The sign-in without its tokens."""
    return {"email": saved.get("email", "")} if saved else None


def voice_problem(cfg: Config) -> str:
    """Why the microphone button cannot work; empty when it can."""
    from .audio import local_speech
    from .audio.stt import make_stt, missing_key

    try:
        import sounddevice  # noqa: F401
    except ImportError:
        return "The microphone needs the voice extra: pip install 'freeflow[voice]'"
    except OSError:  # only on Linux: the other wheels bring the library
        return "The microphone needs PortAudio. On Debian and Ubuntu: sudo apt install libportaudio2"
    if local_speech.is_local(cfg.stt):
        return local_speech.problem(cfg.stt) or ""
    try:
        return f"There is no key for {cfg.stt} in the environment" if missing_key(make_stt(cfg.stt, cfg)) else ""
    except ValueError as exc:
        return str(exc)


def parse(pair: str) -> tuple[str, Any]:
    key, sep, raw = pair.partition("=")
    kind = SETTINGS.get(key)
    if not sep or kind is None:
        raise ConfigError(f"cannot set {key!r}; choose one of: {', '.join(SETTINGS)}")
    if kind is bool:
        if raw not in ("true", "false"):
            raise ConfigError(f"{key} is true or false, not {raw!r}")
        return key, raw == "true"
    if kind is int:
        try:
            value = int(raw)
        except ValueError:
            raise ConfigError(f"{key} is a whole number, not {raw!r}") from None
        low, high = {"max_edge": EDGES, "max_turns": (0, 100), "max_seconds": (10, 7200)}[key]
        if not low <= value <= high and not (key == "max_edge" and value == 0):  # 0: automatic
            raise ConfigError(f"{key} is between {low} and {high}, not {value}")
        return key, value
    if key == "coordinate_space" and raw not in SPACES:
        raise ConfigError(f"{key} is one of {', '.join(SPACES)}, not {raw!r}")
    if key == "speak_language" and raw and raw not in spoken.LANGUAGES:
        raise ConfigError(f"{key} is one of {', '.join(spoken.LANGUAGES)}, not {raw!r}")
    if key == "speak_voice" and raw not in config.SPEAK_VOICES:
        raise ConfigError(f"{key} is one of {', '.join(config.SPEAK_VOICES)}, not {raw!r}")
    if key == "stt_language":
        from .audio.stt import normalize_languages

        try:
            return key, ", ".join(normalize_languages(raw))
        except ValueError as exc:
            raise ConfigError(str(exc)) from None
    if key in ("provider", "stt") and not raw.strip():
        raise ConfigError(f"{key} cannot be empty")
    return key, raw.strip()


def save(pairs: list[str], path: Path | None = None) -> None:
    """Every pair is checked before the first is written."""
    from .setup import save_setting

    for key, value in [parse(p) for p in pairs]:
        save_setting(path or config.CONFIG_PATHS[0], key, value)


class Dictation:
    """Writes down what is said while it is said.

    Each stretch of speech between two pauses is written once it is over, and
    with a model on this computer also every half second before that. `say`
    gets {"heard": everything so far} and, when enough of it is certain to act
    on, {"go": that part}."""

    def __init__(self, stt, say, *, partials: bool):
        self.stt, self.say, self.partials = stt, say, partials
        self.parts: list[str] = []  # the finished stretches
        self.words: list[str] = []  # the last reading of the one under way
        self.gone = ""
        self.stopped = False
        self.understood = False  # some of it at least is not a guess
        self._lock = asyncio.Lock()

    def text(self, *more: str) -> str:
        return " ".join([*self.parts, *more]).strip()

    async def read(self, pcm: bytes, rate: int, *, whole: bool) -> Reading:
        """Only a model on this computer tells how sure it is. One that is not
        listens again, in the user's languages, when the stretch is `whole`."""
        if isinstance(self.stt, LocalTranscription):
            return await self.stt.read(pcm, rate, again=whole)
        return Reading(await self.stt.transcribe(pcm, rate))

    def go(self, text: str) -> None:
        if self.understood and text != self.gone and len(text.split()) >= MIN_WORDS:
            self.gone = text
            self.say(go=text)

    async def partial(self, pcm: bytes, rate: int) -> None:
        async with self._lock:
            reading = await self.read(pcm, rate, whole=False)
            if not reading.sure:
                return  # the first second of any language often reads as English
            self.understood = True
            words = clean_transcript(reading.text).split()
            # The last word may be half said. The ones before it count once two
            # readings agree on them.
            sure = [a for a, b in itertools.takewhile(lambda p: _same(*p), zip(words[:-1], self.words))]
            self.words = words
            if words:
                self.say(heard=self.text(*words))
            if sure:
                self.go(self.text(*sure).rstrip(".,;:!? "))

    async def finish(self, pcm: bytes, rate: int) -> None:
        async with self._lock:
            reading = await self.read(pcm, rate, whole=True)
            part = clean_transcript(reading.text)
            self.words = []
            if is_stop(part):
                self.stopped = True
            elif part:
                self.understood |= not reading.lost
                self.parts.append(part)
                self.say(heard=self.text())
                self.go(self.text())


def _same(a: str, b: str) -> bool:
    return a.strip(".,;:!?").lower() == b.strip(".,;:!?").lower()


async def listen(cfg: Config, stop: asyncio.Event, source=None, say=None) -> int:
    """Write down a spoken task while it is spoken. It ends END_S after the
    last word, or at `stop` (the button again)."""
    from .audio import local_speech
    from .audio.early import early_enabled
    from .audio.sources import mic_chunks
    from .audio.stt import make_stt
    from .audio.vad import EnergyVAD, rms_dbfs

    say = say or _say
    if why := voice_problem(cfg) if source is None else "":
        say(error=why)
        return 1
    if source is None and local_speech.is_local(cfg.stt):
        local_speech.preload(cfg.stt)  # loads while the user still speaks
    written = Dictation(make_stt(cfg.stt, cfg), say, partials=early_enabled(cfg))
    vad, heard, quiet, read = EnergyVAD(), 0.0, 0.0, 0.0  # seconds of sound
    work: list[asyncio.Task] = []
    stopped = asyncio.ensure_future(stop.wait())
    chunk: asyncio.Future | None = None
    try:
        async with aclosing(source or mic_chunks()) as chunks:
            while not written.stopped:
                chunk = asyncio.ensure_future(anext(chunks, None))
                await asyncio.wait({chunk, stopped}, timeout=SOUND_S, return_when=asyncio.FIRST_COMPLETED)
                if not chunk.done():
                    chunk.cancel()  # the source can only be closed once nobody waits for it
                    await asyncio.wait({chunk})
                    if not stop.is_set():
                        raise RuntimeError("The microphone sends no sound. Check it in the system's sound settings.")
                    break
                for t in work:
                    if t.done():
                        t.result()  # a failed transcription ends it, and says why
                work = [t for t in work if not t.done()]
                if (got := chunk.result()) is None:
                    break
                if not heard:
                    say(state="listening")  # now it is open: what is said before is lost
                data, rate = got
                vad.rate = rate
                length = len(data) / 2 / rate
                heard += length
                # -60 dBFS is a quiet room, -15 a voice close to the microphone.
                say(level=round(min(1.0, max(0.0, (rms_dbfs(data) + 60) / 45)), 2))
                for e in vad.feed(data, emit_speech=False):
                    if e.kind == "start":
                        read = heard
                    elif e.kind == "end":
                        work.append(asyncio.ensure_future(written.finish(e.pcm, rate)))
                if vad.speaking:
                    quiet = 0.0
                    if written.partials and not work and heard - read >= PARTIAL_S:
                        read = heard
                        work.append(asyncio.ensure_future(written.partial(vad.utterance(), rate)))
                    continue
                quiet += length
                if quiet > (END_S if written.parts or work else SILENCE_S):
                    break
        if rest := vad.utterance():
            work.append(asyncio.ensure_future(written.finish(rest, rate)))
        if work:
            say(state="transcribing")
            await asyncio.gather(*work)
    except Exception as exc:
        say(error=f"{exc}"[:300] or type(exc).__name__)
        return 1
    finally:
        stopped.cancel()
        for t in [*work, *([chunk] if chunk else [])]:
            t.cancel()
    text = written.text()
    if written.stopped:
        say(stop=True)
    elif text and written.understood:
        say(text=text)
    elif text:
        say(error=f"Not sure about that: \u201c{text}\u201d. Say it again, a little closer to the microphone")
        return 1
    else:
        say(error="No words were understood" if heard and vad.heard_speech else "No speech was heard")
    return 0 if text or written.stopped else 1


def add_service(cfg: Config, given: dict[str, Any]) -> str:
    from .setup import save_table

    key = given.pop("key", None)
    name, entry = services.new(cfg, given)
    save_table(config.CONFIG_PATHS[0], "providers", name, entry)
    if key is not None:
        vault.set_key(name, str(key).strip())
    return name


def forget_service(cfg: Config, name: str) -> None:
    from .setup import save_setting, save_table

    if split_spec(cfg.provider)[0] == name:
        save_setting(config.CONFIG_PATHS[0], "provider", "local")
    save_table(config.CONFIG_PATHS[0], "providers", name, None)
    vault.set_key(name, None)


async def sign_in(stop: asyncio.Event, say) -> None:
    """Until the user has signed in, or `stop` (the app's Cancel)."""
    import webbrowser

    def show(url: str) -> None:
        say(url=url)  # also shown in the app: the browser may not open
        webbrowser.open(url)

    signing = asyncio.ensure_future(chatgpt_account.sign_in(show))
    stopped = asyncio.ensure_future(stop.wait())
    await asyncio.wait({signing, stopped}, return_when=asyncio.FIRST_COMPLETED)
    stopped.cancel()
    if not signing.done():
        signing.cancel()
        return
    say(email=signing.result()["email"], models=await chatgpt_account.models())


async def _until_closed(work) -> int:
    """Run work(stop); closing standard input sets `stop`."""
    stop, loop = asyncio.Event(), asyncio.get_running_loop()
    stdin = standard_input.take()

    def wait() -> None:
        stdin.read()
        loop.call_soon_threadsafe(stop.set)

    threading.Thread(target=wait, daemon=True).start()
    return await work(stop) or 0


def _say(**kw) -> None:
    # The app reads UTF-8 whatever the console's code page is.
    sys.stdout.buffer.write(json.dumps(kw, ensure_ascii=False).encode() + b"\n")
    sys.stdout.buffer.flush()


def _services(args, cfg: Config) -> int:
    """The commands about services, keys and the sign-in. Any failure is one
    {"error": ...} line for the app to show."""
    from .providers.base import ProviderError
    from .safety.egress import is_local

    try:
        if args.action == "key":
            vault.set_key(args.service, sys.stdin.read().strip())
        elif args.action == "add-service":
            _say(name=add_service(cfg, json.loads(sys.stdin.read())))
        elif args.action == "forget":
            forget_service(cfg, args.service)
        elif args.action == "sign-out":
            chatgpt_account.sign_out()
        elif args.action == "sign-in":
            return asyncio.run(_until_closed(lambda stop: sign_in(stop, _say)))
        elif cfg.local_only and not is_local("provider", f"{args.service}:", cfg):
            _say(error="FreeFlow is set to never send anything off this computer.")
            return 1
        else:
            _say(models=asyncio.run(services.models(cfg, args.service)))
    except (
        services.ServiceError,
        services.catalog.CatalogError,
        chatgpt_account.SignInError,
        ProviderError,
        vault.VaultError,
        ValueError,
        OSError,
    ) as exc:
        _say(error=f"{exc}"[:300] or type(exc).__name__)
        return 1
    return 0


def cmd(args) -> int:
    if args.action == "set":
        save(args.pairs)
        return 0
    cfg = load_config()
    if args.action not in ("run", "info", "listen"):
        return _services(args, cfg)
    if args.action == "run":
        from .cli import build_parser

        # --yes-live: the user switched the app to live and pressed Start.
        flags = ["--live", "--yes-live"] if args.live else []
        run = build_parser().parse_args(["run", *flags])
        return native.run(run, cfg.max_seconds, app=True, ask=args.ask)
    if args.action == "info":
        _say(**info(cfg))
        return 0
    sys.stdout.reconfigure(encoding="utf-8")
    if args.wait:
        voice_problem(cfg)  # what takes the time is loading all this
        from .audio import early, sources, vad  # noqa: F401

        if not sys.stdin.readline():
            return 0  # the app went away
        cfg = load_config()  # saved since
    return asyncio.run(_until_closed(lambda stop: listen(cfg, stop)))
