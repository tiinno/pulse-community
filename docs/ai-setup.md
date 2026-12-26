# Set up Pulse Community with an AI assistant

Pulse exposes metrics for Prometheus. Grafana reads them from Prometheus.
You can verify Pulse by itself before connecting either service.

Commands use a Linux shell. If you use PowerShell, run them in a Linux
shell or adapt variable assignment and line continuations. To target a
specific Docker daemon, use `docker --context NAME` for each Docker command.

## Check the target

1. Confirm the intended host and whether this is a trial or a lasting install.
   On Linux, check `uname -sm`, `id -u` and `ss -ltn 'sport = :9817'`.
   If the port is in use, leave the service alone. Only the isolated
   trial can proceed without a free host port.
2. For Docker, check `docker context show`, `docker version` and
   `docker compose version` if using Compose. Confirm the daemon runs on
   the intended host.
   Docker Desktop reports metrics from its Linux VM.
3. Check for existing monitoring tools and Pulse configuration without
   printing credentials. List variable names only, for example
   `env | cut -d= -f1 | grep '^PULSE_'`. Start from a clean shell and
   a new directory. Existing variables and a local `.env` can enable collectors.
4. Explain the intended changes. Use one route below. The examples pin
   [v0.3.0](https://github.com/tiinno/pulse-community/releases/tag/v0.3.0).
   Keep the image, Compose file and dashboard on the same release.

## Isolated trial

On Linux x86-64 with Docker, run the public image without host mounts,
a Docker socket or published ports. This tests the agent inside the
container. It cannot verify the physical host or Docker collector.

```sh
docker pull ghcr.io/tiinno/pulse-community:v0.3.0
cid=$(docker run -d --network none --read-only --cap-drop ALL \
  --security-opt no-new-privileges ghcr.io/tiinno/pulse-community:v0.3.0)
```

Keep the returned container ID in this shell. Wait four seconds for
the first sample. Check the process and two numeric measurements.

```sh
docker exec "$cid" wget -qO- http://127.0.0.1:9817/health
docker exec "$cid" wget -qO- http://127.0.0.1:9817/metrics |
  grep -E '^tiinno_pulse_(cpu_usage_ratio|memory_available_bytes) '
```

Expect `ok` and both metric names with values. If a check fails, record
the failure and clean up the trial. Remove only the container you created.

```sh
docker stop "$cid"
docker rm "$cid"
```

## Host metrics only

Use [native setup](../README.md#native-setup) as a regular user on Linux
with Git and stable Rust. Keep the foreground process running while you
check it from a second terminal. Stop it with Ctrl+C. For a persistent
install, agree on the service manager and account before adding a service.

## Host and Docker metrics

Use [Quick start](../README.md#quick-start) on a trusted Linux x86-64 host
after the operator approves Docker access. Even a read-only Docker socket
can give a process control of the host. Never loosen socket permissions.

Use a fresh directory and a unique Compose project name. Review the downloaded
file before starting it. Check the image tag, host networking, mounts and
enabled collectors. Run `docker compose config --quiet` to validate it.
If the shell already sets `COMPOSE_FILE` or `COMPOSE_PROJECT_NAME`, use a
clean shell to avoid targeting another deployment.

## Verify the installation

From the host for either lasting install, run the following checks.

```sh
curl -fsS http://127.0.0.1:9817/health
curl -fsS http://127.0.0.1:9817/metrics |
  grep -E '^tiinno_pulse_(cpu_usage_ratio|memory_available_bytes|docker_up) '
```

Expect `ok`, numeric CPU and memory values, and `tiinno_pulse_docker_up 1`
when Docker collection is enabled. Retry a startup 503 after the first
sample. If it persists, use [troubleshooting](../README.md#troubleshooting).

- Keep the unauthenticated endpoint on loopback. For Prometheus in another
  container, follow [private networking](configuration.md#private-network).
  Its own loopback points back to that container.
- With permission, [connect Prometheus and Grafana](../README.md#connect-prometheus-and-grafana).
  Confirm `up{job="pulse"}` is 1 and the dashboard shows current data.
  Wait at least two scrapes for rates. Report skipped services explicitly.
- Enable [optional collectors](configuration.md) only on request. Use
  dedicated database accounts. Keep credentials in the operator's secret
  store. Check the collector metrics even when health succeeds.

## Upgrade or roll back

Record the old version, project name, working directory and configuration.
Preserve log offsets and protect any backup containing credentials.
Review the release changes before replacing the image or binary.

For a Compose upgrade, use the same project and run
`docker compose up -d --wait` after updating the pinned version.
Repeat the checks above. On failure, restore the previous files and image
tag, run the same command and verify again. For native installs, restart
the previous binary with its original configuration.

To undo a new standalone Compose install, run `docker compose down` only
in its dedicated project. Keep volumes. Revert only the scrape job and
dashboard changes made for this installation. Report any remaining changes.
