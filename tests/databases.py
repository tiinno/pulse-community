"""Run from the repo root after building pulse-community:local on a disposable local Docker engine."""
import json
import os
import re
import secrets
import subprocess
import time
from contextlib import ExitStack
from urllib.parse import quote

project = "agentcheck" + secrets.token_hex(6)
key = secrets.token_hex(24) + "@:/%+#"
encoded = quote(key, safe="")
env = {k: v for k, v in os.environ.items() if not k.startswith(("PULSE_", "COMPOSE_"))}
env.update(POSTGRES_PASSWORD=key, PULSE_PG_PASSWORD=key, PULSE_REDIS_PASSWORD=key)
compose = ["compose", "--env-file", os.devnull, "-p", project, "-f", "compose.yaml",
           "-f", "compose.network.yaml"]


def docker(*args, stdin=None):
    result = subprocess.run(["docker", *args], input=stdin, capture_output=True, text=True,
                            env=env, timeout=60)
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
        if all("tiinno_pulse_" + part in data for part in expected):
            return data
    raise AssertionError([part for part in expected if "tiinno_pulse_" + part not in data])


with ExitStack() as cleanup:
    docker("network", "create", "--internal", project)
    cleanup.callback(docker, "network", "rm", project)
    env.update(PULSE_NETWORK=project, PULSE_PG_HOST="pg-test", PULSE_PG_PORT="5432",
               PULSE_REDIS_HOST="redis-test", PULSE_REDIS_PORT="6379",
               PULSE_REDIS_USER="pulse_monitor")
    pg = start("pg-test", "-e", "POSTGRES_PASSWORD", "--tmpfs", "/var/lib/postgresql/data",
               "postgres:17-alpine")
    rd = start("redis-test", "--tmpfs", "/data", "redis:7.2", "redis-server", "--save", "",
               "--appendonly", "no", "--requirepass", key, "--maxmemory", "64mb")
    for _ in range(30):
        if "accepting connections" in docker("exec", pg, "sh", "-c", "pg_isready -h 127.0.0.1 -U postgres || true"):
            break
        time.sleep(1)
    sql(f"CREATE ROLE pulse_monitor LOGIN PASSWORD '{key}';")
    result = docker("exec", "-i", rd, "redis-cli", stdin=f"AUTH {key}\nACL SETUSER pulse_monitor reset on >{key} +info\nSET a b\nSELECT 3\nSET b c\nSET c d\n")
    assert result.splitlines() == ["OK"] * 6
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
