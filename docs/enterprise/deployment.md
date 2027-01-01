# Self-hosted, systemd and Kubernetes deployment guide

Date: 2026-12-25. Status: private pre-production deployment guidance. It
describes supported single-host operation and a conservative Kubernetes layout;
it does not claim a production-hardened chart release or public availability.

## Supported topology

- One daemon per workspace owns the workspace Unix socket, event log, plugin
  runtime, permission broker and embedded web server bound to loopback.
- Local clients (CLI, TUI, GUI) use the workspace socket with peer-UID checks
  and mode 0600/0700 permissions; remote access defaults to an SSH tunnel.
- Explicit TLS remote listener/token pairing is configured and audited per
  [../security.md](../security.md) and [../configuration.md](../configuration.md).
- State lives under the workspace `.replen/` and optional global layer
  `~/.replen` (override only with absolute `REPLEN_HOME`); keep it on
  durable, access-controlled storage and exclude it from source control.
- The web UI/API is loopback-only by default. Put an authenticating reverse
  proxy in front if remote HTTP access is required; keep same-origin and
  action-marker protections intact, do not strip the web surface headers, and
  keep the daemon port off untrusted networks.

## Install and host prerequisites

Use a signed private release verified per [../../packaging/README.md](../../packaging/README.md)
or install into a dedicated prefix with `install.sh`; pin Python 3.14+, Rust
1.100.0 for source builds, Go 1.22 when building bundled plugins, and Node 22
only for web asset builds. Set `REPLEN_PYTHON_PATH` to the prefix runtime
and put `<prefix>/bin` first on `PATH`. Run the service as an unprivileged
account with a dedicated workspace group; never run it as root.

## systemd (single host)

Example unit for a service account `replen` and workspace `/srv/replen/work`:

    [Unit]
    Description=Replen workspace daemon
    After=network-online.target
    Wants=network-online.target

    [Service]
    Type=simple
    User=replen
    Group=replen
    WorkingDirectory=/srv/replen/work
    Environment=REPLEN_HOME=/srv/replen/home
    Environment=REPLEN_PYTHON_PATH=/opt/replen/lib/replen/python
    Environment=PATH=/opt/replen/bin:/usr/local/bin:/usr/bin
    ExecStart=/opt/replen/bin/replen supervise --root /srv/replen/work --web-port 8787
    Restart=on-failure
    RestartSec=5s
    NoNewPrivileges=true
    PrivateTmp=true
    ProtectSystem=strict
    ProtectHome=true
    ReadWritePaths=/srv/replen/work /srv/replen/home
    UMask=0077

    [Install]
    WantedBy=multi-user.target

Create `/srv/replen/work/.replen` and `/srv/replen/home` owned by the
service account. `replen supervise` applies bounded restart backoff and
writes health JSON (see [../compatibility.md](../compatibility.md)); a clean
exit stops and deterministic refusal exit 2 is not restarted. Harden further
with host-supported sandbox features (user namespaces, Landlock/seccomp) and
verify with `replen doctor`; degraded hosts have lower assurance.

## Kubernetes layout (private clusters)

No Helm chart is shipped. Use a StatefulSet/Deployment with one replica per
workspace, a persistent volume mounted at the workspace and optional global
home, and a loopback-only web port exposed through an authenticating
Service/Ingress or Service proxy:

- Run as a non-root fixed UID/GID, `readOnlyRootFilesystem: true`, drop all
  capabilities, disable service-account token automount unless needed, and set
  `securityContext.seccompProfile.type: RuntimeDefault`.
- Mount the workspace PVC read-write at `/srv/replen/work`; do not share one
  workspace between replicas. Use `Recreate` strategy for single-writer safety.
- Provide `REPLEN_HOME`, `REPLEN_PYTHON_PATH` and `PATH` as above. Keep
  provider credentials in a Secret projected as files/read-only env via the
  supported credential store; never bake secrets into images or ConfigMaps.
- Use `replen supervise --root /srv/replen/work --web-port 8787` as the
  process command with liveness/readiness probes against the local daemon health
  endpoint and a startup grace period for plugin/kernel startup.
- Restrict Ingress to authenticated users and TLS; keep Unix socket access
  local to the pod. Back up the PVC with volume snapshots or `replen backup`
  plus object-storage copy, and test restore per the backup/DR runbook.
- Kubernetes has no default sandbox for subprocesses; verify host kernel
  support inside the pod, or keep untrusted plugins/tools disabled until the
  runtime sandbox works.

## Health, upgrades and rollback

Monitor daemon health/supervisor JSON, crash loops, plugin failures, eval
regressions and release install failures. Upgrade with the verified updater
from a signed release; capture `replen backup` first, then follow
[backup-dr.md](backup-dr.md) to restore state or roll back binaries with
`replen-update rollback`. Configuration migrations are forward-only and a
newer schema is refused rather than downgraded. Evidence of any deployment,
backup/restore or upgrade rehearsal belongs under the restricted launch evidence
directory, not in public issues.
