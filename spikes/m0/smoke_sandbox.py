"""M0 Docker boundary feasibility test; no user paths or secrets.
Do not treat this as the production broker or as proof on untested OSes.
"""
import os
from pathlib import Path
import stat
import subprocess
import tempfile
import time
import uuid

IMAGE = "alpine:3.23.2@sha256:865b95f46d98cf867a156fe4a135ad3fe50d2056aa3f25ed31662dff6da4eb62"

def validate_mount(root: Path, candidate: Path):
    # M0 tests a private, quiescent tree. M4 must hold ownership/exclusive
    # access or use race-resistant path handles during provisioning.
    root = root.resolve(strict=True)
    relative = candidate.relative_to(root)
    if not relative.parts or any(part in ("..", ".") for part in relative.parts):
        raise ValueError("unsafe relative mount")
    current = root
    for part in relative.parts:
        current = current / part
        if current.is_symlink():
            raise ValueError("symlink in mount path")
    if not candidate.is_dir():
        raise ValueError("mount must be a directory")
    for entry in candidate.rglob("*"):
        info = entry.lstat()
        if stat.S_ISDIR(info.st_mode):
            continue
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            raise ValueError("unsupported link or file type")
    return str(candidate.resolve(strict=True))

def run(*args, check=True):
    return subprocess.run(["docker",*args],check=check,text=True,capture_output=True,timeout=120)

def rejects(root, candidate):
    try:
        validate_mount(root,candidate)
    except (ValueError,FileNotFoundError):
        return
    raise AssertionError(f"unsafe mount accepted: {candidate}")

def main():
    run("version")
    run("pull",IMAGE)
    with tempfile.TemporaryDirectory(prefix="atm-sandbox-") as tmp:
        root=Path(tmp).resolve()
        allowed=root/"allowed"; readonly=root/"readonly"; private=root/"private"
        for d in (allowed,readonly,private):
            d.mkdir()
        (readonly/"data").write_text("READ_OK")
        (private/"secret").write_text("PRIVATE_FIXTURE")
        (root/"alias").symlink_to(private,target_is_directory=True)
        rejects(root,root/"alias")
        rejects(root,allowed/".."/"private")
        (allowed/"escape").symlink_to(private/"secret")
        rejects(root,allowed)
        (allowed/"escape").unlink()
        os.link(private/"secret",allowed/"hardlink")
        rejects(root,allowed)
        (allowed/"hardlink").unlink()
        (allowed/"ok").write_text("START")
        # A second validation after a mount path change rejects the replacement.
        allowed.rename(root/"old")
        allowed.symlink_to(private,target_is_directory=True)
        rejects(root,allowed)
        allowed.unlink(); (root/"old").rename(allowed)
        print("PASS: preflight denies symlink, hardlink and replaced mount")
        uid,gid=os.getuid(),os.getgid()
        if uid == 0:
            raise RuntimeError("run as a nonroot operator")
        flags=["--network","none","--read-only","--cap-drop","ALL","--security-opt","no-new-privileges",
               "--pids-limit","64","--memory","128m","--cpus","0.5","--user",f"{uid}:{gid}",
               "--tmpfs","/tmp:rw,nosuid,nodev,noexec,size=16m",
               "--mount",f"type=bind,src={validate_mount(root,allowed)},dst=/work",
               "--mount",f"type=bind,src={validate_mount(root,readonly)},dst=/input,readonly"]
        script="""set -eu
test "$(id -u)" != 0
test "$(cat /input/data)" = READ_OK
echo WRITE_OK >/work/ok
if (echo nope >/input/data); then exit 20; fi
if (echo nope >/etc/atm-test); then exit 21; fi
test ! -e /var/run/docker.sock
test ! -e /root/.ssh
test ! -e "$1"
ln -s "$1" /work/escape
if cat /work/escape; then exit 22; fi
test "$(ls /sys/class/net)" = lo
if wget -q -T 2 -O- http://192.0.2.1/; then exit 23; fi
test "$(grep '^CapEff:' /proc/self/status | awk '{print $2}')" = 0000000000000000
test "$(grep '^NoNewPrivs:' /proc/self/status | awk '{print $2}')" = 1
echo SANDBOX_OK
"""
        result=run("run","--rm",*flags,IMAGE,"sh","-c",script,"fixture",str(private/"secret"))
        assert "SANDBOX_OK" in result.stdout and (allowed/"ok").read_text().strip()=="WRITE_OK"
        assert (readonly/"data").read_text()=="READ_OK" and (private/"secret").read_text()=="PRIVATE_FIXTURE"
        (allowed/"escape").unlink()
        name="atm-m0-"+uuid.uuid4().hex
        try:
            run("run","-d","--name",name,*flags,IMAGE,"sh","-c","sleep 600 & echo descendant-ready; wait")
            deadline=time.monotonic()+15
            while "descendant-ready" not in run("logs",name).stdout:
                if time.monotonic()>deadline: raise AssertionError("descendant never started")
                time.sleep(.1)
            run("kill",name)
            assert run("inspect","--format","{{.State.Running}}",name).stdout.strip()=="false"
            print("PASS: constrained mounts, nonroot read-only root, no capabilities/network/socket, container descendant shutdown")
        finally:
            run("rm","-f",name,check=False)

if __name__=="__main__":
    main()
