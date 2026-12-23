# Control app operation

## Local recovery (Bluefin/Bazzite)

With `keepassxc-cli` available, simply run `./scripts/recover-local`. It reads
`${XDG_DATA_HOME:-$HOME/.local/share}/skillet/secrets.kdbx`, prompting once for
the database password. The default entry is
`skillet/environments/prod/hosts/clamps/idrac-recovery`: `Password` supplies
the API token, and custom fields `SCALEWAY_ZONE`, `SCALEWAY_SERVER_ID`, and
`BMC_IPV4` supply the target. These match Skillet's workstation delivery code.
Only those four attributes are requested; captured output stays in memory.
The vault is not modified. CLI attribute selection follows the
[KeePassXC implementation](https://github.com/keepassxreboot/keepassxc/blob/develop/src/cli/Show.cpp).

Use `--database /path/to/vault.kdbx`, `--key-file /path/to/key`, or
`--entry group/entry` for other layouts. `--keepassxc-cli /path/to/wrapper`
can select a host wrapper for a packaged CLI. Arguments and environment
variables override target fields from the vault; `SCALEWAY_TOKEN_FILE`
overrides its token. `--manual` skips vault discovery and uses the original
token prompt. If the default vault does not exist, the error reports its expected path;
link your vault there, use `--database PATH`, or select `--manual`. A discovered vault that fails to unlock produces an error.

Run this checkout's script on the host as your regular user. It needs uv
and rootless Podman; uv manages Python automatically through the script's
inline metadata. No pip, virtual environment setup, Rust build, Skillet, Podman socket service, Cloudflare,
or host package installation is needed when those commands are already present.

The executable uses the [uv script runner](https://docs.astral.sh/uv/guides/scripts/).
The first run may download Python. Run tests with
`uv run --no-project --python 3.12 python -m unittest discover -s tests -v`.

```bash
./scripts/recover-local --zone fr-par-1 --server 12345 --bmc 203.0.113.10
```

Replace the example with your Dedibox zone, numeric server ID, and expected
iDRAC IPv4 (the same `SCALEWAY_ZONE`, `SCALEWAY_SERVER_ID`, and `BMC_IPV4` values
used by the hosted deployment). Those environment variables can also supply
the arguments. Paste the existing Scaleway API token from KeePassX at the
hidden prompt. Use the Scaleway secret/API token, not Cloudflare credentials
or a temporary iDRAC password. Alternatively set `SCALEWAY_TOKEN_FILE` to an
existing private file containing the token. Do not put tokens in command arguments.

The script pulls `docker.io/domistyle/idrac6:latest`, discovers your public IPv4,
requests access, waits up to three minutes for temporary credentials, verifies
the returned BMC address, and starts a viewer using Podman secrets. Open
`http://127.0.0.1:5800` when prompted. This is the container's iDRAC viewer;
there is no recovery control web UI. The viewer may take a minute to initialize.
Only loopback port 5800 is published. Use `--port 5801` if needed and
`--minutes 45` to change the default 30-minute session (maximum 60).

Keep the terminal open. Ctrl-C, SIGTERM, expiry, viewer exit, or a failed/changed
public IP check triggers container and secret removal and provider cleanup.
Podman also limits the container lifetime if the script dies. Credentials
are accessible to your local user through Podman during the session.
No privileged container, host mounts, or SELinux changes are required.

After a crash, reboot, or failed cleanup, rerun with the same server and
`--cleanup` (and provide the token again). Receipts live under
`${XDG_STATE_HOME:-$HOME/.local/state}/idrac-recovery-local/` and contain session
identity but no password or API token. The script refuses new starts while a
receipt exists, and refuses to delete a provider session with a different or
unknown identity. If the initial API call had an unknown outcome, inspect and
close the session in Scaleway, allow any pending creation to settle, and follow
the script's instruction to remove that server's receipt manually. A laptop
power loss cannot trigger immediate provider cleanup; use `--cleanup` after
restarting or close access through Scaleway.

Run only one recovery controller for the server at a time, including on the
other computer and the hosted deployment. Local locks cannot coordinate
different machines. Scaleway deletion has no conditional session-ID check.

The flow follows the [Dedibox BMC API commands](https://www.scaleway.com/en/developers/cli/dedibox)
and [Scaleway's iDRAC6 container instructions](https://www.scaleway.com/en/docs/dedibox-kvm-over-ip/how-to/dell-idrac6/).

## Hosted control app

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
