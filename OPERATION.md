# Control app operation

The web process implements the authenticated control page. A separate lifecycle
controller must implement the Unix socket protocol below and own all Scaleway
credentials, expiry and console activation. Never substitute an unrestricted
Podman socket. The independently protected console origin must authorize browser
requests and WebSocket upgrades and close streams when the broker ends a session.

| Variable | Value |
| --- | --- |
| `RECOVERY_ORIGIN` | Exact public HTTPS origin of the control page |
| `CONSOLE_ORIGIN` | Separate HTTPS origin for the console |
| `ACCESS_ISSUER` | HTTPS Cloudflare Access team origin |
| `ACCESS_AUDIENCE` | Access application audience ID |
| `ACCESS_EMAIL` | Exact approved operator email from the signed token |
| `RECOVERY_SOCKET` | Path to the dedicated lifecycle socket |
| `RECOVERY_LISTEN` | Bind address, defaults to loopback outside the container |

The service verifies the Access assertion signature against the issuer's public
keys and checks issuer, audience, expiry and operator email. Configure Access to
require MFA. Keep the port local to the tunnel connector. Mount the broker
socket's directory into the container, then ensure the container UID can connect
under Unix permissions and SELinux. The lifecycle broker remains the authority
For manual Podman runs, use `--init` as the example Quadlet does.
for authorization to mutate host state, race handling and cleanup.

## Lifecycle socket

Each connection carries one JSON string followed by EOF on the write half.
The strings are `"status"`, `"start"` and `"stop"`. The controller returns one
JSON object and closes the connection. For example:

```json
{"phase":"ready","expires_at":"2030-01-01T04:30:00Z"}
```

Allowed phases are `idle`, `starting`, `ready`, `stopping` and
`needs_attention`. The app accepts at most 4096 response bytes in three
seconds. Start and Stop must acknowledge queued operations promptly.
An absent or unavailable broker produces HTTP 503. It never simulates success.

## CI and release

Main pushes and pull requests run formatting, Clippy, tests and a container
build. Install cargo-release separately. Preview a release with
`cargo release patch`, then use `cargo release patch --execute` to commit, tag
and push the release through the configured remote. Pushes of matching
`vMAJOR.MINOR.PATCH` tags run validation and publish the versioned image to
`ghcr.io/<owner>/<repository>:vMAJOR.MINOR.PATCH`. Configure the Quadlet to
use the published tag or digest. An example is in
[quadlet](quadlet/idrac-recovery.container). Replace `your-org` and provision the
socket directory before enabling it. Set up a GitHub remote before releasing.
