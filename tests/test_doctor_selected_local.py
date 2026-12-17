"""doctor must not say "All good" when the selected local provider cannot serve a model (#113)."""

import httpx
import pytest

from freeflow import cli, local_models
from freeflow.cli import doctor_fixes, main
from freeflow.config import Config

ALL_OK = [
    ("Screen Recording", "ok", ""),
    ("Input Monitoring", "ok", ""),
    ("Post events", "ok", ""),
    ("Accessibility", "ok", ""),
    ("Microphone", "ok", ""),
]
PORTS = {"ollama": 11434, "lmstudio": 1234, "vllm": 8000}
PATHS = {"ollama": "/api/tags", "lmstudio": "/api/v0/models", "vllm": "/v1/models"}
MODELS = {
    "ollama": {"models": [{"name": "fixture"}]},
    "lmstudio": {"data": [{"id": "fixture", "type": "vlm"}]},
    "vllm": {"data": [{"id": "fixture-vl"}]},
}


def _answer(request: httpx.Request) -> httpx.Response:
    """Every server is up with one model that takes images."""
    vendor = next((v for v, port in PORTS.items() if port == request.url.port), None)
    if vendor is None:
        raise httpx.ConnectError("connection refused")
    if request.url.path == "/api/show":
        return httpx.Response(200, json={"capabilities": ["completion", "vision"]})
    return httpx.Response(200, json=MODELS[vendor]) if request.url.path == PATHS[vendor] else httpx.Response(404)


def _clear_keys(monkeypatch):
    for name in (
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "CLAUDE_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "OPENROUTER_API_KEY",
        "TYPESAFE_API_KEY",
    ):
        monkeypatch.delenv(name, raising=False)


def _doctor(monkeypatch, capsys, tmp_path, provider: str, handler) -> str:
    """Run `freeflow doctor` end to end with the OS checks stubbed and the local servers mocked."""
    _clear_keys(monkeypatch)
    # Voice is set up, so only the planner is checked.
    monkeypatch.setattr(cli, "voice_check", lambda cfg: ("ok", None))
    monkeypatch.chdir(tmp_path)
    toml = tmp_path / "freeflow.toml"
    toml.write_text(f'provider = "{provider}"\ndecider = "local"\n')
    real = local_models.discover
    monkeypatch.setattr(local_models, "discover", lambda cfg: real(cfg, httpx.MockTransport(handler)))
    monkeypatch.setattr(cli, "_perm_checks", lambda: ALL_OK)
    monkeypatch.setattr(cli, "app_selection", lambda: (None, None))
    monkeypatch.setattr(cli, "_port_open", lambda host, port: True)
    monkeypatch.setattr(cli, "pointer_check", lambda cfg: ("ok", None))
    monkeypatch.setattr(cli, "chatgpt_plan_check", lambda cfg: ("not used", None))
    monkeypatch.setattr(cli, "agent_accounts_check", lambda: [])  # no real CLI runs
    assert main(["doctor", "--config", str(toml)]) == 0
    return capsys.readouterr().out


def _only(vendor: str, response):
    """A handler where only `vendor`'s port gives `response`; the others answer with a model list."""

    def handler(request: httpx.Request) -> httpx.Response:
        if request.url.port != PORTS[vendor]:
            return _answer(request)
        if isinstance(response, Exception):
            raise response
        return response

    return handler


BROKEN = {
    "refused": httpx.ConnectError("connection refused"),
    "http 503": httpx.Response(503, text="Service Unavailable"),
    "no models": httpx.Response(200, json={"data": [], "models": []}),
    "null models": httpx.Response(200, json={"data": None, "models": None}),
    "text only": httpx.Response(200, json={"data": [{"id": "llama3"}], "models": [{"name": "llama3"}]}),
    "not json": httpx.Response(200, text="<html>not a model server</html>"),
}


@pytest.mark.parametrize("vendor", sorted(PORTS))
@pytest.mark.parametrize("case", sorted(BROKEN))
def test_doctor_flags_selected_local_provider_that_cannot_serve(monkeypatch, capsys, tmp_path, vendor, case):
    out = _doctor(monkeypatch, capsys, tmp_path, f"{vendor}:fixture", _only(vendor, BROKEN[case]))
    assert "All good" not in out
    assert "To fix (1):" in out
    assert f"The configured model {vendor}:fixture" in out


@pytest.mark.parametrize("vendor", sorted(PORTS))
def test_doctor_all_good_when_selected_local_provider_lists_models(monkeypatch, capsys, tmp_path, vendor):
    out = _doctor(monkeypatch, capsys, tmp_path, f"{vendor}:fixture", _answer)
    assert "All good" in out


def test_doctor_fix_names_the_server_and_another_local_one(monkeypatch):
    _clear_keys(monkeypatch)
    fixes = doctor_fixes(ALL_OK, set(), {"lmstudio"}, Config(provider="ollama:llama3", decider="local"))
    assert len(fixes) == 1
    assert "Ollama" in fixes[0] and "ollama serve" in fixes[0] and "--provider local" in fixes[0]


def test_doctor_flags_selected_local_server_even_with_another_local_up_and_a_key(monkeypatch):
    # Another local server lists models and a cloud key is set: neither runs the selected model.
    _clear_keys(monkeypatch)
    monkeypatch.setenv("OPENROUTER_API_KEY", "x")
    fixes = doctor_fixes(ALL_OK, {"openrouter"}, {"ollama", "vllm"}, Config(provider="lmstudio:qwen", decider="local"))
    assert len(fixes) == 1 and "LM Studio" in fixes[0] and "--provider local" in fixes[0]


def test_doctor_fix_for_unreachable_local_provider_with_a_key_for_another(monkeypatch):
    _clear_keys(monkeypatch)
    monkeypatch.setenv("OPENROUTER_API_KEY", "x")
    fixes = doctor_fixes(ALL_OK, {"openrouter"}, set(), Config(provider="vllm:qwen", decider="local"))
    assert len(fixes) == 1 and "vLLM" in fixes[0] and "--provider openrouter:" in fixes[0]


def test_servers_without_a_vision_model_are_not_up():
    local = [
        ("ollama", "reachable at http://127.0.0.1:11434/v1 (3 models, 0 can see images)"),
        ("lmstudio", "reachable at http://127.0.0.1:1234/v1 (2 models, 1 can see images)"),
        ("llamacpp", "reachable at http://127.0.0.1:8080/v1 (10 models, 10 can see images)"),
        ("vllm", "not running (http://127.0.0.1:8000/v1)"),
    ]
    assert cli._local_up(local) == {"lmstudio", "llamacpp"}


def test_linux_problems_get_linux_fixes(monkeypatch):
    for name in ("WAYLAND_DISPLAY", "DISPLAY", "DBUS_SESSION_BUS_ADDRESS"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setattr(cli.native, "find_client", lambda: None)
    fixes = doctor_fixes(cli._perm_checks_linux(), set(), {"ollama"}, Config(provider="ollama:m", decider="local"))
    assert len(fixes) == 2
    assert "inside your desktop session" in fixes[0] and "scripts/install.sh" in fixes[1]
    assert not any("System Settings" in fix for fix in fixes)
