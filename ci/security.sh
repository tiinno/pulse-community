#!/usr/bin/env bash
set -euo pipefail
if [[ ${1:-} == all ]]; then
  status=0
  for check in history dependencies sast rust container; do
    echo "::group::$check"
    bash "$0" "$check" || status=1
    echo "::endgroup::"
  done
  exit "$status"
fi

tools=$(mktemp -d)
trap 'rm -rf -- "$tools"' EXIT

download() {
  curl --proto '=https' --proto-redir '=https' --fail --silent --show-error --location \
    --retry 3 --max-time 180 "$1" -o "$tools/$3"
  echo "$2  $tools/$3" | sha256sum --check -
}

if [[ ${1:-} == rust || ${1:-} == container ]] && ! docker buildx version >/dev/null 2>&1; then
  digest=903090816da68f8bc1a2ff5346dd163a5adacfce4548d003c75df42cd47a9bf4
  cache="${XDG_CACHE_HOME:-$HOME/.cache}/tiinno-pulse/buildx"
  mkdir -p "$cache" "$tools/cli-plugins"
  if [[ ! -f "$cache/$digest" ]] || ! echo "$digest  $cache/$digest" | sha256sum --check --status; then
    download https://github.com/docker/buildx/releases/download/v0.39.1/buildx-v0.39.1.linux-amd64 \
      "$digest" buildx.bin
    install -m 755 "$tools/buildx.bin" "$cache/$digest"
  fi
  export DOCKER_CONFIG="$tools"
  ln -s "$cache/$digest" "$tools/cli-plugins/docker-buildx"
  docker buildx version
fi

install_gitleaks() {
    download https://github.com/gitleaks/gitleaks/releases/download/v8.30.1/gitleaks_8.30.1_linux_x64.tar.gz \
      551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb gitleaks.tgz
    tar -xzf "$tools/gitleaks.tgz" -C "$tools" gitleaks
}

case "${1:-}" in
  history)
    python3 -B ci/test_distribution.py
    install_gitleaks
    "$tools/gitleaks" git --redact=100 --log-opts=--all --no-banner .
    ;;
  dependencies)
    download https://github.com/rustsec/rustsec/releases/download/cargo-audit/v0.23.0/cargo-audit-x86_64-unknown-linux-musl-v0.23.0.tgz \
      4f01c74ed84b2dffd0b1d37012a62cdf2a92c96e25bdf8eec7fcc0d4d3eb7811 audit.tgz
    tar -xzf "$tools/audit.tgz" -C "$tools" --strip-components=1 --wildcards '*/cargo-audit'
    "$tools/cargo-audit" audit --db "$tools/advisories"
    ;;
  sast)
    download https://semgrep.dev/c/p/rust \
      3d3edde1eca1467780e2eb41c780a22382a27ad35226dea9bdf602ae57f15366 rust.yml
    chmod 644 "$tools/rust.yml"
    docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges \
      --volume "$PWD/src:/scan/src:ro" --volume "$PWD/agent/src:/scan/agent:ro" --volume "$tools/rust.yml:/rules.yml:ro" \
      --workdir /scan --entrypoint semgrep \
      semgrep/semgrep@sha256:7addb2e70ff1a67e571b3b5ace219c6148b3cb0ba533008a6e1cf5d6ef164402 \
      scan --config /rules.yml --metrics=off --disable-version-check --strict --error --no-git-ignore src agent
    ;;
  container)
    download https://github.com/aquasecurity/trivy/releases/download/v0.77.0/trivy_0.77.0_Linux-64bit.tar.gz \
      c9504e6ff8184b91e8e7266c84ad8538f76347f1e5488e07cb083855883cd9a6 trivy.tgz
    tar -xzf "$tools/trivy.tgz" -C "$tools" trivy
    export TRIVY_DISABLE_TELEMETRY=true
    "$tools/trivy" config --exit-code 1 Dockerfile
    export PULSE_TEST_IMAGE="pulse-community:ci-${GITHUB_RUN_ID:-$BASHPID}-${GITHUB_RUN_ATTEMPT:-1}"
    docker buildx build --load --pull --progress=plain --no-cache-filter runtime \
      --label org.opencontainers.image.source=https://github.com/tiinno/pulse-community \
      --label org.opencontainers.image.licenses=Apache-2.0 \
      --label "org.opencontainers.image.revision=$(git rev-parse HEAD)" \
      --label "org.opencontainers.image.version=${GITHUB_REF_NAME:-local}" \
      -t "$PULSE_TEST_IMAGE" .
    trap 'docker image rm "$PULSE_TEST_IMAGE" >/dev/null; rm -rf -- "$tools"' EXIT
    docker save --output "$tools/image.tar" "$PULSE_TEST_IMAGE"
    install_gitleaks
    id=$(docker image inspect --format '{{.Id}}' "$PULSE_TEST_IMAGE")
    python3 -B ci/distribution.py "$tools/image.tar" "$id" "$tools/release" "$tools/gitleaks"
    "$tools/trivy" image --input "$tools/image.tar" --offline-scan --no-progress \
      --scanners vuln,secret --format json --output "$tools/image.json"
    jq -r '.Results[] | .Vulnerabilities[]? | [.VulnerabilityID, .PkgName, .Severity] | @tsv' "$tools/image.json"
    jq -e '(.Results | length > 0) and
      ([.Results[].Vulnerabilities[]? | select(.Severity == "CRITICAL" or .Severity == "HIGH")] | length == 0) and
      ([.Results[].Secrets[]?] | length == 0)' "$tools/image.json"
    export PULSE_FIXTURE_IMAGE=python@sha256:d348349087e79cfc52b4a3eda389c62ff9cee8f71f01cafb9e0f4e3e7eb70c14
    docker pull "$PULSE_FIXTURE_IMAGE"
    python3 -B tests/broker_isolation.py
    if [[ ${KEEP_RELEASE_IMAGE:-} == 1 ]]; then
      test "$REQUIRE_REVIEW" = 1
      docker tag "$id" pulse-community:verified
      mv "$tools/release" "$RUNNER_TEMP/release"
      echo "VERIFIED_ID=$id" >> "$GITHUB_ENV"
    fi
    ;;
  rust)
    docker buildx build --pull --progress=plain --target checks \
      --build-arg "CHECK_RUN=${GITHUB_RUN_ID:-$BASHPID}-${GITHUB_RUN_ATTEMPT:-1}" .
    ;;
  *) echo "Choose all, history, dependencies, sast, container or rust" >&2; exit 2 ;;
esac
