"""A stand-in for Ollama: the API calls FreeFlow makes, with scripted replies.

    python3 fake_ollama.py --reply 'click 500 500' --reply 'done "ok"' [--log FILE]

Prints "PORT n", answers each /api/chat with the next reply (the last one
repeats) and writes what it was asked to FILE, one JSON object per request
(sizes of the images, never their bytes). Standard library only. It serves one
vision model on loopback; no model runs.
"""

import argparse
import base64
import json
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "qwen3-vl:4b"


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--reply", action="append", required=True)
    p.add_argument("--log")
    p.add_argument("--delay", type=float, default=0.0, help="seconds each reply takes, as a model does")
    a = p.parse_args()
    replies = iter(a.reply)
    last = a.reply[-1]

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def send(self, *objects):
            data = "".join(json.dumps(o) + "\n" for o in objects).encode()
            self.send_response(200)
            self.send_header("content-type", "application/x-ndjson")
            self.send_header("content-length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            if self.path == "/api/tags":
                self.send({"models": [{"name": MODEL, "size": 3_300_000_000}]})
            else:
                self.send({"models": []})

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)) or b"{}")
            if self.path == "/api/show":
                self.send({"capabilities": ["completion", "vision"]})
                return
            images = [base64.b64decode(i) for m in body.get("messages", []) for i in m.get("images", [])]
            if a.log:
                seen = {"model": body.get("model"), "options": body.get("options"), "think": body.get("think")}
                seen["images"] = [{"jpeg": i[:2] == b"\xff\xd8", "bytes": len(i)} for i in images]
                with open(a.log, "a", encoding="utf-8") as f:
                    f.write(json.dumps(seen) + "\n")
            if not body.get("messages"):
                self.send({"done": True})  # an empty chat only loads the model
                return
            time.sleep(a.delay)
            reading = (body.get("options") or {}).get("num_predict") == 1  # only reads ahead, no task yet
            text = "" if reading else next(replies, last) + "\n"
            self.send(
                {"message": {"role": "assistant", "content": text}, "done": False},
                {"message": {"content": ""}, "done": True, "prompt_eval_count": 1, "eval_count": 1},
            )

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    print(f"PORT {server.server_address[1]}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
