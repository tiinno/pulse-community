"""Validate synthetic Compose combinations without starting services or reading .env."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
ENV = {k: v for k, v in os.environ.items() if not k.startswith(("PULSE_", "COMPOSE_", "DOCKER_GID"))}
SETTINGS = {
    "PULSE_BACKUP_PATH": "/demo/markers",
    "PULSE_NETWORK": "demo",
    "PULSE_PROXY_SOCKET": "/demo/restricted.sock",
    "DOCKER_GID": "988",
    "PULSE_LOKI_URL": "http://127.0.0.1:3100/loki/api/v1/push",
    "PULSE_LOG_CONTAINERS": "demo",
    "PULSE_ALLOY_SOURCE": "/demo/frozen",
}


def render(empty, overlays, missing=None):
    command = ["docker", "compose", "--env-file", empty, "-f", "compose.yaml"]
    for name in overlays:
        command.extend(["-f", f"compose.{name}.yaml"])
    settings = {k: v for k, v in SETTINGS.items() if k != missing}
    result = subprocess.run([*command, "config", "--format", "json"], cwd=ROOT,
                            env={**ENV, **settings}, capture_output=True, timeout=30)
    if missing:
        if result.returncode == 0 or missing.encode() not in result.stderr:
            raise RuntimeError(f"Expected a configuration error for {missing}")
        return
    result.check_returncode()
    services = json.loads(result.stdout)["services"]
    assert list(services) == ["pulse"]
    pulse = services["pulse"]
    assert pulse["read_only"] and not pulse.get("ports") and not pulse.get("privileged")
    assert "ALL" in pulse["cap_drop"] and "no-new-privileges:true" in pulse["security_opt"]
    mounts = {v["target"]: v for v in pulse["volumes"]}
    assert all(v.get("read_only") for v in mounts.values() if v["type"] == "bind")
    assert ("/run/alloy-positions" in mounts) == ("alloy" in overlays)
    assert ("/var/lib/pulse/broker" in mounts) == ("loki" in overlays)
    assert ("/backup" in mounts) == ("backup" in overlays)
    assert (pulse.get("network_mode") == "host") == ("network" not in overlays)
    if "proxy" in overlays:
        assert pulse["command"] == ["--docker=proxy"] and not pulse.get("cap_add")
        assert mounts["/run/pulse-engine/docker.sock"]["source"].endswith("restricted.sock")
    else:
        assert pulse["command"] == ["--docker=internal"]


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions required")
    with tempfile.TemporaryDirectory() as folder:
        empty = Path(folder) / "empty.env"
        empty.touch()
        for overlays in [(), ("backup",), ("network",), ("proxy",), ("loki",),
                         ("loki", "alloy"), ("network", "backup", "loki", "alloy")]:
            render(empty, overlays)
        for name, variable in [("backup", "PULSE_BACKUP_PATH"), ("proxy", "PULSE_PROXY_SOCKET"),
                               ("network", "PULSE_NETWORK"), ("loki", "PULSE_LOKI_URL"),
                               ("alloy", "PULSE_ALLOY_SOURCE")]:
            render(empty, (name,), variable)
    print("Seven Compose combinations and five missing settings passed")
