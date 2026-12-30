"""Actual pinned private launcher/bridge, isolated synthetic loopback provider only."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parent
TESTER = "--tester-unavailable" in sys.argv
UNAVAILABLE = "--bridge-unavailable" in sys.argv or TESTER
BRIDGE = "--bridge" in sys.argv or UNAVAILABLE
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
            messages = request["messages"]
            if BRIDGE:
                names = sorted(tool["function"]["name"] for tool in request.get("tools", []))
                assert names == (["atm_list", "atm_read", "atm_run_check"] if TESTER else ["atm_list", "atm_read"]), names
                assert "private-bridge-probe" in json.dumps(messages)
                assert "ATM_BRIDGE_TOKEN" not in json.dumps(request)
                assert "/tmp/atm-pi-" not in json.dumps(request)
                tool_results = [m for m in messages if m["role"] == "tool"]
                if tool_results:
                    contents = json.dumps(tool_results)
                    if UNAVAILABLE:
                        assert "BROKER_UNAVAILABLE" in contents
                        assert "fixture-capability-not-a-secret" not in contents
                        assert "/tmp/atm-pi-" not in contents
                    else:
                        assert "fixture" in contents and "sha256" in contents
                    seen.append("result")
                    # Actual pinned Pi transport returns a strict structured
                    # Goal-shaped synthetic response, not real provider evidence.
                    goal = {"objective":"ATM_BRIDGE_FIXTURE_ONLY","scope":[{"repositoryId":"00000000-0000-4000-8000-000000000001","allowedPrefixes":["src"]}],"acceptanceCriteria":[{"id":"manual","description":"synthetic review","expected":"fixture","method":"manual","required":True,"checkIds":[]}],"constraints":["Development fixture only"],"assumptions":[],"questions":[]}
                    chunks = [({"role":"assistant","content":"ATM_BRIDGE_UNAVAILABLE_OK" if UNAVAILABLE else json.dumps(goal,separators=(",",":"))},None),({},"stop")]
                else:
                    seen.append("tool")
                    args = json.dumps({"checkId":"00000000-0000-4000-8000-000000000001"} if TESTER else {"repo":"00000000-0000-4000-8000-000000000001","path":"src/file"})
                    chunks = [({"role":"assistant","tool_calls":[{"index":0,"id":"call_bridge","type":"function","function":{"name":"atm_run_check" if TESTER else "atm_read","arguments":args}}]},None),({},"tool_calls")]
            else:
                assert not request.get("tools"), "host or extension tool exposed"
                assert "private-launcher-probe" in json.dumps(messages)
                seen.append("answer")
                chunks = [({"role":"assistant","content":"ATM_PRIVATE_OK"},None),({},"stop")]
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for delta, reason in chunks:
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
        # CI explicitly supplies a private installed bundle; local developer
        # verification defaults to the trusted checkout package.
        env.setdefault("ATM_TEST_PI_ROOT", str(ROOT))
        env.setdefault("ATM_TEST_PI_NODE", str(Path(shutil.which("node")).resolve()))
        bundle = Path(env["ATM_TEST_PI_ROOT"])
        package = bundle / "node_modules/@earendil-works/pi-coding-agent"
        for label, path in [("runtime",bundle),("node",Path(env["ATM_TEST_PI_NODE"])),("node_modules",bundle/"node_modules"),("package",package),("manifest",package/"package.json"),("cli",package/"dist/bundle/cli.js")]:
            print(f"fixture {label} mode: {path.stat().st_mode & 0o777:o}", flush=True)
        env["ATM_TEST_PI_BRIDGE_URL" if BRIDGE else "ATM_TEST_PI_FIXTURE_URL"] = f"http://127.0.0.1:{server.server_port}/v1"
        if UNAVAILABLE:
            env["ATM_TEST_PI_BRIDGE_UNAVAILABLE"] = "1"
        if TESTER:
            env["ATM_TEST_PI_BRIDGE_TESTER"] = "1"
        test = "pinned_private_bridge_loopback" if BRIDGE else "pinned_private_launcher_loopback"
        subprocess.run(["cargo","test","--locked","-p","atm-infrastructure","--lib",
                        f"pi_launcher::tests::{test}","--","--nocapture"],
                       cwd=ROOT.parent.parent, env=env, check=True, timeout=180)
        assert seen == (["tool","result"] if BRIDGE else ["answer"]) and not errors, (seen, errors)
        print(f"PASS: pinned private {'bridge' if BRIDGE else 'launcher'}, synthetic loopback only")
    finally:
        server.shutdown()
        server.server_close()

if __name__ == "__main__":
    main()
