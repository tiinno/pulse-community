"""Disposable integration lab. The optional Compose regression uses a local Docker host."""
import argparse
import concurrent.futures
import json
import os
import re
import secrets
import statistics
import subprocess
import time
from contextlib import ExitStack
from urllib.parse import quote

parser = argparse.ArgumentParser(description=__doc__)
mode = parser.add_mutually_exclusive_group()
mode.add_argument("--benchmark", action="store_true", help="measure synthetic HTTP scrapes")
mode.add_argument("--host-compose", action="store_true", help="legacy test with actual host mounts")
parser.add_argument("--seconds", type=int, default=30)
parser.add_argument("--rate", type=int, default=10, help="target requests per second")
args = parser.parse_args()
if not __debug__ or not 5 <= args.seconds <= 300 or not 1 <= args.rate <= 100:
    parser.error("enable assertions and use 5..300 seconds and 1..100 requests/s")

project = "agentcheck" + secrets.token_hex(6)
key = secrets.token_hex(24) + "@:/%+#"
encoded = quote(key, safe="")
env = {k: v for k, v in os.environ.items() if not k.startswith(("PULSE_", "COMPOSE_"))}
env.update(POSTGRES_PASSWORD=key, PULSE_PG_PASSWORD=key, PULSE_REDIS_PASSWORD=key)
compose = ["compose", "--env-file", os.devnull, "-p", project, "-f", "compose.yaml",
           "-f", "compose.network.yaml"]


def docker(*args, stdin=None, timeout=60):
    try:
        result = subprocess.run(["docker", *args], input=stdin, capture_output=True, text=True,
                                env=env, timeout=timeout)
    except subprocess.TimeoutExpired:
        raise RuntimeError(f"Docker {args[0]} timed out") from None
    if result.returncode:
        raise RuntimeError(result.stderr.replace(key, "***").replace(encoded, "***")[:500])
    return result.stdout.strip()


def start(alias, *args):
    cid = docker("run", "-d", "--pull=never", "--network", project, "--network-alias", alias, *args)
    assert re.fullmatch("[a-f0-9]{64}", cid)
    cleanup.callback(docker, "rm", "-fv", cid)
    return cid


def sql(statement):
    return docker("exec", "-i", pg, "psql", "-At", "-U", "postgres", "-v", "ON_ERROR_STOP=1",
                  stdin=statement)


def scrape(*expected):
    for _ in range(28):
        time.sleep(1)
        data = docker("exec", pg, "sh", "-c", "wget -qO- http://pulse:9817/metrics || true")
        assert key not in data and encoded not in data
        lines = data.splitlines()
        missing = []
        for part in expected:
            token = "tiinno_pulse_" + part
            if part.endswith((" ", "{")):
                found = any(line.startswith(token) for line in lines)
            else:
                found = token in lines
            if not found:
                missing.append(part)
        if not missing:
            return data
    raise AssertionError(missing)


def redis_commands(commands):
    for _ in range(20):
        if docker("exec", rd, "sh", "-c", "redis-cli PING 2>/dev/null || true").startswith("NOAUTH"):
            break
        time.sleep(0.5)
    else:
        raise RuntimeError("Redis did not become ready")
    result = docker("exec", "-i", rd, "redis-cli", stdin=f"AUTH {key}\n{commands}\n")
    if result.splitlines() != ["OK"] * (1 + len(commands.splitlines())):
        raise RuntimeError("Redis fixture setup failed")


# The fixture owns the only writable mount. Atomic replacement keeps reads consistent.
host_fixture = """
from pathlib import Path
import time

root = Path('/fixture')
(root / 'disk').touch()
(root / 'meminfo').write_text('MemTotal: 1048576 kB\\nMemAvailable: 524288 kB\\n')
tick = 1
while True:
    (root / 'next').write_text(f'cpu {tick} 0 0 {3*tick} 0 0 0 0\\n')
    (root / 'next').replace(root / 'stat')
    tick += 1
    time.sleep(0.1)
"""

# Run in the fixture, never in the measured container.
load_client = """
import http.client, json, math, statistics, sys, time

seconds, rate = map(int, sys.argv[1:])
latency = []
start = time.monotonic()
for i in range(seconds * rate):
    due = start + i / rate
    time.sleep(max(0, due - time.monotonic()))
    before = time.monotonic()
    conn = http.client.HTTPConnection('pulse', 9817, timeout=3)
    try:
        conn.request('GET', '/metrics')
        response = conn.getresponse()
        body = response.read().decode()
        assert response.status == 200 and response.getheader('Content-Type').startswith('text/plain')
    finally:
        conn.close()
    latency.append((time.monotonic() - before) * 1000)
    lines = set(body.splitlines())
    for field in ('postgres_up 1', 'redis_up 1', 'cpu_usage_ratio 0.25',
                  'memory_total_bytes 1073741824', 'redis_db_keys{db="db3"} 2'):
        assert 'tiinno_pulse_' + field in lines, field
time.sleep(max(0, start + seconds - time.monotonic()))
elapsed = time.monotonic() - start
print(json.dumps(dict(scrapes=len(latency), elapsed_s=elapsed, achieved_rps=len(latency)/elapsed,
                      p50_ms=statistics.median(latency),
                      p95_ms=sorted(latency)[math.ceil(len(latency)*0.95)-1])))
"""


def benchmark(client, agent):
    cpu, memory = [], []
    with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
        load = pool.submit(docker, "exec", "-i", client, "python", "-", str(args.seconds),
                           str(args.rate), stdin=load_client, timeout=args.seconds + 20)
        while not load.done():
            stats = json.loads(docker("stats", "--no-stream", "--format", "{{json .}}", agent))
            if load.done():
                break
            cpu.append(float(stats["CPUPerc"].removesuffix("%")))
            value, unit = re.fullmatch(r"([\d.]+)([KMGT]?i?B)", stats["MemUsage"].split()[0]).groups()
            memory.append(float(value) * 1024 ** (["B", "KiB", "MiB", "GiB", "TiB"].index(unit) - 2))
        report = json.loads(load.result())
    if not cpu:
        raise RuntimeError("No complete Docker samples; increase --seconds")
    report.update(target_rps=args.rate, samples=len(cpu), mean_cpu_percent=statistics.mean(cpu),
                  median_mib=statistics.median(memory), max_sampled_mib=max(memory))
    print(json.dumps(report, sort_keys=True))


def synthetic():
    docker("volume", "create", "--driver", "local", "--opt", "type=tmpfs",
           "--opt", "device=tmpfs", "--opt", "o=size=16m", project)
    cleanup.callback(docker, "volume", "rm", project)
    client = start("fixture", "-v", project + ":/fixture",
                   os.getenv("PULSE_FIXTURE_IMAGE", "python:3.12-slim"), "python", "-c", host_fixture)
    for _ in range(30):
        if docker("exec", client, "sh", "-c", "test -s /fixture/stat && echo ready || true") == "ready":
            break
        time.sleep(1)
    else:
        raise RuntimeError("Synthetic CPU counters did not start")
    env.update(PULSE_POSTGRES_URL=f"postgresql://pulse_monitor:{encoded}@pg-test/postgres?sslmode=disable",
               PULSE_REDIS_URL=f"redis://pulse_monitor:{encoded}@redis-test")
    agent = start("pulse", "--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
                  "-v", project + ":/host:ro", "-e", "PULSE_HOST_MOUNTS=1",
                  "-e", "PULSE_SERVICE_NETWORK=1", "-e", "PULSE_POSTGRES_URL",
                  "-e", "PULSE_REDIS_URL", os.getenv("PULSE_TEST_IMAGE", "pulse-community:local"))
    assert not docker("port", agent)
    mounts = json.loads(docker("inspect", "-f", "{{json .Mounts}}", agent))
    assert len(mounts) == 1 and mounts[0]["Name"] == project and not mounts[0]["RW"]
    healthy = ("postgres_up 1", "redis_up 1", 'redis_db_keys{db="db3"} 2',
               'postgres_database_size_bytes{datname="postgres"} ', "cpu_usage_ratio 0.25",
               "memory_total_bytes 1073741824")
    scrape(*healthy)
    assert docker("exec", pg, "wget", "-qO-", "http://pulse:9817/health") == "ok"
    if args.benchmark:
        benchmark(client, agent)
        return
    sql("ALTER ROLE pulse_monitor NOLOGIN;")
    data = scrape("postgres_up 0", "redis_up 1")
    assert "postgres_connections{" not in data
    sql("ALTER ROLE pulse_monitor LOGIN;")
    scrape(*healthy)
    docker("stop", "-t", "3", rd)
    data = scrape("postgres_up 1", "redis_up 0")
    assert "redis_db_keys{" not in data
    docker("start", rd)
    redis_commands(f"ACL SETUSER pulse_monitor reset on >{key} +info\nSELECT 3\nSET fresh 1")
    scrape("postgres_up 1", "redis_up 1", 'redis_db_keys{db="db3"} 1')
    logs = docker("logs", agent)
    assert key not in logs and encoded not in logs
    print("Synthetic host, PostgreSQL login failure, Redis restart and recovery passed")

with ExitStack() as cleanup:
    docker("network", "create", "--internal", project)
    cleanup.callback(docker, "network", "rm", project)
    env.update(PULSE_NETWORK=project, PULSE_PG_HOST="pg-test", PULSE_PG_PORT="5432",
               PULSE_REDIS_HOST="redis-test", PULSE_REDIS_PORT="6379",
               PULSE_REDIS_USER="pulse_monitor")
    pg = start("pg-test", "-e", "POSTGRES_PASSWORD", "--tmpfs", "/var/lib/postgresql/data",
               os.getenv("PULSE_TEST_POSTGRES", "postgres:17-alpine"))
    rd = start("redis-test", "--tmpfs", "/data", os.getenv("PULSE_TEST_REDIS", "redis:7.2"), "redis-server", "--save", "",
               "--appendonly", "no", "--requirepass", key, "--maxmemory", "64mb")
    for _ in range(30):
        if "accepting connections" in docker("exec", pg, "sh", "-c", "pg_isready -h 127.0.0.1 -U postgres || true"):
            break
        time.sleep(1)
    else:
        raise RuntimeError("PostgreSQL did not become ready")
    sql(f"CREATE ROLE pulse_monitor LOGIN PASSWORD '{key}';")
    redis_commands(f"ACL SETUSER pulse_monitor reset on >{key} +info\nSET a b\nSELECT 3\nSET b c\nSET c d")
    if not args.host_compose:
        synthetic()
        raise SystemExit(0)

    docker(*compose, "config", "--quiet")
    cleanup.callback(docker, *compose, "down", "-t", "3")
    docker(*compose, "up", "-d", "--no-build", "--pull", "never")
    cid = docker(*compose, "ps", "-q", "pulse")
    assert len(cid) == 64 and not docker("port", cid)
    mounts = json.loads(docker("inspect", "-f", "{{json .Mounts}}", cid))
    assert all(not m["RW"] for m in mounts)
    labels = '{datname="postgres"} '
    data = scrape("docker_up 1", "postgres_up 1", "redis_up 1",
                  "postgres_activity_up" + labels + "0",
                  'redis_db_keys{db="db0"} 1', 'redis_db_keys{db="db3"} 2',
                  "redis_memory_max_bytes 67108864", "container_memory_usage_bytes{",
                  "postgres_database_size_bytes" + labels, "cpu_usage_ratio ")
    assert "max_tx_duration_seconds" not in data
    assert docker("exec", pg, "wget", "-qO-", "http://pulse:9817/health") == "ok"
    print("Restricted role, Redis ACL, read-only mounts, internal DNS passed")
    print("Separate variables passed")
    env.update(PULSE_POSTGRES_URL=f"postgresql://pulse_monitor:{encoded}@pg-test:5432/postgres?sslmode=disable",
               PULSE_PG_PORT="invalid", PULSE_PG_USER="wrong", PULSE_PG_DATABASE="wrong",
               PULSE_PG_HOST="wrong", PULSE_PG_PASSWORD="wrong")
    docker(*compose, "up", "-d", "--no-build", "--pull", "never")
    scrape("postgres_up 1", "redis_up 1", "postgres_database_size_bytes" + labels)
    print("Mixed PostgreSQL URL and Redis legacy passed")
    env.update(PULSE_REDIS_URL=f"redis://pulse_monitor:{encoded}@redis-test/0",
               PULSE_REDIS_USER="wrong", PULSE_REDIS_PASSWORD="wrong",
               PULSE_REDIS_HOST="wrong", PULSE_REDIS_PORT="invalid")
    docker(*compose, "up", "-d", "--no-build", "--pull", "never")
    cid = docker(*compose, "ps", "-q", "pulse")
    scrape("postgres_up 1", "redis_up 1", "postgres_database_size_bytes" + labels,
           'redis_db_keys{db="db3"} 2')
    logs = docker(*compose, "logs", "pulse")
    assert key not in logs and encoded not in logs
    print("Both URLs override all conflicting fields, encoded credentials passed")
    sql("GRANT pg_read_all_stats TO pulse_monitor;")
    docker("exec", "-d", pg, "psql", "-U", "postgres", "-c", "BEGIN; SELECT pg_sleep(45);")
    data = scrape("postgres_activity_up" + labels + "1")
    assert float(data.split("postgres_max_tx_duration_seconds" + labels)[1].split()[0]) > 0
    env.update(PULSE_POSTGRES_URL=f"postgres://pulse_monitor:wrong{encoded}@pg-test/postgres",
               PULSE_REDIS_URL=f"redis://pulse_monitor:wrong{encoded}@redis-test",
               PULSE_PG_PORT="5432", PULSE_PG_HOST="pg-test", PULSE_PG_DATABASE="postgres",
               PULSE_PG_USER="pulse_monitor", PULSE_PG_PASSWORD=key,
               PULSE_REDIS_PORT="6379", PULSE_REDIS_HOST="redis-test",
               PULSE_REDIS_USER="pulse_monitor", PULSE_REDIS_PASSWORD=key)
    docker(*compose, "up", "-d", "--no-build", "--pull", "never")
    scrape("docker_up 1", "postgres_up 0", "redis_up 0")
    time.sleep(11)
    data = scrape("postgres_up 0", "redis_up 0")
    assert "postgres_connections{" not in data and "redis_memory_used_bytes " not in data
    logs = docker(*compose, "logs", "pulse")
    assert key not in logs and encoded not in logs
    print("Authentication failures stay down without legacy fallback")
