# Tiinno Pulse Community

[![Security CI](https://github.com/tiinno/pulse-community/actions/workflows/security.yml/badge.svg?branch=main)](https://github.com/tiinno/pulse-community/actions/workflows/security.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

Monitor a Linux host and its Docker containers with one Rust agent. Pulse exposes
Prometheus metrics on `127.0.0.1:9817` and can forward selected Docker logs to Loki.
Keep using your existing Prometheus, Loki and Grafana for storage and dashboards.

[Quick start](#quick-start) · [Configuration](docs/configuration.md) · [Grafana dashboard](dashboards/host.json) · [Releases](https://github.com/tiinno/pulse-community/releases) · [Security](SECURITY.md)

| Source | What Pulse reports | Enabled by default in Compose |
| --- | --- | --- |
| Linux | CPU usage, available and total memory, filesystem capacity, network byte counters | Yes |
| Docker | Container state, CPU cores and memory by name and ID | Yes |
| PostgreSQL and Redis | Database size, connections and activity, Redis memory and key counts | No |
| HTTP and backups | Local HTTP response and latency, backup marker age and size | No |
| Docker logs | Selected log streams sent to Loki with persistent read offsets | No |

## Quick start

Use Linux x86-64 with Docker Engine, BuildKit, Docker Compose v2 and curl.
The standalone file builds from the public source pinned to v0.1.0. Allow
several minutes for the first build. No registry login or local Rust install is needed.

> [!WARNING]
> The default setup mounts the Docker socket. Pulse requests reads only, but
> the mount itself cannot enforce Docker API permissions. Use a trusted host.
> For host metrics without socket access, use the [native setup](#native-setup).

In an empty directory, download and review the [Compose file](https://github.com/tiinno/pulse-community/releases/download/v0.1.0/compose.yaml).

```sh
curl -fLO https://github.com/tiinno/pulse-community/releases/download/v0.1.0/compose.yaml
docker compose config --quiet
docker compose up -d --wait
curl -fsS http://127.0.0.1:9817/health
curl -fsS http://127.0.0.1:9817/metrics
```

Expect `ok` from the health endpoint. Check `tiinno_pulse_docker_up 1` in
the metrics response to confirm Docker access. Run `docker compose down`
in the same directory to stop Pulse. On Docker Desktop, host metrics describe the Linux VM.

## Connect Prometheus and Grafana

Add this job under `scrape_configs` when Prometheus shares the host network namespace.
For a separate container, see [private networking](docs/configuration.md#private-network).

```yaml
- job_name: pulse
  scrape_interval: 15s
  static_configs:
    - targets: ["127.0.0.1:9817"]
```

Check `up{job="pulse"}` in Prometheus. Import [host.json](dashboards/host.json)
in Grafana and select your Prometheus datasource. The six panels cover CPU,
memory, disk, container memory, network receive and network transmit.
Network rates require at least two samples.

| Question | PromQL |
| --- | --- |
| What percentage of CPU is busy? | `100 * tiinno_pulse_cpu_usage_ratio` |
| How many GiB are available on disk? | `tiinno_pulse_disk_available_bytes / 1024^3` |
| Which containers are running? | `tiinno_pulse_container_state{state="running"} == 1` |

## Native setup

With Git and a current stable Rust toolchain, run the agent directly as a
regular user. This starts host monitoring without mounting a Docker socket.

```sh
git clone --branch v0.1.0 --depth 1 https://github.com/tiinno/pulse-community.git
cd pulse-community
cargo run --locked --release
```

## Troubleshooting

- **Health is OK but a collector is down.** Check the corresponding `_up` metric and [configuration](docs/configuration.md). Health checks only the process.
- **Metrics return HTTP 503.** Wait for the first CPU sample. If it persists, check host mounts and `docker compose logs pulse`.
- **Docker socket rejected.** Check its ownership, permissions and read-only mount. Never make it world-writable.
- **Registry asks for a login.** Use the source-build instructions above. Anonymous GHCR pulls are currently unavailable.

Read [CONTRIBUTING.md](CONTRIBUTING.md) to run tests or submit changes.
Report vulnerabilities [privately](SECURITY.md). Licensed under [Apache-2.0](LICENSE).
