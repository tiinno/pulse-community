# Security

## Report a vulnerability

[Submit a private security advisory](https://github.com/tiinno/pulse-community/security/advisories/new).
Include the affected version, attack prerequisites, impact and minimal reproduction
with synthetic data. Do not file public issues with exploit details, credentials,
connection strings, raw logs or production data.

## Deployment boundaries

The internal broker requests only inventory, stats and selected log reads.
The launcher drops privileges and separates the worker from the HTTP process.
A read-only socket mount **does not restrict daemon API permissions**.
A compromised worker could still control Docker. For stronger isolation,
use a daemon authorization policy or compose.proxy.yaml with a restricted
metrics socket (PULSE_PROXY_SOCKET and DOCKER_GID) and omit the log overlay.
There is no built-in HTTP authentication.

- Keep the metrics endpoint on loopback or a trusted private network.
- Use least-privilege database accounts. The database connections and Loki
  transport have no TLS support. Do not send traffic over untrusted networks.
- Select only containers whose logs are safe to forward. Keyword filtering
  cannot guarantee that secrets or personal data are removed.
- Only mount a dedicated backup marker directory. Keep backups and keys elsewhere.
- Treat Docker access as privileged. Never use a world-writable socket.
