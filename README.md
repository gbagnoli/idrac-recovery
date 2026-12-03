# iDRAC Recovery

A browser control page on Clamps for opening a temporary Donbot iDRAC session
through Scaleway Dedibox. The control page remains available while Donbot is
down. Cloudflare Access provides browser authentication.

## Application

Use Axum with Tokio and Askama. Render the page on the server with ordinary
HTML forms and a small CSS file. Show session state, expiry, Start, Stop, and
Open console. Use POST followed by a redirect for actions and a refresh link
while starting or stopping. The control page needs no JavaScript build or
client-side framework. The console image supplies its own browser client.

The current implementation handles the control page, Access verification,
and Start/Stop requests over a dedicated Unix socket. The lifecycle controller
and console ingress are separate implementation steps. The controller will own
Scaleway calls, runtime integration and one atomic durable session receipt.

## Deployment

CI builds a static musl binary in a minimal OCI image. Tagged releases publish
to GitHub Container Registry. Run the control service as a long-lived rootless
Quadlet with a loopback-only published port and a mounted controller socket.
Keep Scaleway credentials in the lifecycle controller. Skillet will own host
integration and encrypted credential delivery. See [operation](OPERATION.md)
for configuration, the socket contract and release commands.

Cloudflare Tunnel exposes the loopback origin under a dedicated Access
application with MFA. The control app requires a valid Access JWT for the configured audience and
authorized operator. The console ingress will apply equivalent checks to each
request, including WebSocket upgrades.
Require same-origin POSTs and CSRF tokens for state changes.

Run the iDRAC browser image as a separate, short-lived rootless container with
a pinned digest and an isolated upstream. Give the control service a narrow
host-side interface to start and stop only the designated console unit. Keep
the Podman socket out of the web service. Pass temporary BMC credentials via
files and verify compatibility with the chosen image. The control app links to a separate console origin so the browser client can
use root-relative paths. The console origin needs its own Access policy and
must be reachable only during an active session.

## Session lifecycle

Start resolves Clamps' current public egress IPv4, checks provider state,
records intent, and requests BMC access for that IP. Verify ownership and
readiness before making the console reachable. Expire after 30 minutes by
default. Stop closes active browser streams, tears down the console, and
revokes the owned provider session. Retry incomplete revocations on startup.
Refuse ambiguous ownership, including a lost Start response when the provider
cannot prove which request created the session. Keep credentials out of
receipts and logs.

Validate with a fake provider and disposable runtime first. Then test Access,
video, keyboard, unauthorized upgrades, expiry, and recovery after a Clamps
restart. Perform the live test from outside the LAN with Tailscale off and
Donbot's OS unavailable.

[Askama docs](https://askama.rs/en/stable/) ·
[Scaleway Dedibox BMC commands](https://www.scaleway.com/en/developers/cli/dedibox)
