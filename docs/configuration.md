# Configuration

For the optional Compose overlays, start from the repository root. The standalone
release download includes only the base service.

```sh
git clone https://github.com/tiinno/pulse-community.git
cd pulse-community
cp .env.example .env
chmod 600 .env
```

Edit the local file, then run `docker compose up -d --build --wait`.
Leave unused variables commented out. Empty values can be invalid. Docker
operators can inspect container environments. Keep credentials out of issues,
screenshots and command history.

## Host and probes

The base file uses host networking and reads Linux counters from the host.
`PULSE_DISK_ANCHOR` selects an existing file on the filesystem to measure.
The default is `/etc/issue`. Set `PULSE_DOCKER_SOCKET` for a different socket.

Set `PULSE_HEALTH_PORT` and optionally `PULSE_HEALTH_PATH` (default `/health`)
to probe an HTTP service on loopback. Check `tiinno_pulse_health_success`.
The agent's own `/health` endpoint is independent of this probe.

## PostgreSQL and Redis

A URL replaces the entire connection configuration. An invalid URL stops
startup. Percent-encode user info and database names. Example shapes only

```text
PULSE_POSTGRES_URL=postgresql://monitor:example@127.0.0.1:5432/postgres?sslmode=disable
PULSE_REDIS_URL=redis://monitor:example@127.0.0.1:6379/0
```

Use loopback or a trusted isolated Docker network. TLS is unsupported.
PostgreSQL activity needs pg_read_all_stats. Redis uses INFO and database 0.

| Service | Separate variables when no URL is set |
| --- | --- |
| PostgreSQL | `PULSE_PG_PORT`, `PULSE_PG_DATABASE`, `PULSE_PG_USER`, `PULSE_PG_PASSWORD` |
| Redis | `PULSE_REDIS_PORT`, `PULSE_REDIS_USER`, `PULSE_REDIS_PASSWORD` |

The port enables each separate-variable configuration. Use dedicated monitoring
accounts. Check `tiinno_pulse_postgres_up` and `tiinno_pulse_redis_up`.
A restricted PostgreSQL role may connect while activity metrics remain unavailable.

## Private network

Set `PULSE_NETWORK` to an existing trusted Docker network. Use service names
in URLs, or set `PULSE_PG_HOST` and `PULSE_REDIS_HOST` alongside separate variables.

```sh
docker compose -f compose.yaml -f compose.network.yaml up -d --build --wait
```

On that network, scrape `pulse:9817`. The service listens on all container
interfaces without authentication. Do not publish the port. Host network byte
counters are omitted in this mode. Loopback probes now refer to the container.

## Backup marker

Mount a dedicated directory using `PULSE_BACKUP_PATH`. After a successful backup,
write a nonempty regular file named `latest` there. Pulse checks its size and
modification time. Set `PULSE_BACKUP_MAX_AGE_SECONDS` to override 86400 seconds.
Check `tiinno_pulse_backup_fresh`. Restore testing remains a separate task.

```sh
docker compose -f compose.yaml -f compose.backup.yaml up -d --build --wait
```

## Docker logs

Select up to 64 exact comma-separated container names without spaces.
Keep the offsets volume across restarts. The destination must be a trusted
HTTP endpoint with an explicit port.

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

To combine options, pass all required `-f` arguments in one command.
Use the same file list for `logs` and `down`. Avoid `down -v` if you need offsets.
