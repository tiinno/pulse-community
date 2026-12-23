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
python3 tests/broker_isolation.py
python3 tests/databases.py
```

The broker isolation test uses a mock Engine socket. The database integration
test runs disposable PostgreSQL and Redis containers and reads Docker metrics
through the local broker. Never run it against a shared production engine.

Run all security checks before publishing.
