"""Local models first: finding servers and models, `local`, local_only, setup."""

from __future__ import annotations

import asyncio
import json
from types import SimpleNamespace

import httpx
import pytest

from freeflow import cli, local_models, setup
from freeflow.audio.stt import make_stt
from freeflow.config import Config, load_config
from freeflow.decide import get_decider
from freeflow.live import make_backend
from freeflow.providers import get_provider
from freeflow.providers.base import Message, ProviderError
from freeflow.safety import egress

OLLAMA = {
    "qwen3-vl:8b": {"size": 6_100_000_000, "caps": ["completion", "vision", "tools"]},
    "qwen3-vl:4b": {"size": 3_300_000_000, "caps": ["completion", "vision"]},
    "gemma4:e4b": {"size": 2_000_000_000, "caps": ["completion", "vision"]},
    "llama3.1:8b": {"size": 4_900_000_000, "caps": ["completion", "tools"]},
    "qwen3-vl:235b-cloud": {"size": 384, "caps": ["completion", "vision"]},
}


def servers(ollama=None, lmstudio=None, llamacpp=None, vllm=None, loaded=(), seen=None):
    """A transport where only the given servers answer."""

    def handler(r: httpx.Request) -> httpx.Response:
        if seen is not None:
            seen.append((r.url.host, r.url.port, r.url.path))
        port, path = r.url.port, r.url.path
        if port == 11434 and ollama is not None:
            if path == "/api/tags":
                return httpx.Response(200, json={"models": [{"name": n, "size": m["size"]} for n, m in ollama.items()]})
            if path == "/api/ps":
                return httpx.Response(200, json={"models": [{"name": n} for n in loaded]})
            if path == "/api/show":
                m = ollama[json.loads(r.content)["model"]]
                return httpx.Response(200, json={"capabilities": m["caps"], "model_info": {"x.context_length": 262144}})
        if port == 1234 and lmstudio is not None and path == "/api/v0/models":
            return httpx.Response(200, json={"data": lmstudio})
        if port == 8080 and llamacpp is not None:
            if path == "/v1/models":
                return httpx.Response(200, json={"data": [{"id": "model.gguf"}]})
            if path == "/props":
                return httpx.Response(200, json={"modalities": {"vision": llamacpp}})
        if port == 8000 and vllm is not None and path == "/v1/models":
            return httpx.Response(200, json={"data": [{"id": n} for n in vllm]})
        raise httpx.ConnectError("refused")

    return httpx.MockTransport(handler)


@pytest.fixture
def here(monkeypatch):
    """here(ollama=..., ...): these local servers run on this computer."""
    real = local_models.discover

    def set_up(**kw):
        transport = servers(**kw)
        monkeypatch.setattr(local_models, "discover", lambda cfg: real(cfg, transport))
        local_models.forget()

    set_up()
    return set_up


# ------------------------------------------------------------------ discovery
def test_the_defaults_stay_on_this_computer():
    cfg = Config()
    assert cfg.provider == cfg.decider == "local" and cfg.stt == "parakeet:v3"
    assert cfg.live_provider == cfg.grounder == cfg.pointer == "" and not cfg.log_sessions
    assert cli.privacy_line(cfg) == "Privacy: everything stays on this computer"


def test_local_picks_the_best_vision_model_and_names_it(here):
    here(ollama=OLLAMA)
    # Same family: the smaller one, unless another is already in memory.
    assert get_provider("local", Config()).name == "ollama:qwen3-vl:4b"
    here(ollama=OLLAMA, loaded=["qwen3-vl:8b"])
    assert get_provider("local", Config()).name == "ollama:qwen3-vl:8b"
    assert get_provider("local:gemma4:e4b", Config()).name == "ollama:gemma4:e4b"


def test_every_kind_of_server_is_found(here):
    vlm = {"id": "qwen/qwen3-vl-8b", "type": "vlm", "state": "loaded", "max_context_length": 32768}
    here(lmstudio=[vlm, {"id": "qwen3-8b", "type": "llm"}, {"id": "nomic", "type": "embeddings"}])
    p = get_provider("local", Config())
    assert p.name == "lmstudio:qwen/qwen3-vl-8b" and p.coordinate_space == "norm1000"
    here(llamacpp=True)
    p = get_provider("local", Config())
    assert p.name == "llamacpp:model.gguf" and p.base_url == "http://127.0.0.1:8080/v1"
    here(vllm=["meta/llama-3.1-8b", "Qwen/Qwen2.5-VL-7B-Instruct"])
    assert get_provider("local", Config()).name == "vllm:Qwen/Qwen2.5-VL-7B-Instruct"


def test_no_server_and_no_vision_model_say_what_to_do(here):
    with pytest.raises(local_models.NoLocalModel, match="no local model server is running.*freeflow setup"):
        get_provider("local", Config())
    here(ollama={"llama3.1:8b": OLLAMA["llama3.1:8b"]}, llamacpp=False)
    with pytest.raises(local_models.NoLocalModel, match="Ollama, llama.cpp is running, but has no model that can see"):
        get_provider("local", Config())
    with pytest.raises(local_models.NoLocalModel, match="no local server has the model 'nope'"):
        get_provider("local:nope", Config())


def test_cloud_models_on_the_local_port_are_never_local(here):
    here(ollama={"qwen3-vl:235b-cloud": OLLAMA["qwen3-vl:235b-cloud"]})
    with pytest.raises(local_models.NoLocalModel):
        get_provider("local", Config())
    assert not egress.is_local("provider", "ollama:qwen3-vl:235b-cloud", Config())
    assert not egress.is_local("provider", "ollama:gpt-oss:cloud", Config())
    assert egress.is_local("provider", "ollama:qwen3-vl:8b", Config())


def test_only_this_computer_is_probed(monkeypatch):
    cfg = Config()
    cfg.base_urls["ollama"] = "https://ollama.example.com/v1"
    seen = []
    states = local_models.discover(cfg, servers(ollama=OLLAMA, vllm=["qwen3-vl"], seen=seen))
    assert {host for host, _, _ in seen} == {"127.0.0.1"}
    assert next(s for s in states if s.vendor == "ollama").problem.startswith("not on this computer")


# ------------------------------------------------------------- the Ollama API
def test_ollama_errors_say_what_to_do(monkeypatch):
    from freeflow.providers import _http

    def ask(handler):
        async def run():
            c = httpx.AsyncClient(transport=httpx.MockTransport(handler))
            monkeypatch.setattr(_http, "client", lambda base_url="": c)
            return [t async for t in get_provider("ollama:qwen3-vl:4b", Config()).stream([Message("user", "hi")])]

        return asyncio.run(run())

    def refused(r):
        raise httpx.ConnectError("refused")

    with pytest.raises(ProviderError, match="Ollama is not running at http://127.0.0.1:11434. Start it .ollama serve"):
        ask(refused)
    with pytest.raises(ProviderError, match="not found.*ollama pull qwen3-vl:4b"):
        ask(lambda r: httpx.Response(404, json={"error": "model 'qwen3-vl:4b' not found"}))
    with pytest.raises(ProviderError, match="ollama error: out of memory"):
        ask(lambda r: httpx.Response(200, text='{"error": "out of memory"}\n'))


def test_a_local_model_gets_time_to_load():
    from freeflow.providers import _http

    async def run():
        local, cloud = _http.client("http://127.0.0.1:11434"), _http.client("https://api.openai.com/v1")
        assert local.timeout.read >= 300 > cloud.timeout.read
        await _http.aclose_all()

    asyncio.run(run())


# ----------------------------------------------------------------- local_only
@pytest.mark.parametrize("spec", ["openrouter:x/y", "openai:gpt", "chatgpt:", "ollama:qwen3-vl:235b-cloud"])
def test_local_only_refuses_cloud_models(spec):
    with pytest.raises(egress.NotLocal, match="local_only is on"):
        get_provider(spec, Config(local_only=True))


def test_local_only_refuses_every_other_way_out():
    from freeflow.point import PointerError, get_pointer

    cfg = Config(local_only=True)
    for spec in ("openai:gpt-6-luna", "jev", "structured:openrouter:x/y"):
        with pytest.raises(egress.NotLocal):
            get_decider(spec, cfg)
    assert get_decider("local", cfg)
    with pytest.raises(ValueError, match="local_only"):
        make_stt("openai:gpt-4o-mini-transcribe", cfg)
    assert make_stt("parakeet:v3", cfg) and make_stt("whisper-local", cfg)
    with pytest.raises(ValueError, match="local_only"):
        make_backend("gemini-live:gemini-4-live", cfg)
    with pytest.raises(PointerError, match="local_only"):
        get_pointer("dexter:wss://example.com/ws", cfg)
    cfg.base_urls["ollama"] = "https://gpu.example.com/v1"
    with pytest.raises(egress.NotLocal):
        get_provider("ollama:qwen3-vl:8b", cfg)


def test_a_cloned_repo_cannot_turn_local_only_off(tmp_path, monkeypatch, capsys):
    user = tmp_path / "user.toml"
    user.write_text("local_only = true\n", encoding="utf-8")
    monkeypatch.chdir(tmp_path)
    (tmp_path / "freeflow.toml").write_text("local_only = false\n", encoding="utf-8")
    monkeypatch.setattr("freeflow.config.CONFIG_PATHS", [user, cli.Path("freeflow.toml")])
    assert load_config().local_only is True
    assert "ignoring local_only" in capsys.readouterr().err


def test_the_cli_refuses_in_one_line(capsys, tmp_path):
    conf = tmp_path / "c.toml"
    conf.write_text("", encoding="utf-8")
    argv = ["run", "--config", str(conf), "--local-only", "--provider", "openai:gpt", "--text", "hi", "--no-tap"]
    assert cli.main(argv) == 2
    err = capsys.readouterr().err
    assert "local_only is on" in err and "Traceback" not in err


# -------------------------------------------------------------- setup, models
def test_recommended_model_fits_the_gpu():
    assert [setup.recommend(gb)[0] for gb in (None, 4, 8, 12, 24)] == [
        "qwen3-vl:2b",
        "qwen3-vl:2b",
        "qwen3-vl:4b",
        "qwen3-vl:8b",
        "qwen3-vl:30b",
    ]


def test_saving_keeps_the_rest_of_the_config(tmp_path):
    path = tmp_path / "a" / "config.toml"
    setup.save_setting(path, "provider", "ollama:a")
    assert load_config(path).provider == "ollama:a"
    path.write_text('# mine\nfps = 2\nprovider = "x:y"\n\n[ollama]\nthink = true\n', encoding="utf-8")
    setup.save_setting(path, "provider", "ollama:b")
    text = path.read_text(encoding="utf-8")
    assert text == '# mine\nfps = 2\nprovider = "ollama:b"\n\n[ollama]\nthink = true\n'
    path.write_text('[base_urls]\nprovider = "no"\n', encoding="utf-8")
    setup.save_setting(path, "provider", "ollama:c")
    assert load_config(path).provider == "ollama:c"


def test_setup_uses_what_is_here_tests_it_and_saves_it(here, tmp_path, monkeypatch, capsys):
    here(ollama=OLLAMA)

    async def sees(spec, cfg):
        return True, f"looked with {spec}"

    monkeypatch.setattr(setup, "see_test", sees)
    path = tmp_path / "config.toml"
    assert setup.run(Config(), speech=False, path=path) == 0
    assert load_config(path).provider == "ollama:qwen3-vl:4b"
    assert "looked with ollama:qwen3-vl:4b" in capsys.readouterr().out


def test_setup_downloads_only_after_a_yes(here, tmp_path, monkeypatch, capsys):
    here(ollama={})
    pulled = []
    monkeypatch.setattr(setup, "pull", lambda root, model: pulled.append((root, model)))
    monkeypatch.setattr(setup, "gpu_memory_gb", lambda: 8.0)
    monkeypatch.setattr("builtins.input", lambda _: "n")
    path = tmp_path / "config.toml"
    assert setup.run(Config(), speech=False, path=path) == 1
    assert pulled == [] and not path.exists()

    async def blind(spec, cfg):
        return False, "it answered 'blue'"

    monkeypatch.setattr(setup, "see_test", blind)
    assert setup.run(Config(), yes=True, speech=False, path=path) == 1
    assert pulled == [("http://127.0.0.1:11434", "qwen3-vl:4b")]
    assert not path.exists(), "a model that failed the test is not saved"
    assert "Nothing was saved" in capsys.readouterr().out


def test_setup_without_a_server_explains_and_cloud_needs_its_key(here, monkeypatch, tmp_path, capsys):
    monkeypatch.delenv("OPENROUTER_API_KEY", raising=False)
    path = tmp_path / "config.toml"
    assert setup.run(Config(), path=path) == 1
    assert "Ollama" in capsys.readouterr().out
    assert setup.run(Config(), provider="openrouter:x/y", path=path) == 1
    assert "OPENROUTER_API_KEY" in capsys.readouterr().out and not path.exists()


def test_pull_reports_progress_and_errors(capsys):
    lines = [{"status": "pulling", "total": 100, "completed": 50}, {"status": "success"}]
    body = "\n".join(json.dumps(x) for x in lines)
    setup.pull("http://127.0.0.1:11434", "m", httpx.MockTransport(lambda r: httpx.Response(200, text=body)))
    assert "50%" in capsys.readouterr().out
    bad = httpx.MockTransport(lambda r: httpx.Response(200, text='{"error": "no such model"}'))
    with pytest.raises(RuntimeError, match="no such model"):
        setup.pull("http://127.0.0.1:11434", "m", bad)


def test_see_test_shows_a_picture(monkeypatch):
    seen = []

    class P:
        async def stream(self, messages, *, images=(), tools=(), max_tokens=0):
            seen.append(images)
            yield "Red."

    monkeypatch.setattr("freeflow.providers.get_provider", lambda spec, cfg: P())
    ok, _ = asyncio.run(setup.see_test("ollama:m", Config()))
    assert ok and seen[0][0].jpeg.startswith(b"\xff\xd8")


def test_models_lists_this_computer_by_default(here, capsys):
    here(ollama=OLLAMA)
    assert cli.main(["models"]) == 0
    out = capsys.readouterr().out
    assert "qwen3-vl:4b" in out and "used by --provider local" in out and "llama3.1:8b" in out and "cloud" not in out
    assert cli.main(["models", "--vision", "--json"]) == 0
    data = json.loads(capsys.readouterr().out)
    assert data["best"] == "ollama:qwen3-vl:4b" and all(m["vision"] for m in data["models"])
    here()
    assert cli.main(["models"]) == 1 and "freeflow setup" in capsys.readouterr().out


# -------------------------------------------------------------------- session
def test_a_session_finds_the_local_model_off_the_event_loop(monkeypatch):
    import threading

    from freeflow.server.session import Session

    threads = []

    def resolve(cfg, model=""):
        threads.append(threading.current_thread() is threading.main_thread())
        return local_models.LocalModel("ollama", model or "m", True)

    monkeypatch.setattr(local_models, "resolve", resolve)
    s = SimpleNamespace(cfg=Config())
    asyncio.run(Session.find_local(s, "local:x"))
    asyncio.run(Session.find_local(s, "openai:x"))
    assert threads == [False]


def test_the_cli_run_writes_no_log_unless_asked():
    args = cli.build_parser().parse_args(["run", "--text", "x", "--provider", "fake:demo"])
    assert cli._config_from_args(args).log_sessions is False
    args = cli.build_parser().parse_args(["run", "--text", "x", "--provider", "fake:demo", "--runs-dir", "r"])
    assert cli._config_from_args(args).log_sessions is True


def test_a_server_that_says_what_a_model_takes_is_believed():
    """A name like qwen4-... says nothing about images; the model list may."""

    def handler(r: httpx.Request) -> httpx.Response:
        if r.url.port != 8000 or r.url.path != "/v1/models":
            return httpx.Response(404)
        rows = [("qwen4-a", ["text", "image"]), ("some-vision-name", ["text"])]
        data = [{"id": n, "architecture": {"input_modalities": m}} for n, m in rows]
        return httpx.Response(200, json={"data": data})

    with httpx.Client(transport=httpx.MockTransport(handler)) as c:
        found = local_models._vllm(c, "http://127.0.0.1:8000")
    assert [(m.id, m.vision) for m in found] == [("qwen4-a", True), ("some-vision-name", False)]


def test_a_server_that_is_loading_is_not_called_missing():
    def handler(r: httpx.Request) -> httpx.Response:
        raise httpx.ReadTimeout("slow", request=r)

    # Not a usual port: conftest reports those as not running.
    cfg = Config(base_urls={"llamacpp": "http://127.0.0.1:8099/v1"})
    state = local_models.probe("llamacpp", cfg, httpx.MockTransport(handler))
    assert not state.up and "busy" in state.problem and "not running" not in state.problem
