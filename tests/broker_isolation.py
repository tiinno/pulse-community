"""Use a disposable fake Engine socket only. Run after building pulse-community:local."""
from contextlib import ExitStack
import os
import secrets
import re
import subprocess
import time

fixture = r"""
import json, os, socket, struct
engine = socket.socket(socket.AF_UNIX)
engine.bind('/work/mock.sock')
os.chown('/work/mock.sock', 0, 988)
os.chmod('/work/mock.sock', 0o660)
engine.listen()
print('ready', flush=True)
while True:
    conn, _ = engine.accept()
    with conn:
        _, uid, gid = struct.unpack('3i', conn.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
        first = conn.makefile('rb').readline()
        print(uid, gid, first.decode().strip(), flush=True)
        if first == b'GET /v1.44/containers/json?all=1 HTTP/1.1\r\n':
            rows = [{'Id':'a'*64,'Names':['/demo'],'State':'running','Command':'private-marker'},
                    {'Id':'b'*64,'Names':['/off'],'State':'exited'}]
            for row in rows:
                row["Created"] = 1
            rows[0]["Labels"] = {"logging":"promtail"}
            body = json.dumps(rows).encode()
        elif b"/logs?" in first:
            body = b""
        else:
            body = b'{}'
        conn.sendall(b'HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n'%len(body) + body)
"""


def docker(*args):
    return subprocess.run(["docker", *args], capture_output=True, text=True,
                          check=True, timeout=30).stdout.strip()


def run(*args):
    cid = docker("run", "--pull=never", "-d", "--network", "none", "--read-only", *args)
    cleanup.callback(docker, "rm", "-fv", cid)
    return cid


def wait_for(cid, condition):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if condition():
            return
        if docker("inspect", "-f", "{{.State.Running}}", cid) != "true":
            raise RuntimeError("Fixture exited before it became ready")
        time.sleep(0.25)
    raise TimeoutError("Fixture readiness timeout")


with ExitStack() as cleanup:
    volume = "brokercheck" + secrets.token_hex(6)
    docker("volume", "create", volume)
    cleanup.callback(docker, "volume", "rm", volume)
    server = run("-v", volume + ":/work", os.getenv("PULSE_FIXTURE_IMAGE", "python:3.12-slim"),
                 "python", "-c", fixture)
    path = docker("volume", "inspect", "-f", "{{.Mountpoint}}", volume) + "/mock.sock"
    wait_for(server, lambda: docker("logs", server) == "ready")
    args = ["--user", "0:0", "--cap-drop", "ALL", "--cap-add", "SETUID", "--cap-add", "SETGID",
            "--security-opt", "no-new-privileges", "-e", "PULSE_PG_PASSWORD=fixture-marker",
            "-v", path + ":/run/pulse-engine/docker.sock:ro", os.getenv("PULSE_TEST_IMAGE", "pulse-community:local"),
            "--docker=internal"]
    agent = run(*args)
    wait_for(agent, lambda: len(docker("logs", server).splitlines()) >= 3)
    docker("exec", agent, "/usr/local/bin/tiinno-pulse", "--healthcheck")
    requests = docker("logs", server).splitlines()
    assert requests == ["ready", "65532 988 GET /v1.44/containers/json?all=1 HTTP/1.1",
                        "65532 988 GET /v1.44/containers/" + "a"*64 + "/stats?stream=false HTTP/1.1"], requests
    worker = docker("exec", agent, "cat", "/proc/1/task/1/children").strip()
    assert worker.isdigit()
    for pid, uid, gid in [("1", 65534, 65534), (worker, 65532, 988)]:
        status = docker("exec", agent, "cat", "/proc/" + pid + "/status")
        fields = dict(line.split(":", 1) for line in status.splitlines() if ":" in line)
        assert fields["Uid"].split() == [str(uid)] * 4
        assert fields["Gid"].split() == [str(gid)] * 4
        assert not fields["Groups"].strip() and fields["NoNewPrivs"].strip() == "1"
        assert all(int(fields[k], 16) == 0 for k in ("CapEff", "CapPrm", "CapAmb", "CapInh"))
    docker("exec", "-u", "65534:65534", agent, "sh", "-ec",
           f"test ! -x /run/pulse-engine && ! stat /run/pulse-engine/docker.sock && "
           f"! cat /proc/{worker}/environ >/dev/null && test ! -S /var/run/docker.sock")
    docker("exec", "-u", "65532:988", agent, "sh", "-ec",
           f"test $(wc -c </proc/{worker}/environ) -eq 0 && ! cat /proc/1/environ >/dev/null")
    docker("exec", "-u", "65532:988", agent, "sh", "-c", "kill -KILL " + worker)
    assert docker("wait", agent) == "1"
    print("Only list and running stats, UID and capability separation, empty worker env, exit on worker loss passed")
    def refuse(flags, reason):
        rejected = run(*flags)
        assert docker("wait", rejected) == "1"
        print(reason, "refused")

    refuse([arg.removesuffix(":ro") for arg in args], "Writable Engine mount")
    refuse(args[:-1] + ["--docker=proxy"], "Root agent command override")
    refuse(args[:-1] + ["--docker=worker"], "Worker with privileges and credentials")
    log_args = ["-v", "/var/lib/pulse/broker", "-e", "PULSE_LOG_CONTAINERS=demo",
                "-e", "PULSE_LOKI_URL=http://127.0.0.1:3100/loki/api/v1/push", *args]
    reader = run(*log_args)
    wait_for(reader, lambda: "/logs?" in docker("logs", server))
    reads = [line for line in docker("logs", server).splitlines() if "/logs?" in line]
    pattern = (r"65532 988 GET /v1\.44/containers/a{64}/logs\?stdout=1&stderr=1&"
               r"timestamps=1&follow=0&since=\d+&until=\d+ HTTP/1\.1")
    assert reads and all(re.fullmatch(pattern, line) for line in reads), reads
    docker("exec", reader, "/usr/local/bin/tiinno-pulse", "--healthcheck")
    docker("stop", "-t", "1", reader)
    print("Opt-in broker read only selected full ID with bounded GET")
    docker("exec", server, "chmod", "666", "/work/mock.sock")
    unsafe = run(*args)
    assert docker("wait", unsafe) == "1"
    print("World-writable mock socket refused")
