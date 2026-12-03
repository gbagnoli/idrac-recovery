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

Use one binary crate with separate modules for HTTP handlers, session lifecycle,
the Scaleway API, and runtime integration. Keep provider and runtime interfaces
small enough to substitute fixtures in tests. Use a single durable receipt
written atomically, with one active session and serialized transitions.

## Deployment

Build a static musl binary in CI and publish a minimal OCI image. Disable
publishing on pull requests. Run the control service as a long-lived rootless
Quadlet with a loopback-only published port, a dedicated state volume, and
file-mounted credentials. Keep Scaleway credentials in the control service.
Skillet owns host integration and encrypted credential delivery.

Cloudflare Tunnel exposes the loopback origin under a dedicated Access
application with MFA. Require a valid Access JWT for the configured audience
and authorized operator on every request, including WebSocket upgrades.
Require same-origin POSTs and CSRF tokens for state changes.

Run the iDRAC browser image as a separate, short-lived rootless container with
a pinned digest and an isolated upstream. Give the control service a narrow
host-side interface to start and stop only the designated console unit. Keep
the Podman socket out of the web service. Pass temporary BMC credentials via
files and verify compatibility with the chosen image. Prototype the console
under a path on the same origin, including WebSockets. If the client requires
the origin root, use a separate Access-protected hostname with equivalent
session checks.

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
