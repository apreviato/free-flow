"""Keys saved in the app, services the user adds, and the ChatGPT sign-in."""

import asyncio
import base64
import json
import os
import socket
import sys
import time
from types import SimpleNamespace
from urllib.parse import parse_qs, urlsplit

import httpx
import pytest

from freeflow import chatgpt_account, config, desktop, redact, services, vault
from freeflow.cli import _vendor_has_key
from freeflow.config import Config, load_config, split_spec
from freeflow.providers import _http, get_provider
from freeflow.providers.base import Frame, Message, ProviderError
from freeflow.safety.egress import NotLocal, is_local, require_local

SECRET = "-".join(["gsk", "synthetic0123456789"])  # built at runtime


@pytest.fixture
def home(tmp_path, monkeypatch):
    monkeypatch.setattr(config, "CONFIG_PATHS", [tmp_path / "config.toml"])
    return tmp_path


def jwt(claims):
    return ".".join(["x", base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("="), "y"])


def signed_in(**extra):
    vault.update(
        "chatgpt",
        {"access": "access-1", "refresh": "refresh-1", "expires": time.time() + 3600, "account": "acc", **extra},
    )


def run_desktop(monkeypatch, capsysbinary, *args, stdin=""):
    from freeflow.cli import build_parser

    monkeypatch.setattr(sys, "stdin", SimpleNamespace(read=lambda: stdin))
    parsed = build_parser().parse_args(["desktop", *args])
    code = parsed.func(parsed)
    out = capsysbinary.readouterr().out.decode()
    return code, [json.loads(line) for line in out.splitlines()]


# ------------------------------------------------------------------- the vault
def test_a_saved_key_is_found_after_the_environments_and_is_scrubbed(home, monkeypatch):
    monkeypatch.delenv("OPENAI_API_KEY", raising=False)
    cfg = Config()
    assert cfg.api_key("openai") is None and cfg.api_key_source("openai") is None
    vault.set_key("openai", SECRET)
    assert cfg.api_key("openai") == SECRET and cfg.api_key_source("openai") == "the saved keys"
    assert SECRET not in redact.redact(f"bad key {SECRET}")
    monkeypatch.setenv("OPENAI_API_KEY", "from-the-environment")
    assert cfg.api_key("openai") == "from-the-environment" and cfg.api_key_source("openai") == "OPENAI_API_KEY"
    vault.set_key("openai", "")
    assert vault.load() == {}


def test_the_key_file_is_for_this_user_only(home):
    vault.set_key("openai", SECRET)
    if sys.platform == "win32":
        assert SECRET.encode() not in vault.path().read_bytes()
    else:
        assert vault.path().stat().st_mode & 0o077 == 0
    assert [p.name for p in home.iterdir()] == ["secrets.json"]


def test_a_damaged_key_file_is_reported_and_never_overwritten(home):
    vault.path().write_text("not json")
    assert Config().api_key("openai") is None
    with pytest.raises(vault.VaultError, match="delete the file"):
        vault.set_key("openai", SECRET)
    assert vault.path().read_text() == "not json"


# ---------------------------------------------------------- services of the user
def test_the_settings_screen_adds_changes_and_removes_a_service(home, monkeypatch, capsysbinary):
    path = home / "config.toml"
    path.write_text('# mine\nprovider = "local"\n\n[ollama]\nthink = false\n')
    form = {"label": "My Groq", "base_url": "https://api.example.com/v1/chat/completions", "api": "chat", "key": SECRET}
    code, out = run_desktop(monkeypatch, capsysbinary, "add-service", stdin=json.dumps(form))
    assert (code, out) == (0, [{"name": "my-groq"}])
    cfg = load_config()
    assert cfg.providers == {"my-groq": {"api": "chat", "base_url": "https://api.example.com/v1", "label": "My Groq"}}
    assert cfg.api_key("my-groq") == SECRET and SECRET not in path.read_text()
    assert cfg.ollama["think"] is False and path.read_text().startswith("# mine\n")

    # Saved again without a key: the key stays.
    form = {"name": "my-groq", "label": "My Groq", "base_url": "https://other.example.com/v1", "api": "responses"}
    run_desktop(monkeypatch, capsysbinary, "add-service", stdin=json.dumps(form))
    cfg = load_config()
    assert cfg.providers["my-groq"]["base_url"] == "https://other.example.com/v1" and cfg.api_key("my-groq") == SECRET
    assert path.read_text().count("[providers.my-groq]") == 1

    desktop.save(["provider=my-groq:some-model"])
    shown = services.listed(load_config())[-1]
    assert shown["name"] == "my-groq" and shown["key"] == "the saved keys" and SECRET not in json.dumps(shown)
    run_desktop(monkeypatch, capsysbinary, "forget", "my-groq")
    cfg = load_config()
    assert cfg.providers == {} and cfg.provider == "local" and cfg.api_key("my-groq") is None
    assert cfg.ollama["think"] is False


@pytest.mark.parametrize(
    "form, why",
    [
        ({"label": "OpenAI", "base_url": "https://x.example/v1"}, "built in"),
        ({"label": "", "base_url": "https://x.example/v1"}, "name"),
        ({"label": "X", "base_url": "http://x.example/v1"}, "cleartext"),
        ({"label": "X", "base_url": "https://a:b" + "@x.example/v1"}, "credentials"),
        ({"label": "X", "base_url": ""}, "http"),
        ({"label": "X", "base_url": "https://x.example/v1", "api": "smtp"}, "api"),
    ],
)
def test_a_wrong_service_is_refused_in_words(home, monkeypatch, capsysbinary, form, why):
    code, out = run_desktop(monkeypatch, capsysbinary, "add-service", stdin=json.dumps(form))
    assert code == 1 and why in out[0]["error"]
    assert not (home / "config.toml").exists()


def test_a_service_speaks_the_api_it_names(home):
    cfg = Config()
    for api in config.PROVIDER_APIS:
        cfg.providers[api] = config.checked_provider(api + "x", {"base_url": "https://x.example/v1", "api": api})
    vault.set_key("chat", SECRET)
    chat, responses, anthropic = (get_provider(f"{api}:m/1", cfg) for api in config.PROVIDER_APIS)
    assert chat.name == "chat:m/1" and chat.headers()["authorization"] == f"Bearer {SECRET}"
    assert type(responses).__name__ == "OpenAIResponses" and type(anthropic).__name__ == "AnthropicProvider"
    assert _vendor_has_key(cfg, "responses:m")  # a service may take no key
    with pytest.raises(ValueError, match="unknown provider vendor"):
        get_provider("nobody:m", cfg)


def test_where_a_service_is_decides_whether_it_is_local(home):
    cfg = Config(local_only=True)
    cfg.providers["here"] = {"base_url": "http://127.0.0.1:9000/v1", "api": "chat"}
    cfg.providers["away"] = {"base_url": "https://api.example.com/v1", "api": "chat"}
    assert is_local("provider", "here:m", cfg) and is_local("decider", "structured:here:m", cfg)
    assert not is_local("provider", "here:big:cloud", cfg)
    with pytest.raises(NotLocal):
        require_local("provider", "away:m", cfg)


def test_a_folders_own_config_cannot_add_a_service(home, monkeypatch, tmp_path):
    assert "providers" in config.CWD_CONFIG_UNTRUSTED


def test_models_are_listed_without_the_ones_that_cannot_plan(home):
    cfg = Config()
    cfg.providers["mine"] = {"base_url": "https://api.example.com/v1", "api": "chat"}
    vault.set_key("mine", SECRET)
    seen = []

    def answer(request):
        seen.append(request)
        rows = [{"id": i} for i in ("vision-2", "text-embedding-3", "whisper-1", "vision-1")]
        return httpx.Response(200, json={"data": rows})

    found = asyncio.run(services.models(cfg, "mine", httpx.MockTransport(answer)))
    assert found == ["vision-1", "vision-2"]
    assert str(seen[0].url) == "https://api.example.com/v1/models"
    assert seen[0].headers["authorization"] == f"Bearer {SECRET}"
    refused = httpx.MockTransport(lambda _: httpx.Response(401, json={"error": SECRET}))
    with pytest.raises(services.ServiceError, match="did not accept the key"):
        asyncio.run(services.models(cfg, "mine", refused))


def test_gemini_models_lose_their_prefix():
    rows = [
        {"name": "models/gemini-x", "supportedGenerationMethods": ["generateContent"]},
        {"name": "models/embedding-1", "supportedGenerationMethods": ["embedContent"]},
    ]
    assert services._ids({"models": rows}) == ["gemini-x"]


def test_local_only_also_stops_the_list_of_models(home, monkeypatch, capsysbinary):
    (home / "config.toml").write_text("local_only = true\n")
    monkeypatch.setattr(services, "models", lambda *a: pytest.fail("asked a cloud service"))
    code, out = run_desktop(monkeypatch, capsysbinary, "models", "openai")
    assert code == 1 and "never send anything" in out[0]["error"]


def test_a_key_comes_in_on_standard_input(home, monkeypatch, capsysbinary):
    assert run_desktop(monkeypatch, capsysbinary, "key", "openai", stdin=f"{SECRET}\n") == (0, [])
    assert vault.key("openai") == SECRET


# ------------------------------------------------------------ the ChatGPT plan
class FakeOpenAI:
    def __init__(self, monkeypatch):
        self.forms, self.status = [], 200
        real = httpx.AsyncClient
        monkeypatch.setattr(chatgpt_account, "_client", lambda: real(transport=httpx.MockTransport(self.answer)))

    def answer(self, request):
        if request.url.path.endswith("/models"):
            rows = [
                {"slug": "gpt-9-codex", "visibility": "list", "input_modalities": ["text", "image"]},
                {"slug": "gpt-9-hidden", "visibility": "hide"},
                {"slug": "gpt-9-text", "visibility": "list", "input_modalities": ["text"]},
                {"slug": "codex-auto-review", "visibility": "list"},
            ]
            return httpx.Response(200, json={"models": rows})
        if request.url.host == "registry.npmjs.org":
            return httpx.Response(200, json={"version": "0.999.1"})
        self.forms.append({k: v[0] for k, v in parse_qs(request.content.decode()).items()})
        auth = {"https://api.openai.com/auth": {"chatgpt_account_id": "acc-1"}}
        return httpx.Response(
            self.status,
            json={
                "access_token": f"access-{len(self.forms)}",
                "refresh_token": f"refresh-{len(self.forms)}",
                "id_token": jwt({"email": "someone", **auth}),
                "expires_in": 3600,
            },
        )


@pytest.fixture
def openai(home, monkeypatch):
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        monkeypatch.setattr(chatgpt_account, "CALLBACK_PORT", s.getsockname()[1])
    return FakeOpenAI(monkeypatch)


def sign_in(visit, wait=20.0):
    """Sign in while `visit(get, state)` plays the browser."""

    async def go():
        tasks = []

        def show(url):
            asked = parse_qs(urlsplit(url).query)
            where = f"http://127.0.0.1:{chatgpt_account.CALLBACK_PORT}"

            async def browser():
                async with httpx.AsyncClient(trust_env=False) as c:
                    return await visit(lambda path, **q: c.get(where + path, params=q), asked["state"][0])

            tasks.append(asyncio.ensure_future(browser()))

        try:
            return await chatgpt_account.sign_in(show, wait=wait)
        finally:
            for t in tasks:
                await t

    return asyncio.run(go())


def test_sign_in_takes_only_its_own_answer(openai):
    pages = []

    async def visit(get, state):
        pages.append(await get("/auth/callback", code="stolen", state="another"))
        pages.append(await get("/elsewhere", code="c", state=state))
        pages.append(await get("/auth/callback", code="the-code", state=state))

    account = sign_in(visit)
    assert [p.status_code for p in pages] == [400, 404, 200]
    assert "default-src 'none'" in pages[2].headers["content-security-policy"]
    (form,) = openai.forms
    assert form["code"] == "the-code" and form["client_id"] == "app_EMoamEEZ73f0CkXaXp7hrann"
    assert form["redirect_uri"].endswith("/auth/callback") and len(form["code_verifier"]) >= 43
    assert (account["email"], account["account"]) == ("someone", "acc-1")
    assert chatgpt_account.account()["access"] == "access-1"
    assert "access-1" not in redact.redact("oops access-1")


def test_the_sign_in_page_is_the_codex_one():
    asked = parse_qs(urlsplit(chatgpt_account.authorize_url("s", "v")).query)
    assert asked["redirect_uri"] == ["http://localhost:1455/auth/callback"]
    assert asked["code_challenge_method"] == ["S256"] and asked["originator"] == ["freeflow"]
    assert asked["scope"] == ["openid profile email offline_access"]


def test_a_declined_or_forgotten_sign_in_says_so(openai):
    with pytest.raises(chatgpt_account.SignInError, match="declined"):
        sign_in(lambda get, state: get("/auth/callback", error="access_denied", state=state))
    with pytest.raises(chatgpt_account.SignInError, match="Nobody signed in"):
        sign_in(lambda get, state: asyncio.sleep(0), wait=0.05)
    assert chatgpt_account.account() is None


def test_an_old_token_is_renewed_and_a_refused_one_signs_out(openai):
    signed_in(expires=time.time() + 30)
    assert asyncio.run(chatgpt_account.access())["access"] == "access-1"
    assert openai.forms[0]["grant_type"] == "refresh_token" and openai.forms[0]["refresh_token"] == "refresh-1"
    signed_in(expires=0, refresh="refresh-old")
    openai.status = 500
    with pytest.raises(ProviderError):
        asyncio.run(chatgpt_account.access())
    assert chatgpt_account.account()  # a server error is not a refusal
    openai.status = 401
    with pytest.raises(ProviderError, match="Sign in again"):
        asyncio.run(chatgpt_account.access())
    assert chatgpt_account.account() is None


def test_the_plans_models_that_can_see(openai):
    signed_in()
    assert asyncio.run(chatgpt_account.models()) == ["gpt-9-codex"]


def test_a_signed_in_plan_answers_through_the_responses_api(home, monkeypatch):
    cfg = Config()
    signed_in()
    provider = get_provider("chatgpt:gpt-9-codex", cfg)
    asked = []

    def answer(request):
        asked.append(request)
        events = [
            {"type": "response.output_text.delta", "delta": "press win\n"},
            {"type": "response.completed", "response": {"usage": {"input_tokens": 5, "output_tokens": 2}}},
        ]
        return httpx.Response(200, text="".join(f"data: {json.dumps(e)}\n\n" for e in events))

    async def go():
        c = httpx.AsyncClient(transport=httpx.MockTransport(answer))
        monkeypatch.setattr("freeflow.providers.openai_responses.client", lambda _: c)
        messages = [Message("system", "rules"), Message("user", "open it")]
        return [t async for t in provider.stream(messages, images=[Frame(b"j", 4, 2, 0.0)])]

    assert asyncio.run(go()) == ["press win\n"]
    (request,) = asked
    body = json.loads(request.content)
    assert str(request.url) == "https://chatgpt.com/backend-api/codex/responses"
    assert request.headers["chatgpt-account-id"] == "acc" and request.headers["originator"] == "freeflow"
    assert body["instructions"] == "rules" and body["store"] is False and "max_output_tokens" not in body
    assert [i["role"] for i in body["input"]] == ["user"] and provider.name == "chatgpt:gpt-9-codex"


def test_the_plan_leaves_this_computer_so_local_only_refuses_it(home):
    signed_in()
    assert not is_local("provider", "chatgpt:gpt-9-codex", Config())


# ------------------------------------------------------------ pictures and TLS
def test_the_screenshot_size_follows_the_model():
    cfg = Config(provider="ollama:qwen3-vl:4b")
    assert cfg.frame_edge() == 1024
    cfg.provider = "openai:gpt-9"
    assert cfg.frame_edge() == 1280
    cfg.max_edge = 800
    assert cfg.frame_edge() == 800


def test_cloud_connections_trust_the_computers_certificates(monkeypatch):
    seen = {}
    monkeypatch.setattr(_http.httpx, "AsyncClient", lambda **kw: seen.update(kw) or SimpleNamespace(is_closed=False))

    async def go(url):
        _http._clients.clear()
        _http.client(url)
        return seen["verify"]

    assert asyncio.run(go("https://api.example.com/v1")) is not True
    assert asyncio.run(go("http://127.0.0.1:8080/v1")) is True
    _http._clients.clear()


def test_split_spec_keeps_a_models_own_colon():
    assert split_spec("my-groq:org/model:free") == ("my-groq", "org/model:free") and os.sep
