"""Exercise the Linux broker with a frozen synthetic cursor and two local HTTP doubles."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import time

CID = "c" * 64
OFFSET = "/var/lib/pulse/broker"


def serve():
    import socketserver
    import struct
    import threading
    from http.server import BaseHTTPRequestHandler, HTTPServer
    from urllib.parse import parse_qs, urlsplit

    root = Path("/lab")
    start = int(time.time()) - 43200
    host = root / "host"
    host.mkdir()
    (host / "disk").touch()
    (host / "meminfo").write_text("MemTotal: 1048576 kB\nMemAvailable: 524288 kB\n")
    (host / "stat").write_text("cpu 1 0 0 3 0 0 0 0\n")
    source = root / "snapshot"
    source.mkdir()
    (source / "positions.yml").write_text(
        f'positions:\n  ? path: cursor-{CID}\n'
        f'    labels: \'{{__meta_docker_container_id="{CID}", __meta_docker_container_name="/demo"}}\'\n'
        f'  : "{start}"\n')
    # The first copy is already in Loki. The identical second copy is a real event.
    rows = [(start, 7, "repeat")] * 2
    rows += [(start + i, 0, f"entry-{i}") for i in range(1, 101)]
    rows.append((start + 43195, 1, "after quiet interval"))
    expected = [[str(s * 10**9 + ns), text] for s, ns, text in rows]
    received = expected[:1]
    rows.append((start, 9, "password=synthetic-probe"))
    faults = ["short-frame", "query", "push"]
    reads = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, body=b"", status=200):
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            url = urlsplit(self.path)
            params = parse_qs(url.query)
            if url.path == "/loki/api/v1/query_range":
                assert params["query"] == ['{container="demo"}']
                assert int(params["start"][0]) == start * 10**9 + 7
                if faults[:1] == ["query"]:
                    faults.pop(0)
                    return self.reply(status=503)
                result = [{"stream": {"container": "demo", "service_name": "demo"},
                           "values": expected[:1]}]
                return self.reply(json.dumps({"status": "success", "data": {"result": result}}).encode())
            if url.path == "/v1.44/containers/json":
                return self.reply(json.dumps([dict(Id=CID, Names=["/demo"], State="running",
                                                   Created=start - 10)]).encode())
            if url.path == f"/v1.44/containers/{CID}/stats":
                return self.reply(b"{}")
            assert url.path == f"/v1.44/containers/{CID}/logs"
            lo, hi = (int(params[k][0]) for k in ("since", "until"))
            assert start <= lo < hi <= lo + 3600
            reads.append(lo)
            if faults[:1] == ["short-frame"]:
                faults.pop(0)
                return self.reply(b"\x01\x00")
            frames = bytearray()
            for s, ns, text in rows:
                if lo <= s <= hi:  # Include the next boundary to test half-open reads.
                    stamp = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(s))
                    payload = f"{stamp}.{ns:09d}Z {text}\n".encode()
                    frames.extend(struct.pack(">BxxxI", 1 + s % 2, len(payload)) + payload)
            self.reply(bytes(frames))

        def do_POST(self):
            assert self.path == "/loki/api/v1/push"
            batch = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if faults[:1] == ["push"]:
                faults.pop(0)
                return self.reply(status=503)
            for stream in batch["streams"]:
                assert stream["stream"] == {"container": "demo"}
                received.extend(stream["values"])
            self.reply(status=204)

    class Engine(socketserver.UnixStreamServer):
        def get_request(self):
            sock, _ = super().get_request()
            return sock, ("localhost", 0)

    engine = Engine("/lab/engine.sock", Handler)
    os.chown("/lab/engine.sock", 0, 988)
    os.chmod("/lab/engine.sock", 0o660)
    loki = HTTPServer(("127.0.0.1", 3100), Handler)
    for server in (engine, loki):
        threading.Thread(target=server.serve_forever, daemon=True).start()
    print(start, flush=True)
    while True:
        tick = time.monotonic_ns() // 100000000
        (host / "next").write_text(f"cpu {tick} 0 0 {tick * 3} 0 0 0 0\n")
        (host / "next").replace(host / "stat")
        if (root / "resume").exists() and len(expected) == 103:
            stamp = int((root / "resume").read_text())
            expected.append([str(stamp * 10**9), "during downtime"])
            rows.append((stamp, 0, "during downtime"))
            (root / "seeded").touch()
        if received != expected[:len(received)]:
            raise RuntimeError("Missing, duplicate, reordered or unexpected event")
        if received == expected and not faults:
            assert reads[:4] == [start] * 4
            (root / "count").write_text(str(len(received)))
        time.sleep(0.05)


def docker(*args, stdin=None):
    return subprocess.run(["docker", *args], input=stdin, check=True, capture_output=True,
                          text=True, timeout=45).stdout.strip()


def stop_agent(cid, phase):
    started = time.monotonic()
    docker("stop", "--time", "10", cid)
    elapsed = time.monotonic() - started
    state = docker("inspect", "-f", "{{.State.ExitCode}} {{.State.OOMKilled}}", cid)
    print(f"{phase}: docker stop elapsed {elapsed:.3f}s, exit/OOM {state}", flush=True)
    assert state == "0 false", f"{phase}: expected a clean agent exit"
    assert elapsed < 10, f"{phase}: stop exceeded 10 seconds"


def trial():
    with ExitStack() as cleanup:
        def volume():
            name = "logcheck" + secrets.token_hex(6)
            docker("volume", "create", name)
            cleanup.callback(docker, "volume", "rm", name)
            return name

        def launch(*args):
            cid = docker("run", "-d", "--pull=never", "--read-only", *args)
            cleanup.callback(docker, "rm", "-fv", cid)
            return cid

        def wait(condition):
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline:
                if docker("inspect", "-f", "{{.State.Running}}", server) != "true":
                    raise RuntimeError("Log fixture rejected the event sequence")
                if condition():
                    return
                time.sleep(0.3)
            raise TimeoutError("Log fixture did not reach expected checkpoint")

        lab, state = volume(), volume()
        base = docker("volume", "inspect", "-f", "{{.Mountpoint}}", lab)
        server = launch("--network", "none", "-v", lab + ":/lab",
                        os.getenv("PULSE_FIXTURE_IMAGE", "python:3.12-slim"),
                        "python", "-c", Path(__file__).read_text(), "serve")
        wait(lambda: docker("logs", server).isdigit())
        start = int(docker("logs", server))
        agent_args = ["--network", "container:" + server, "--user", "0:0", "--cap-drop=ALL",
                      "--cap-add=SETUID", "--cap-add=SETGID", "--security-opt=no-new-privileges",
                      "-v", base + "/engine.sock:/run/pulse-engine/docker.sock:ro",
                      "-v", base + "/host:/host:ro", "-e", "PULSE_HOST_MOUNTS=1",
                      "-v", state + ":" + OFFSET, "-e", "PULSE_LOG_CONTAINERS=demo",
                      "-e", "PULSE_LOKI_URL=http://127.0.0.1:3100/loki/api/v1/push",
                      os.getenv("PULSE_TEST_IMAGE", "pulse-community:local"), "--docker=internal"]
        snapshot = base + "/snapshot:/run/alloy-positions"
        bad = launch("-v", snapshot, *agent_args)
        assert docker("wait", bad) == "1", "Accepted a writable snapshot"
        first = launch("-v", snapshot + ":ro", *agent_args)
        wait(lambda: docker("exec", server, "sh", "-c", "cat /lab/count 2>/dev/null || true") == "103")
        path = f"{OFFSET}/{CID}.offset"
        wait(lambda: int(docker("exec", "-u", "65532:988", first, "cat", path)) > start + 43195)
        stop_agent(first, "After Alloy import")
        assert docker("exec", server, "cat", "/lab/count") == "103"
        # Seed the next unread second before the new process exists. A reset
        # to discovery time would skip it. Keep the snapshot unmounted.
        docker("run", "--rm", "--pull=never", "--network", "none", "--read-only",
               "-v", state + ":/state:ro", "-v", lab + ":/lab",
               os.getenv("PULSE_FIXTURE_IMAGE", "python:3.12-slim"), "sh", "-ec",
               f"cp /state/{CID}.offset /lab/stamp && mv /lab/stamp /lab/resume")
        wait(lambda: docker("exec", server, "sh", "-c", "test -f /lab/seeded && echo ok || true") == "ok")
        time.sleep(2)
        second = launch(*agent_args)
        wait(lambda: docker("exec", server, "cat", "/lab/count") == "104")
        stop_agent(second, "After restart")
        assert docker("exec", server, "cat", "/lab/count") == "104"
        assert docker("inspect", "-f", "{{.State.Running}}", server) == "true"
        print("104/104 events in order including repeated values, retry, quiet interval and restart")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions required")
    if sys.argv[1:] == ["serve"]:
        serve()
    else:
        trial()
