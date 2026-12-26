# Contributing to Pulse Community

For bugs, include the version, OS, installation mode, reproduction steps,
expected behavior and actual result. Strip credentials, hostnames, IPs and
raw application logs. [Report security problems privately](SECURITY.md).

Create a focused branch from main. Add regression tests for behavior changes.
Describe changes to metric names, labels, permissions and configuration in
the pull request. Use synthetic fixtures and keep the default setup local.

## Run checks

Use a current stable Rust toolchain with rustfmt and Clippy. The Docker checks
exercise Linux-specific paths. Pre-pull `python:3.12-slim`, `postgres:17-alpine`
and `redis:7.2` on a disposable Docker host before integration testing.
Stop other Pulse instances on port 9817 first.

```sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
docker build --target checks .
docker build -t pulse-community:local .
python3 tests/local_checks.py target/debug/tiinno-pulse
python3 tests/compose_checks.py
python3 tests/broker_isolation.py
python3 tests/databases.py
```

The broker isolation test uses a mock Engine socket. The database integration
test defaults to synthetic inputs in a private Docker network. It tests a
PostgreSQL login failure and a Redis restart, including stale metric removal
and recovery. The optional legacy mode `python3 tests/databases.py --host-compose`
uses actual host mounts and the local broker. Run it only on a disposable engine.
It is separate from the synthetic lab and is never selected by CI.

## Log reliability

Build the local image and pull the Python fixture as above. Then run
`python3 tests/log_reliability.py` on a disposable Linux Docker Engine.
The fixture serves a Unix socket and a loopback Loki double with no external
network. It compares the entire ordered timestamp and message sequence,
including identical events, a quiet twelve-hour gap in the generated timeline,
a truncated Docker frame, query and push failures, and a restart without
the import mount. It also rejects writable snapshots. No live Alloy, Docker
logs, or Loki credentials are needed. This tests the documented input contract,
not every Alloy version or the durability of a deployed Loki cluster.

## Reading the benchmark

After the image build and fixture pulls, use Python 3.10+ and run
`python3 tests/databases.py --benchmark --seconds 30 --rate 10`.
The lab warms up until the expected host and database metrics are present.
A separate client opens one connection per request at a target of 1-100
requests per second for 5-300 seconds. Requests are sequential. Compare
`achieved_rps` with `target_rps` before interpreting a slow run.

- `scrapes` counts successful responses over `elapsed_s`. An invalid response
  fails the run instead of contributing a timing.
- `p50_ms` and `p95_ms` include DNS, connection setup and response transfer.
- `samples` counts Docker stats observations of the agent alone during load.
  `mean_cpu_percent` uses Docker's CPU scale (100% represents one core).
  `median_mib` and `max_sampled_mib` use Docker's memory usage, not RSS.
  Short spikes between samples can be missed.

Keep the Docker version, CPU limits, image and load fixed across comparisons.
Use longer runs and compare repeated measurements on an idle machine. The
short CI run checks functionality only. It does not set a performance target.
