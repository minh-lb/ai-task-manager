"""Check actual Next output over an ephemeral Rust loopback listener."""
import subprocess
import urllib.request
from pathlib import Path
root=Path(__file__).resolve().parent
with subprocess.Popen([str(root/"target/debug/atm-m0"),"serve",str(root/"web/out")],stdout=subprocess.PIPE,text=True) as child:
    try:
        address=child.stdout.readline().strip()
        assert address.startswith("127.0.0.1:")
        with urllib.request.urlopen(f"http://{address}/tasks/",timeout=5) as response:
            assert response.status == 200
            assert b"ATM static export spike" in response.read()
        assert child.wait(timeout=5) == 0
        print("PASS: Next.js static output served over Rust loopback")
    finally:
        if child.poll() is None:
            child.kill()
