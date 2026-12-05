# Control app operation

The web daemon also owns the Scaleway and Podman lifecycle. Run the example
[Quadlet](quadlet/idrac-recovery.container) under a **dedicated rootless service
account** with its own Podman storage and no unrelated workloads, SSH keys, or
privilege escalation. The Podman API provides full control of that account.
Keep its socket private and local. The daemon refuses rootful Podman.

The Quadlet is a deployment template. With SELinux enforcing, the disposable
container got `EACCES` connecting to the Podman API socket, including after
relabeling its inode. Deployment needs a scoped SELinux policy for the
dedicated controller domain and socket, or a confined runtime adapter.
Verify access and denial for ordinary containers before enabling this unit.

The example uses the host network for loopback-only browser listeners and for
probing the console’s published port. Keep the daemon and console listeners on
loopback. Set up separate Cloudflare Access applications for the control page
and console, both with MFA, and configure the connector to validate Access
tokens for each route. The console route needs to authorize WebSocket upgrades.
Cloudflare route and live KVM acceptance are separate deployment steps.

| Variable | Value |
| --- | --- |
| `RECOVERY_ORIGIN` | Exact public HTTPS origin of the control page |
| `CONSOLE_ORIGIN` | Separate HTTPS origin for the console |
| `ACCESS_ISSUER` | HTTPS Cloudflare Access team origin |
| `ACCESS_AUDIENCE` | Access application audience ID |
| `ACCESS_EMAIL` | Exact approved operator email from the signed token |
| `SCALEWAY_ZONE` | Dedibox API zone |
| `SCALEWAY_SERVER_ID` | Numeric Dedibox server ID |
| `SCALEWAY_TOKEN_FILE` | File containing the scoped Scaleway API token |
| `BMC_IPV4` | Expected HTTPS BMC IPv4, used to validate the provider response |
| `CONSOLE_PORT` | Host loopback port for the iDRAC browser, defaults to 5800 |
| `PODMAN_SOCKET` | Dedicated rootless Podman Unix socket |
| `RECOVERY_STATE_DIR` | Private persistent directory for the lock and session receipt |
| `RECOVERY_LISTEN` | Control page bind address, loopback in the example |

Pull the built-in console image, `docker.io/domistyle/idrac6:latest`, into the
service account’s Podman store.

Create the private state directory and provision the named Podman secret from
the encrypted credential delivery path before activating the Quadlet. Enable
lingering for the service account so its user systemd instance starts at boot.
Keep the same state directory across daemon restarts. The separate iDRAC container uses
two short-lived Podman secrets as environment variables because the vendor image
expects them. The controller deletes them when it removes the container. Access
to the service account can expose those credentials during the session.

## Recovery

Start submits the current public egress IPv4 to Scaleway and checks the BMC
endpoint before launching the iDRAC container. The daemon checks the egress
address during a session and ends the session if it changes or can no longer be
verified. Podman also enforces a process lifetime even if the daemon exits.

Stop, expiration and daemon restart remove the locally owned container and
revoke its BMC access. If an API request is interrupted before the session
identity is durably recorded, the daemon cannot prove which session it owns.
Use the Scaleway console to inspect and manually close an ambiguous session.
The daemon retains the receipt and periodically reconciles it. Avoid running
manual Scaleway Start or Stop operations concurrently with the controller.
Scaleway's deletion endpoint targets the server's current BMC session and has
no conditional delete by session ID.

## CI and release

Main pushes and pull requests run formatting, Clippy, tests and a container
build. Preview a release with `cargo release patch`, then use
`cargo release patch --execute` to commit, tag and push the release through the
configured remote. Matching `vMAJOR.MINOR.PATCH` tags run validation and publish
`ghcr.io/<owner>/<repository>:vMAJOR.MINOR.PATCH`. Set up a GitHub remote before
releasing and use the published tag or digest in the Quadlet.

For a manual development image, authenticate Podman to GHCR and run
`scripts/publish-latest ghcr.io/owner/idrac-recovery` to build the current
checkout's latest commit. Pass a commit before the image name to build a
different revision. The script requires a clean working tree, labels the image
with the resolved commit, and pushes only `:latest`. The tagged release
workflow publishes versioned images.

For an unconfirmed start, close the session in Scaleway first. After at least
90 seconds from the original start, select **I closed the session in Scaleway**
on the recovery page. The controller checks that no session is reported and
cleans up its own local resources before clearing the receipt. An active session
or a failed lookup keeps the receipt intact.

The controller checks for expired sessions and retries pending cleanup in the
background. Select **Refresh status** to update the dashboard. To follow the
controller's lifecycle events on the host:

```bash
sudo journalctl -f CONTAINER_NAME=systemd-idrac-recovery
```

For this single-operator deployment, a still-pending Start can pick up ready
access on the configured Scaleway server even if it appeared after the initial
wait or the controller restarted. It checks the BMC endpoint and the original
public egress IP before launching a console. An existing session with no
pending Start still requires manual handling.

For a manually opened iDRAC session, allowlist Clamps' public IPv4 in Scaleway
and wait until access is ready. In the recovery dashboard choose **Connect
manually** and enter the temporary username and password. The destination is
the configured BMC address. **Stop console** and expiry remove the local
viewer and its Podman secrets. Close the provider session separately in
Scaleway.
