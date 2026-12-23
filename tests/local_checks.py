"""Run with Python 3 and the path to the built agent. Uses only disposable local fixtures."""
import http.client
import http.server
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time


class Health(http.server.BaseHTTPRequestHandler):
    status = 503

    def do_GET(self):
        self.send_response(self.status if self.path == "/ready" else 404)
        self.end_headers()

    def log_message(self, *args):
        pass


def wait_for(**expected):
    deadline = time.monotonic() + 24
    values = {}
    while time.monotonic() < deadline:
        time.sleep(0.4)
        assert agent.poll() is None
        conn = http.client.HTTPConnection("127.0.0.1", 9817, timeout=3)
        try:
            conn.request("GET", "/metrics")
            response = conn.getresponse()
            body = response.read().decode()
        except ConnectionRefusedError:
            continue
        finally:
            conn.close()
        assert "private" not in body and str(folder) not in body
        values = {k.removeprefix("tiinno_pulse_"): float(v)
                  for k, v in (line.split() for line in body.splitlines() if not line.startswith("#"))}
        if all(values.get(key) == value for key, value in expected.items()):
            print("passed", expected, flush=True)
            return values
    raise AssertionError((expected, values))


with tempfile.TemporaryDirectory(dir="target") as tmp, http.server.HTTPServer(("127.0.0.1", 0), Health) as server:
    folder = Path(tmp)
    log = folder / "app.log"
    backup = folder / "backup.dat"
    log.write_bytes(b"INFO do not replay\n")
    backup.write_bytes(b"stale")
    os.utime(backup, (time.time() - 300,) * 2)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    env = {k: v for k, v in os.environ.items() if not k.startswith("PULSE_")}
    env.update(PULSE_HEALTH_PORT=str(server.server_port), PULSE_HEALTH_PATH="/ready",
               PULSE_BACKUP_FILE=str(backup), PULSE_BACKUP_MAX_AGE_SECONDS="120",
               PULSE_LOG_FILE=str(log))
    agent = subprocess.Popen([sys.argv[1]], env=env, stdout=subprocess.PIPE)
    try:
        wait_for(log_up=1, log_lines_total=0, health_status_code=503, health_success=0,
                 backup_up=1, backup_size_bytes=5, backup_fresh=0)
        Health.status = 200
        backup.write_bytes(b"completed")
        with log.open("ab") as stream:
            stream.write(b"ERROR private\n")
        wait_for(log_lines_total=1)
        log.rename(folder / "old.log")
        log.write_bytes(b"INFO rotated\n")
        wait_for(log_lines_total=2, health_success=1, health_status_code=200,
                 backup_fresh=1, backup_size_bytes=9)
        backup.unlink()
        log.unlink()
        result = wait_for(log_up=0, backup_up=0, health_success=1)
        assert "backup_fresh" not in result and "cpu_usage_ratio" in result
    finally:
        agent.terminate()
        data, _ = agent.communicate(timeout=5)
        server.shutdown()
    events = [json.loads(line) for line in data.splitlines()]
    assert [event["level"] for event in events] == ["error", "info"]
    assert b"private" not in data and b"message" not in data
    print("passed log rotation, privacy and cleanup")
