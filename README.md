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

## Quick start

Run one Pulse container on a **Linux x86-64** host with Docker Engine,
Docker Compose v2 or later and curl. Keep your existing Prometheus, Grafana and Loki.
The Compose file starts only Pulse.

> [!WARNING]
> Use this setup on a trusted host. Pulse reads from the Docker socket, but a
> read-only mount still allows privileged Docker API calls. For host metrics
> alone, [run without the socket](#native-setup).

**1. Start Pulse** in an empty directory. The [Compose file](https://github.com/tiinno/pulse-community/releases/download/v0.1.2/compose.ghcr.yaml)
pulls the [public v0.1.2 image](https://github.com/tiinno/pulse-community/pkgs/container/pulse-community)
by version tag. No login, source checkout or local build is required.

```sh
curl -fsSL https://github.com/tiinno/pulse-community/releases/download/v0.1.2/compose.ghcr.yaml -o compose.yaml
docker compose up -d --wait
```

**2. Verify the agent and its Docker connection.**

```sh
curl -fsS http://127.0.0.1:9817/health
curl -fsS http://127.0.0.1:9817/metrics | grep '^tiinno_pulse_docker_up '
```

Expect `ok` and `tiinno_pulse_docker_up 1`. The endpoints have no authentication.
Keep the default loopback binding. To stop Pulse, run `docker compose down` in
the same directory.

### Using your own deployment

Pull the image directly if you already manage your own container configuration.

```sh
docker pull ghcr.io/tiinno/pulse-community:v0.1.2
```

Use the [Compose file](https://github.com/tiinno/pulse-community/releases/download/v0.1.2/compose.ghcr.yaml)
as a reference for host mounts, networking and the Docker collector.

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
Use a source build containing this feature. The earlier quick-start image
does not support this handoff.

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
git clone --branch v0.1.2 --depth 1 https://github.com/tiinno/pulse-community.git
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
