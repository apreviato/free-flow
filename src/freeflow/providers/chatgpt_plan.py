"""`chatgpt:<model>` for a user signed in with their ChatGPT plan in FreeFlow
(chatgpt_account.py): the Responses API, on the plan's own address.

Without that sign-in, `chatgpt:` runs the user's Codex CLI (chatgpt.py).
"""

from __future__ import annotations

from .. import chatgpt_account
from .base import ProviderError
from .openai_responses import OpenAIResponses, inputs


class ChatGPTPlan(OpenAIResponses):
    label = "ChatGPT"
    coordinate_space = "pixels"

    def __init__(self, model: str = "", *, effort: str = "low"):
        super().__init__(model or "default", base_url=chatgpt_account.BASE_URL, vendor="chatgpt")
        self.effort = effort

    async def warm(self) -> None:
        """Renew the sign-in now, so the first request does not wait for it."""
        await chatgpt_account.access()

    async def request(self, messages, images, max_tokens) -> tuple[dict[str, str], dict]:
        account = await chatgpt_account.access()
        if self.model == "default":
            found = account.get("models") or await chatgpt_account.models()
            if not found:
                raise ProviderError("Your ChatGPT plan lists no model that FreeFlow can use.")
            self.model = found[0]
            self.name = f"chatgpt:{self.model}"
        # The plan keeps nothing between requests, takes no output limit, and
        # wants the system prompt as `instructions`.
        body = {
            "model": self.model,
            "instructions": "\n\n".join(m.content for m in messages if m.role == "system"),
            "input": inputs([m for m in messages if m.role != "system"], images),
            "stream": True,
            "store": False,
        }
        if self.effort:
            body["reasoning"] = {"effort": self.effort}
        return chatgpt_account.headers(account), body
