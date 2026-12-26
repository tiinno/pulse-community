# Try Pulse with Grafana and Prometheus

Use this disposable lab on a local Linux x86-64 Docker host with Compose v2,
Python 3 and a free loopback port. It runs three containers without mounting
the Docker socket, host counters or credentials. It does not connect to an
existing monitoring system. Run the commands from this directory.

```sh
export COMPOSE_PROJECT_NAME=pulse-lab-$(date +%s)
export PULSE_LAB_PORT=33000
docker compose config --quiet
docker compose up -d
docker compose ps
```

The default image is the published v0.1.2. To test a local build, set
`PULSE_LAB_IMAGE` to its image name before starting. Keep the same shell and
project name for cleanup. The only published port is Grafana on
[127.0.0.1:33000](http://127.0.0.1:33000). Change the URL if you chose
another port. Anyone with local access can view the lab. Do not expose it
through a proxy or load private data. Grafana has a separate bridge for
loopback publishing. Pulse shares Prometheus's network namespace on an
internal network.

After at least 45 seconds, run:

```sh
python3 verify.py
docker compose exec -T prometheus promtool check config /etc/prometheus/prometheus.yml
```

Open **Dashboards** and select **Pulse • Linux host** or **Pulse • Collector
health**. The verifier queries both dashboards through Grafana. Expect
CPU, memory, free disk space, receive and transmit rates, scrape health
and scrape duration. These measurements describe the container environment.
Network counters are for the shared namespace. Database, Docker and log
panels have no samples until you enable their collectors elsewhere. An
empty panel is different from a collector reporting zero. Allow two
successful scrapes before interpreting rates.

## Test and adapt alerts

```sh
docker run --rm --network none --read-only --tmpfs /tmp:rw,noexec,nosuid,size=64m \
  -v "$PWD:/rules:ro" -w /rules --entrypoint /bin/promtool \
  prom/prometheus:v3.5.0 test rules alerts.test.yml
```

The tests cover pending, firing and recovery. The rules select job
`pulse`. A failed scrape or unhealthy log collector must persist for two
minutes. Free disk below 10% must persist for five. The last two alerts
require a successful scrape. A missing target or disabled collector has no
series and does not fire these rules. Adapt thresholds and job labels,
check your Prometheus configuration and test routing separately before use.
The lab does not send notifications. Prometheus keeps about two hours
of history while running.

## Remove this trial

```sh
docker compose down -v
```

Use this only for the disposable project created above. It deletes that
project's volumes. Never run the cleanup against a live installation or
a log migration project.
