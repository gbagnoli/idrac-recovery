# iDRAC Recovery

For recovery directly from a Linux laptop or desktop with rootless Podman,
use [`scripts/recover-local`](scripts/recover-local). It reads the recovery
settings and token from Skillet's KeePassXC vault, allowlists your public IPv4, and starts the
viewer locally without Skillet or the control web app. See
[local recovery](OPERATION.md#local-recovery-bluefinbazzite).

A browser control page on Clamps for opening a temporary Donbot iDRAC session
through Scaleway Dedibox. The control page remains available while Donbot is
down. Cloudflare Access provides browser authentication.

The Axum daemon renders the controls with Askama and handles the lifecycle in
the same process. It authorizes Start and Stop, opens Scaleway BMC access for
the current egress IPv4, and launches a separate iDRAC browser container through
a dedicated rootless Podman runtime. The session defaults to 30 minutes.
A durable receipt allows cleanup after a daemon restart. Unknown ownership
requires operator reconciliation.

See [operation](OPERATION.md) for Quadlet configuration, recovery and release.
The Cloudflare console route and actual Donbot KVM remain to be verified on
Clamps.

[Scaleway Dedibox BMC commands](https://www.scaleway.com/en/developers/cli/dedibox)
