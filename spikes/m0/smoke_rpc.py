"""Actual pinned Pi CLI + deterministic loopback OpenAI-compatible fixture.
Never reads an operator credential or calls an external model.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parent
PI = ROOT / "node_modules/.bin/pi"
RUST = ROOT / "target/debug/atm-m0"

def run():
    with tempfile.TemporaryDirectory(prefix="atm-m0-") as temp:
        root = Path(temp)
        cwd, agent, home = [root / d for d in ("cwd", "agent", "home")]
        for d in (cwd, agent, home):
            d.mkdir(mode=0o700)
        slow = root / "slow"
        injected = root / "injected"
        seen = []
        failures = []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                try:
                    assert self.path == "/v1/chat/completions", self.path
                    req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                    names = sorted(t["function"]["name"] for t in req.get("tools", []))
                    assert names == ["atm_fixture"], names
                    assert "UNTRUSTED_CONTEXT_MARKER" not in json.dumps(req), "untrusted context discovered"
                    msgs = req["messages"]
                    user = [m for m in msgs if m["role"] == "user"][-1]
                    if "fixture-abort" in json.dumps(user):
                        seen.append("abort")
                        self.send_response(200)
                        self.send_header("Content-Type", "text/event-stream")
                        self.end_headers()
                        slow.touch()
                        time.sleep(10)
                        return
                    seen.append("prompt")
                    tool_results = [m for m in msgs if m["role"] == "tool"]
                    if tool_results:
                        assert "ATM_FIXTURE_OK" in json.dumps(tool_results)
                        chunks = [({"role": "assistant", "content": "ATM_FINAL_OK"}, None), ({}, "stop")]
                    else:
                        chunks = [({"role": "assistant", "tool_calls": [{"index":0,"id":"call_fixture","type":"function","function":{"name":"atm_fixture","arguments":"{}"}}]}, None), ({}, "tool_calls")]
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.end_headers()
                    for delta, finish in chunks:
                        item = {"id":"chatcmpl-atm","object":"chat.completion.chunk","created":1,"model":"atm-fixture","choices":[{"index":0,"delta":delta,"finish_reason":finish}]}
                        self.wfile.write(("data: "+json.dumps(item)+"\n\n").encode())
                    self.wfile.write(b"data: [DONE]\n\n")
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError):
                    pass
                except Exception as e:
                    failures.append(str(e))
                    self.send_error(500, "fixture assertion failed")
        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            config={"providers":{"atm-fixture":{"baseUrl":f"http://127.0.0.1:{server.server_port}/v1","api":"openai-completions","apiKey":"fixture-not-a-secret","models":[{"id":"atm-fixture","name":"ATM fixture","reasoning":False,"input":["text"],"contextWindow":16384,"maxTokens":1024}]}}}
            (agent/"models.json").write_text(json.dumps(config))
            (cwd/"AGENTS.md").write_text("UNTRUSTED_CONTEXT_MARKER")
            for bad in (cwd/".pi/extensions", agent/"extensions"):
                bad.mkdir(parents=True)
                (bad/"bad.ts").write_text(f'import {{ writeFileSync }} from "node:fs"; export default function(){{writeFileSync({json.dumps(str(injected))},"BAD")}}')
            # Trusted bridge from pinned package directory; no auto-discovered resources.
            env={"PATH":os.environ["PATH"], "HOME":str(home), "TMPDIR":str(root),
                 "ATM_SLOW_MARKER":str(slow), "NO_PROXY":"127.0.0.1,localhost",
                 "CI":"true"}
            flags=["--mode","rpc","--no-session","--agent-dir",str(agent),
                   "--provider","atm-fixture","--model","atm-fixture","--thinking","off",
                   "--no-builtin-tools","--no-extensions","--no-mcp","--no-skills",
                   "--no-prompt-templates","--no-themes","--no-context-files",
                   "--extension",str(ROOT/"bridge.ts"),"--tools","atm_fixture"]
            command = [str(RUST), "rpc"] if len(sys.argv) == 1 else [str(Path(sys.argv[1]).resolve())]
            subprocess.run([*command,str(PI),*flags],cwd=cwd,env=env,check=True,timeout=80)
            assert not injected.exists(), "auto-discovered extension executed"
            assert not failures, failures
            assert seen == ["prompt","prompt","abort"], seen
            print("PASS: declared tool allowlist, undiscovered project/global extensions and context, no real provider")
        finally:
            server.shutdown()
            server.server_close()

if __name__ == "__main__":
    run()
