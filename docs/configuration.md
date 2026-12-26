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

## Choose an installation

| Need | Start with | Verify |
| --- | --- | --- |
| Try dashboards with no host access | [Compose lab](../examples/monitoring/README.md) | Run the included verifier |
| Monitor Linux and containers | Base Compose file on a trusted host | Check the Docker collector and compare host counters |
| Monitor databases on a private bridge | Add the network overlay | Scrape from the same private network |
| Check the age of a marker file | Add the backup overlay | Compare with the file timestamp |
| Migrate an existing Docker log stream | Use the Loki and Alloy overlays once | Compare markers before dropping the import mount |

The lab uses its own Compose file. Never combine it with the host overlays.
The base file grants Docker daemon access to the broker. A read-only socket
mount alone cannot restrict Docker API methods. Use the external proxy
overlay with a restricted socket when daemon isolation is required.

Use a Compose implementation supporting `!reset` for the proxy and network
overlays. From a checkout, run `python3 tests/compose_checks.py` to validate
the example combinations with synthetic settings. This checks configuration
only. Verify the real settings with `docker compose config --quiet` using the
same file list as the install. Avoid sharing rendered configuration.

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

## Move a Docker source from Alloy

Use this optional one-time procedure with a local build from this checkout.
It requires the internal broker. Review the [Docker socket warning](../README.md#quick-start).
With no import mount Pulse keeps its normal discovery behavior.

### Before switching

- Use a single Alloy Docker source. Its frozen directory must contain a regular
  `positions.yml` file of at most 1 MiB. Only the following layout is supported.
  The example uses a fictional full Docker ID and a Unix time in seconds.

```yaml
positions:
  ? path: cursor-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
    labels: '{__meta_docker_container_id="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", __meta_docker_container_name="/demo"}'
  : "1767225600"
```

- Match the exact container names, full IDs and creation times. Do not recreate
  or rename containers during import. Docker must still retain the log range.
  For this procedure choose a fresh offsets volume. Never delete existing offsets.
- Check that the same trusted Loki endpoint allows both push and range queries.
  The old stream must match Pulse's labels, line text and nanosecond timestamps.
  Pulse compares occurrences of each tuple, ignoring Loki's automatic
  `detected_level`, `service_name` and `__stream_shard__` labels. Test with a
  disposable stream first. Rewritten lines, different labels or delayed query
  visibility can lead to replay.
- Stop the previous writer, wait for its last batch to be visible, then copy
  only that source's positions file into a dedicated frozen directory readable
  by the broker worker (UID 65532). Keep the original state for rollback.
  Never run both writers for the same stream.

### Import and resume

From the checkout, use the same isolated Compose project for both commands.
Set the Loki address and source names for your environment.

```sh
export PULSE_LOG_CONTAINERS=demo
export PULSE_LOKI_URL=http://127.0.0.1:3100/loki/api/v1/push
export PULSE_ALLOY_SOURCE=/absolute/path/to/frozen-source
docker compose -f compose.yaml -f compose.loki.yaml -f compose.alloy.yaml up -d --build
```

A missing file, unsafe mount or invalid checkpoint fails startup. Unmatched
IDs, missing selected containers or a stale local offset prevent healthy log
collection. Check `tiinno_pulse_loki_up` and `tiinno_pulse_loki_sources` in
`/metrics`. Confirm that a new synthetic marker from each source appears once
in Loki and that the boundary matches your retained sample before proceeding.
Keep the snapshot mounted until catch-up is verified. Then recreate Pulse
without the import overlay, keeping the same project and offsets volume.

```sh
docker compose -f compose.yaml -f compose.loki.yaml up -d --no-build --force-recreate
```

Verify a second marker after restart. Never use `down -v` for this procedure.
If verification fails, stop Pulse first, preserve both sets of offsets and
compare Loki with the source before resuming one writer. Resuming Alloy with
an old cursor can replay events. This handoff cannot guarantee exactly-once
delivery after a lost acknowledgement, crash, log rotation or partial ingestion.
