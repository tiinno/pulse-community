# Tiinno Pulse Community

A small Rust agent for Linux hosts. One container exposes Prometheus metrics
for the host, Docker, PostgreSQL and Redis. Send selected Docker logs to a
separate Loki instance. Collectors are optional. No account is required.

## Quick start

On a trusted Linux x86-64 host with Docker Compose v2, review the socket
warning below. Run these commands in a new directory. The release file
selects the tested GHCR image by digest. No source checkout is needed.

```sh
curl -fLO https://github.com/tiinno/pulse-community/releases/download/v0.1.0/compose.yaml
docker compose up -d
curl -fsS http://127.0.0.1:9817/health
curl -fsS http://127.0.0.1:9817/metrics
```

For the versioned image alone, run `docker pull ghcr.io/tiinno/pulse-community:v0.1.0`.
To build locally or use the optional overlays below, clone this repository,
check out `v0.1.0` and use `docker compose up -d --build` with the source Compose file.

Allow a few seconds for the first CPU sample. The default Compose file uses
host networking, mounts host counters read-only and measures the filesystem
containing /etc/issue. Set PULSE_DISK_ANCHOR to an existing file on a different
filesystem to change it. Network byte counters describe the Linux host network
namespace and are omitted with the private bridge overlay. Docker Desktop
reports its Linux VM. Use `docker compose down` to stop without deleting offsets.

For a native process without Docker access run `cargo run --locked`.
Scrape 127.0.0.1:9817 every 15 seconds from the same host or namespace.
Import [the sample dashboard](dashboards/host.json) in Grafana and choose
your Prometheus datasource. Network rate panels need two or more samples.
Check individual collector metrics ending in _up. The health endpoint reports
process availability only.

## Optional integrations

Pass variables through the shell or an untracked local .env file.
Use dedicated read-only accounts. Do not put credentials in source control.
Operators with Docker access can see container environment variables.

| Purpose | Configuration |
| --- | --- |
| PostgreSQL | PULSE_POSTGRES_URL or PULSE_PG_PORT, PULSE_PG_DATABASE, PULSE_PG_USER, PULSE_PG_PASSWORD |
| Redis | PULSE_REDIS_URL or PULSE_REDIS_PORT, PULSE_REDIS_USER, PULSE_REDIS_PASSWORD |
| Local HTTP probe | PULSE_HEALTH_PORT and optional PULSE_HEALTH_PATH (default /health) |
| Backup freshness | Add compose.backup.yaml and set PULSE_BACKUP_PATH to a dedicated directory with a nonempty file named latest. Only size and modification time are checked. Default age limit is 86400 seconds. |
| Docker logs | Add compose.loki.yaml, set PULSE_LOG_CONTAINERS to exact comma-separated names (up to 64) and PULSE_LOKI_URL to an HTTP endpoint ending in /loki/api/v1/push. Keep the offsets volume across restarts. |

A URL replaces the entire connection configuration. An invalid URL stops
startup. Percent-encode user info and database names. Example shapes only

```text
PULSE_POSTGRES_URL=postgresql://monitor:example@127.0.0.1:5432/postgres?sslmode=disable
PULSE_REDIS_URL=redis://monitor:example@127.0.0.1:6379/0
```

Use loopback or a trusted isolated Docker network. TLS is unsupported.
PostgreSQL activity needs pg_read_all_stats. Redis uses INFO and database 0.
For a bridge, set PULSE_NETWORK to an existing private network and layer
compose.network.yaml. Use service names in URLs or PULSE_PG_HOST and
PULSE_REDIS_HOST. Metrics listen on all container interfaces in this mode.
Do not publish the port or join an untrusted network.

To ship logs to a local Loki on the host

```sh
export PULSE_LOG_CONTAINERS=web,api
export PULSE_LOKI_URL=http://127.0.0.1:3100/loki/api/v1/push
docker compose -f compose.yaml -f compose.loki.yaml up -d --build
```

Log shipping starts at discovery, uses full container IDs and adapts its
polling window for quiet containers. Use non-TTY containers and a readable
Docker logging driver. A keyword filter drops some sensitive lines. It cannot
guarantee redaction. Only opt in sources safe for your Loki destination.
Rotation, crashes and ambiguous delivery acknowledgements can cause loss or replay.

## Security and development

The internal broker requests only inventory, stats and selected log reads.
The launcher drops privileges and separates the worker from the HTTP process.
A read-only socket mount **does not restrict daemon API permissions**.
A compromised worker could still control Docker. For stronger isolation,
use a daemon authorization policy or compose.proxy.yaml with a restricted
metrics socket (PULSE_PROXY_SOCKET and DOCKER_GID) and omit the log overlay.
There is no built-in HTTP authentication.

```sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
docker build --target checks .
docker build -t pulse-community:local .
python3 tests/local_checks.py target/debug/tiinno-pulse
python3 tests/broker_isolation.py
python3 tests/databases.py
```

Use a disposable Docker host for integration tests. Pre-pull python:3.12-slim,
postgres:17-alpine and redis:7.2. The database test reads the local Engine
through the broker and runs isolated database fixtures.

Licensed under [Apache-2.0](LICENSE).
