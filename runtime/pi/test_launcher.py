"""Actual pinned private launcher, isolated synthetic loopback provider only."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parent
seen = []
errors = []

class Provider(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        try:
            assert self.path == "/v1/chat/completions"
            assert self.headers["Authorization"] == "Bearer fixture-not-a-secret"
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert not request.get("tools"), "host or extension tool exposed"
            assert "private-launcher-probe" in json.dumps(request["messages"])
            seen.append(True)
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for delta, reason in [({"role": "assistant", "content": "ATM_PRIVATE_OK"}, None), ({}, "stop")]:
                value = {"id":"fixture","object":"chat.completion.chunk","created":1,"model":"atm-fixture","choices":[{"index":0,"delta":delta,"finish_reason":reason}]}
                self.wfile.write(("data: " + json.dumps(value) + "\n\n").encode())
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
        except Exception as exc:
            errors.append(type(exc).__name__)
            self.send_error(500, "fixture assertion failed")

def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        env = dict(os.environ)
        env.update(ATM_TEST_PI_FIXTURE_URL=f"http://127.0.0.1:{server.server_port}/v1",
                   ATM_TEST_PI_ROOT=str(ROOT), ATM_TEST_PI_NODE=str(Path(shutil.which("node")).resolve()))
        subprocess.run(["cargo","test","--locked","-p","atm-infrastructure","--lib",
                        "pi_launcher::tests::pinned_private_launcher_loopback","--","--nocapture"],
                       cwd=ROOT.parent.parent, env=env, check=True, timeout=180)
        assert seen == [True] and not errors, (len(seen), errors)
        print("PASS: pinned private launcher, no model tools, synthetic loopback only")
    finally:
        server.shutdown()
        server.server_close()

if __name__ == "__main__":
    main()
