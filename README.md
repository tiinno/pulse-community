<h1 align="center">Tiinno Pulse Community</h1>

<p align="center">
  <strong>Linux and Docker metrics from one Rust agent.</strong><br>
  Scrape one endpoint with Prometheus. Forward selected container logs to Loki.
</p>

<p align="center">
  <a href="https://github.com/tiinno/pulse-community/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/tiinno/pulse-community?color=087f8c"></a>
  <a href="https://github.com/tiinno/pulse-community/actions/workflows/security.yml"><img alt="Security CI" src="https://github.com/tiinno/pulse-community/actions/workflows/security.yml/badge.svg?branch=main"></a>
  <a href="LICENSE"><img alt="Apache 2.0 license" src="https://img.shields.io/badge/license-Apache--2.0-4064ac"></a>
</p>

<p align="center">
  <a href="#install-with-ai">Install with AI</a> ·
  <a href="#quick-start"><strong>Quick start</strong></a> ·
  <a href="#connect-prometheus-and-grafana">Grafana setup</a> ·
  <a href="docs/configuration.md">Configuration</a> ·
  <a href="https://github.com/tiinno/pulse-community/releases">Releases</a>
</p>

[![Grafana dashboard showing host CPU, memory, free disk space, memory by container and incoming and outgoing traffic](docs/host.png)](dashboards/host.json)

*The included [Grafana dashboard](dashboards/host.json) with one hour of synthetic data.*

## Quick start

**Linux x86-64 · [v0.3.0](https://github.com/tiinno/pulse-community/releases/tag/v0.3.0) · [Public Docker image](https://github.com/tiinno/pulse-community/pkgs/container/pulse-community)**

No GitHub login, Rust toolchain or source build required. Choose one setup.

| Goal | Setup |
| --- | --- |
| Try Pulse without host access | [Run a disposable container](#try-pulse) |
| Monitor a Linux host and its containers | [Install with Docker Compose](#install-with-docker-compose) |
| Explore the dashboards | [Run the Grafana and Prometheus lab](examples/monitoring/README.md) |
| Collect host metrics without a Docker socket | [Run the native agent](#native-setup) |

### Try Pulse

This trial has no host mounts, Docker socket or published ports. The metrics
describe the container environment. Run these commands in one shell.

```sh
docker pull ghcr.io/tiinno/pulse-community:v0.3.0
cid=$(docker run -d --rm --network none --read-only --cap-drop ALL \
  --security-opt no-new-privileges ghcr.io/tiinno/pulse-community:v0.3.0)
sleep 5
docker exec "$cid" wget -qO- http://127.0.0.1:9817/health
docker exec "$cid" wget -qO- http://127.0.0.1:9817/metrics |
  grep -E '^tiinno_pulse_(cpu_usage_ratio|memory_available_bytes) '
docker stop "$cid"
```

Expect `ok` and two numeric measurements. Stopping removes the trial container.

### Install with Docker Compose

Use Docker Engine, Compose v2 with `--wait`, and curl on a trusted Linux host.
Start in a clean shell with port 9817 free. This runs one agent alongside
your existing monitoring services.

> [!WARNING]
> The [release Compose file](https://github.com/tiinno/pulse-community/releases/download/v0.3.0/compose.ghcr.yaml)
> uses host networking and mounts the Docker socket. Even a read-only socket
> mount permits privileged Docker API calls. Review the file before starting.

```sh
mkdir pulse-community && cd pulse-community &&
  curl -fsSL https://github.com/tiinno/pulse-community/releases/download/v0.3.0/compose.ghcr.yaml -o compose.yaml &&
  docker compose config --quiet
```

In that new directory, review `compose.yaml`, then start and verify Pulse.

```sh
docker compose up -d --wait
curl -fsS http://127.0.0.1:9817/health
curl -fsS http://127.0.0.1:9817/metrics | grep '^tiinno_pulse_docker_up '
```

Expect `ok` and `tiinno_pulse_docker_up 1`. Keep the unauthenticated endpoints
on loopback. [Connect Prometheus and Grafana](#connect-prometheus-and-grafana)
or run `docker compose down` from this directory to remove the agent.

## Install with AI

Give this prompt to an assistant with terminal access on the target machine.
For a test run, add “Use the isolated trial and remove it after verification.”

```text
Help me install Tiinno Pulse Community from https://github.com/tiinno/pulse-community.
Read AGENTS.md and docs/ai-setup.md on the default branch first.
Check the host, Docker context, port 9817 and existing monitoring services.
Recommend the least access needed. Ask before granting Docker socket access,
changing existing services or exposing a port. Keep secrets out of chat.
Verify health and real metrics. Show what changed, what you could not test
and how to undo only your changes.
```

See the [AI setup guide](docs/ai-setup.md) and [agent instructions](AGENTS.md).

## What you can monitor

| Source | Measurements | Compose default |
| --- | --- | --- |
| Linux host | CPU usage, memory, filesystem capacity and network traffic | On |
| Docker containers | State, CPU cores and memory by container name and ID | On |
| [PostgreSQL and Redis](docs/configuration.md#postgresql-and-redis) | Database size, connections and activity, Redis memory and key counts | Off |
| [HTTP probes](docs/configuration.md#host-and-probes) | Local service response and latency | Off |
| [Backups](docs/configuration.md#backup-marker) | Age and size of the backup marker | Off |
| [Docker logs](docs/configuration.md#docker-logs) | Selected streams forwarded to Loki with persistent read offsets | Off |

See the [configuration guide](docs/configuration.md) and [example environment](.env.example)
to enable optional collectors. On Docker Desktop, host metrics describe the Linux VM.

## Connect Prometheus and Grafana

For a trial, use the [three-container Compose lab](examples/monitoring/README.md).
It provisions both dashboards and runs [sample alert rules](examples/monitoring/alerts.yml)
without access to the Docker socket. For an existing installation, import the
[collector dashboard](dashboards/collectors.json) alongside the host dashboard.
Select the Prometheus data source and use the job name `pulse`. Empty optional panels
are expected when the corresponding collector is disabled.

Add this job under `scrape_configs` when Prometheus shares the host network namespace.
For a separate container, see [private networking](docs/configuration.md#private-network).

```yaml
- job_name: pulse
  scrape_interval: 15s
  static_configs:
    - targets: ["127.0.0.1:9817"]
```

1. Reload Prometheus and check that `up{job="pulse"}` returns `1`.
2. Download [host.json](dashboards/host.json) and import it in Grafana under **Dashboards → New → Import**.
3. Select your Prometheus data source. Allow at least two scrapes for the network rates to appear.

Try these queries in Grafana Explore.

| Question | PromQL |
| --- | --- |
| What percentage of CPU is busy? | `100 * tiinno_pulse_cpu_usage_ratio` |
| How many GiB are available on disk? | `tiinno_pulse_disk_available_bytes / 1024^3` |
| Which containers are running? | `tiinno_pulse_container_state{state="running"} == 1` |

## Move Docker logs from Alloy

The [migration guide](docs/configuration.md#move-a-docker-source-from-alloy)
covers an opt-in handoff from one frozen Alloy Docker source. Pulse reads the
snapshot without modifying it and checks the boundary second against Loki.
The v0.3.0 image supports this handoff. The base Compose file leaves logs
disabled. Follow the migration guide for the required overlays and checks.

## Test and benchmark locally

Use a source checkout and a disposable Linux Docker Engine. The lab generates CPU,
memory and disk fixtures, seeds temporary PostgreSQL and Redis instances, and
checks recovery after database failures. No host ports or Docker socket mounts
are needed in the lab containers.

```sh
docker build -t pulse-community:local .
docker pull python:3.12-slim
docker pull postgres:17-alpine
docker pull redis:7.2
python3 tests/databases.py
python3 tests/databases.py --benchmark --seconds 30 --rate 10
```

The benchmark prints [JSON results](CONTRIBUTING.md#reading-the-benchmark)
for the agent container. It measures HTTP scrapes against synthetic data.
It does not measure Docker collection or log forwarding.

## Native setup

With Git and a current stable Rust toolchain, run the agent directly as a
regular user. This starts host monitoring without mounting a Docker socket.

```sh
git clone --branch v0.3.0 --depth 1 https://github.com/tiinno/pulse-community.git
cd pulse-community
cargo run --locked --release
```

## Troubleshooting

- **Health is OK but a collector is down.** Check the corresponding `_up` metric and [configuration](docs/configuration.md). Health checks only the process.
- **Metrics return HTTP 503.** Wait for the first CPU sample. If it persists, check host mounts and `docker compose logs pulse`.
- **Docker socket rejected.** Check its ownership, permissions and read-only mount. Never make it world-writable.
- **GHCR is unreachable.** Clone the release tag as shown in [Native setup](#native-setup), then run `docker compose up -d --build` from the checkout using the same host and socket precautions as above.

## Contributing and security

Read [CONTRIBUTING.md](CONTRIBUTING.md) to run tests or submit changes.
Report vulnerabilities [privately](SECURITY.md). Licensed under [Apache-2.0](LICENSE).
