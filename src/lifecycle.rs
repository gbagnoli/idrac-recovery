use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    net::Ipv4Addr,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, watch};

use crate::{
    provider::{Access, Provider, Result},
    runtime::Runtime,
};

const LIFETIME: Duration = Duration::from_secs(30 * 60);
const START_SETTLE: Duration = Duration::from_secs(5 * 60);
const RECONCILE_GRACE: Duration = Duration::from_secs(90);
const CONSOLE_IMAGE: &str = "docker.io/domistyle/idrac6:latest";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Starting,
    Ready,
    Stopping,
    NeedsAttention,
}

impl Phase {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Starting => "Starting",
            Self::Ready => "Ready",
            Self::Stopping => "Stopping",
            Self::NeedsAttention => "Needs attention",
        }
    }

    pub fn can_start(&self) -> bool {
        *self == Self::Idle
    }
    pub fn can_stop(&self) -> bool {
        *self == Self::Ready
    }
    pub fn can_reconcile(&self) -> bool {
        *self == Self::NeedsAttention
    }
    pub fn ready(&self) -> bool {
        *self == Self::Ready
    }
}

#[derive(Clone)]
pub struct Status {
    pub phase: Phase,
    pub expires_at: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Receipt {
    target: String,
    id: String,
    bmc_identity: Option<String>,
    deadline: u64,
    egress: Ipv4Addr,
    #[serde(default)]
    manual: bool,
}

pub enum ConsoleAction {
    Start,
    Manual { username: String, password: String },
    Stop,
}

pub struct Lifecycle {
    provider: Provider,
    runtime: Runtime,
    directory: PathBuf,
    status: watch::Sender<(Phase, Option<u64>)>,
    operation: Arc<Mutex<()>>,
    port: u16,
    _lock: File,
}

impl Lifecycle {
    pub async fn from_env() -> Result<Arc<Self>> {
        let directory = PathBuf::from(env::var("RECOVERY_STATE_DIR")?);
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(directory.join("lock"))?;
        lock.try_lock()?;
        let token = fs::read_to_string(env::var("SCALEWAY_TOKEN_FILE")?)?;
        if token.trim().is_empty() {
            return Err("empty Scaleway token file".into());
        }
        let provider = Provider::new(
            &env::var("SCALEWAY_ZONE")?,
            env::var("SCALEWAY_SERVER_ID")?.parse()?,
            token.trim().parse()?,
            env::var("BMC_IPV4")?.parse()?,
        )?;
        let port = env::var("CONSOLE_PORT")
            .unwrap_or_else(|_| "5800".into())
            .parse()?;
        let runtime = Runtime::new(
            env::var("PODMAN_SOCKET")?.into(),
            CONSOLE_IMAGE.into(),
            port,
        )?;
        runtime.require_rootless().await?;
        runtime.require_rootless().await?;
        let lifecycle = Arc::new(Self {
            provider,
            runtime,
            directory,
            port,
            _lock: lock,
            status: watch::Sender::new((Phase::Stopping, None)),
            operation: Arc::new(Mutex::new(())),
        });
        let owner = Arc::clone(&lifecycle);
        tokio::spawn(async move {
            owner.recover().await;
            let mut tick = tokio::time::interval(Duration::from_secs(5));
            let mut egress_check = Instant::now();
            loop {
                tick.tick().await;
                let Ok(_guard) = owner.operation.try_lock() else {
                    continue;
                };
                let phase = owner.status.borrow().0;
                match phase {
                    Phase::Ready => {
                        let Ok(Some(record)) = owner.read() else {
                            owner.publish(Phase::NeedsAttention, None);
                            continue;
                        };
                        let expired = record.deadline <= now()
                            || !matches!(owner.runtime.running(&record.id).await, Ok(true));
                        let changed = if egress_check.elapsed() >= Duration::from_secs(60)
                            && !record.manual
                            && !expired
                        {
                            egress_check = Instant::now();
                            !matches!(owner.provider.egress().await, Ok(ip) if ip == record.egress)
                        } else {
                            false
                        };
                        if expired || changed {
                            owner.recover_locked().await;
                        }
                    }
                    Phase::NeedsAttention => owner.resume_or_cleanup().await,
                    _ => {}
                }
            }
        });
        Ok(lifecycle)
    }

    pub fn status(&self) -> Status {
        let (phase, deadline) = *self.status.borrow();
        let phase = if phase == Phase::Ready && deadline.is_some_and(|end| end <= now()) {
            Phase::Stopping
        } else {
            phase
        };
        Status {
            phase,
            expires_at: deadline
                .map(|end| format!("in {} min", end.saturating_sub(now()).div_ceil(60))),
        }
    }

    fn publish(&self, phase: Phase, deadline: Option<u64>) {
        self.status.send_replace((phase, deadline));
    }

    pub fn bmc_host(&self) -> Ipv4Addr {
        self.provider.host()
    }

    pub fn submit(self: &Arc<Self>, action: ConsoleAction) -> bool {
        let start = !matches!(action, ConsoleAction::Stop);
        let Ok(guard) = Arc::clone(&self.operation).try_lock_owned() else {
            return false;
        };
        let phase = self.status().phase;
        if (start && !phase.can_start()) || (!start && !phase.can_stop()) {
            return false;
        }
        let owner = Arc::clone(self);
        eprintln!("Console {} requested", if start { "start" } else { "stop" });
        self.publish(
            if start {
                Phase::Starting
            } else {
                Phase::Stopping
            },
            None,
        );
        tokio::spawn(async move {
            let _guard = guard;
            let result = match action {
                ConsoleAction::Start => owner.start().await,
                ConsoleAction::Manual { username, password } => {
                    eprintln!("Manual console connection requested");
                    owner.start_manual(&username, &password).await
                }
                ConsoleAction::Stop => {
                    owner.recover_locked().await;
                    return;
                }
            };
            if let Err(error) = result {
                eprintln!("Console start failed: {error}");
                owner.recover_locked().await;
            }
        });
        true
    }

    async fn start(&self) -> Result<()> {
        if self.read()?.is_some() {
            return Err("unresolved prior session".into());
        }
        if self.provider.current().await?.is_some() {
            return Err("Scaleway already has a BMC session".into());
        }
        let egress = self.provider.egress().await?;
        let record = self.begin(egress, false)?;
        eprintln!("Requesting Scaleway BMC access for public IPv4 {egress}");
        self.provider.start(egress).await?;
        eprintln!("Scaleway accepted the console start request");
        let started = Instant::now();
        let mut last_state = "";
        let access = loop {
            let state = match self.provider.current().await? {
                Some(access) => match access.status.as_str() {
                    "created" => break access,
                    "creating" => "creating",
                    _ => return Err("Scaleway returned an unexpected BMC status".into()),
                },
                None => "not visible yet",
            };
            if state != last_state {
                eprintln!("Waiting for Scaleway BMC access: {state}");
                last_state = state;
            }
            if started.elapsed() > START_SETTLE {
                return Err(format!(
                    "Scaleway BMC readiness timed out after five minutes ({state})"
                )
                .into());
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        };
        self.launch_console(record, access).await
    }

    fn begin(&self, egress: Ipv4Addr, manual: bool) -> Result<Receipt> {
        let mut bytes = [0; 16];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| "session randomness unavailable")?;
        let record = Receipt {
            target: self.provider.target().into(),
            id: bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
            bmc_identity: None,
            deadline: now() + LIFETIME.as_secs(),
            egress,
            manual,
        };
        self.write(&record)?;
        Ok(record)
    }

    async fn start_manual(&self, username: &str, password: &str) -> Result<()> {
        if self.read()?.is_some() {
            return Err("unresolved prior session".into());
        }
        let record = self.begin(Ipv4Addr::UNSPECIFIED, true)?;
        self.start_runtime(&record, self.bmc_host(), (username, password))
            .await
    }

    async fn launch_console(&self, mut record: Receipt, access: Access) -> Result<()> {
        let host = self.provider.verify_console(&access)?;
        eprintln!("Scaleway BMC access is ready");
        record.bmc_identity = Some(access.identity()?);
        self.write(&record)?;
        self.start_runtime(&record, host, (&access.login, &access.password))
            .await
    }

    async fn start_runtime(
        &self,
        record: &Receipt,
        host: Ipv4Addr,
        credentials: (&str, &str),
    ) -> Result<()> {
        self.runtime
            .start(
                &record.id,
                credentials,
                host,
                record.deadline.saturating_sub(now()).max(1),
            )
            .await?;
        let started = Instant::now();
        let probe = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()?;
        loop {
            if !self.runtime.running(&record.id).await? {
                return Err("console container stopped".into());
            }
            if let Ok(response) = probe
                .get(format!("http://127.0.0.1:{}/", self.port))
                .send()
                .await
                && response.status().is_success()
            {
                break;
            }
            if started.elapsed() > Duration::from_secs(60) {
                return Err("console HTTP readiness timed out".into());
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        eprintln!("Console is ready");
        self.publish(Phase::Ready, Some(record.deadline));
        Ok(())
    }

    async fn recover(&self) {
        let _guard = self.operation.lock().await;
        self.resume_or_cleanup().await;
    }

    async fn resume_or_cleanup(&self) {
        if let Ok(Some(record)) = self.read()
            && !record.manual
            && record.bmc_identity.is_none()
            && record.deadline > now()
            && let Ok(Some(access)) = self.provider.current().await
        {
            if access.status == "creating" || access.status == "deleting" {
                self.publish(Phase::NeedsAttention, None);
                return;
            }
            if access.status == "created"
                && matches!(self.provider.egress().await, Ok(ip) if ip == record.egress)
            {
                self.publish(Phase::Starting, None);
                if let Err(error) = self.launch_console(record, access).await {
                    eprintln!("Late console session could not be resumed: {error}");
                    self.recover_locked().await;
                }
                return;
            }
        }
        self.recover_locked().await;
    }

    async fn recover_locked(&self) {
        let previous = self.status.borrow().0;
        self.publish(Phase::Stopping, None);
        match self.cleanup().await {
            Ok(()) => {
                if previous != Phase::Idle {
                    eprintln!("Console cleanup complete; state is Idle");
                }
                self.publish(Phase::Idle, None);
            }
            Err(error) => {
                if previous != Phase::NeedsAttention {
                    eprintln!("Console cleanup pending: {error}");
                }
                self.publish(Phase::NeedsAttention, None);
            }
        }
    }

    pub async fn reconcile_closed(&self) -> Result<()> {
        let _guard = self
            .operation
            .try_lock()
            .map_err(|_| "Console operation in progress. Retry shortly.")?;
        if !self.status().phase.can_reconcile() {
            return Err("The console is no longer waiting for reconciliation.".into());
        }
        let record = self
            .read()
            .map_err(|_| "Unable to validate the recovery receipt.")?
            .ok_or("The receipt is already cleared. Refresh the dashboard.")?;
        if record.manual || record.bmc_identity.is_some() {
            return Err("A known session must finish normal cleanup.".into());
        }
        // A missing session can be transient while the original Start is still settling.
        let earliest =
            record.deadline.saturating_sub(LIFETIME.as_secs()) + RECONCILE_GRACE.as_secs();
        if now() < earliest {
            return Err("The original start is still settling. Retry after 90 seconds.".into());
        }
        self.runtime
            .stop(&record.id)
            .await
            .map_err(|_| "Unable to verify local console cleanup.")?;
        if self
            .provider
            .current()
            .await
            .map_err(|_| "Unable to verify Scaleway session state.")?
            .is_some()
        {
            return Err(
                "Scaleway still reports a session. Close it in Scaleway before retrying.".into(),
            );
        }
        self.clear_receipt()
            .map_err(|_| "Unable to clear the recovery receipt.")?;
        eprintln!("Operator reconciliation verified a closed session; state is Idle");
        self.publish(Phase::Idle, None);
        Ok(())
    }

    async fn cleanup(&self) -> Result<()> {
        let Some(record) = self.read()? else {
            return Ok(());
        };
        self.runtime.stop(&record.id).await?;
        if record.manual {
            return self.clear_receipt();
        }
        if let Some(access) = self.provider.current().await? {
            if record.bmc_identity.as_deref() != Some(&access.identity()?) {
                return Err("BMC session ownership is ambiguous; reconcile in Scaleway".into());
            }
            if access.status != "deleting" {
                self.provider.stop().await?;
            }
            if self.provider.current().await?.is_some() {
                return Err("waiting for Scaleway revocation".into());
            }
        }
        // An interrupted POST may still be executing when the first GET returns 404.
        if record.bmc_identity.is_none() && record.deadline > now() {
            return Err("unconfirmed Scaleway start; waiting before clearing the receipt".into());
        }
        self.clear_receipt()
    }

    fn clear_receipt(&self) -> Result<()> {
        fs::remove_file(self.directory.join("session.json"))?;
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }

    fn read(&self) -> Result<Option<Receipt>> {
        let receipt = match fs::read(self.directory.join("session.json")) {
            Ok(bytes) => serde_json::from_slice::<Receipt>(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if receipt.target != self.provider.target() || !valid_id(&receipt.id) {
            return Err("session receipt does not match the configured target".into());
        }
        Ok(Some(receipt))
    }

    fn write(&self, record: &Receipt) -> Result<()> {
        let staging = self.directory.join("session.tmp");
        let mut file = OpenOptions::new()
            .write(true)
            .truncate(true)
            .create(true)
            .mode(0o600)
            .open(&staging)?;
        file.write_all(&serde_json::to_vec(record)?)?;
        file.sync_all()?;
        fs::rename(staging, self.directory.join("session.json"))?;
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::State,
        http::StatusCode,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::SeqCst};

    #[derive(Default)]
    struct Fixture {
        bmc: AtomicU8,
        deletes: AtomicUsize,
        lose_start_response: AtomicBool,
        reject_delete_once: AtomicBool,
    }

    async fn get_bmc(State(state): State<Arc<Fixture>>) -> (StatusCode, Json<Value>) {
        match state.bmc.load(SeqCst) {
            0 => (StatusCode::NOT_FOUND, Json(json!(null))),
            state => (
                StatusCode::OK,
                Json(json!({
                    "url": "https://192.0.2.10",
                    "login": if state == 3 {"replacement"} else {"temporary"},
                    "password": "fixture-password",
                    "expires_at": "2030-01-01T04:30:00Z",
                    "status": "created",
                })),
            ),
        }
    }

    async fn start_bmc(State(state): State<Arc<Fixture>>, Json(body): Json<Value>) -> StatusCode {
        assert_eq!(body, json!({"ip":"8.8.8.8"}));
        state.bmc.store(1, SeqCst);
        if state.lose_start_response.swap(false, SeqCst) {
            StatusCode::BAD_GATEWAY
        } else {
            StatusCode::NO_CONTENT
        }
    }

    async fn delete_bmc(State(state): State<Arc<Fixture>>) -> StatusCode {
        if state.reject_delete_once.swap(false, SeqCst) {
            return StatusCode::SERVICE_UNAVAILABLE;
        }
        state.deletes.fetch_add(1, SeqCst);
        state.bmc.store(0, SeqCst);
        StatusCode::NO_CONTENT
    }

    #[tokio::test]
    async fn failed_console_revokes_owned_access_but_ambiguous_access_is_preserved() {
        let fixture = Arc::new(Fixture::default());
        let provider_routes = Router::new()
            .route("/bmc", get(get_bmc).post(start_bmc).delete(delete_bmc))
            .route("/ip", get(|| async { "8.8.8.8" }))
            .with_state(fixture.clone());
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", tcp.local_addr().unwrap());
        let provider_task =
            tokio::spawn(async move { axum::serve(tcp, provider_routes).await.unwrap() });

        let dir = env::temp_dir().join(format!("idrac-lifecycle-{}", std::process::id()));
        fs::DirBuilder::new().create(&dir).unwrap();
        let socket = dir.join("podman.sock");
        let routes = Router::new()
            .route(
                "/v4.0.0/libpod/containers/{name}/json",
                get(|| async { StatusCode::NOT_FOUND }),
            )
            .route(
                "/v4.0.0/libpod/secrets/create",
                post(|| async { StatusCode::OK }),
            )
            .route(
                "/v4.0.0/libpod/secrets/{name}",
                axum::routing::delete(|| async { StatusCode::NOT_FOUND }),
            )
            .route(
                "/v4.0.0/libpod/containers/create",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body["portmappings"][0]["host_ip"], "127.0.0.1");
                    assert_eq!(body["env"]["IDRAC_HOST"], "192.0.2.10");
                    assert!(!body.to_string().contains("fixture-password"));
                    StatusCode::INTERNAL_SERVER_ERROR
                }),
            );
        let unix = tokio::net::UnixListener::bind(&socket).unwrap();
        let runtime_task = tokio::spawn(async move { axum::serve(unix, routes).await.unwrap() });

        let mut provider = Provider::new(
            "fr-par-1",
            1,
            "fixture".parse().unwrap(),
            "192.0.2.10".parse().unwrap(),
        )
        .unwrap();
        provider.use_fixture(&origin);
        let owner = Lifecycle {
            provider,
            runtime: Runtime::new(socket, format!("fixture@sha256:{}", "a".repeat(64)), 5800)
                .unwrap(),
            directory: dir.clone(),
            status: watch::Sender::new((Phase::Idle, None)),
            operation: Arc::new(Mutex::new(())),
            port: 5800,
            _lock: File::open(&dir).unwrap(),
        };

        // Owned access is revoked when container creation fails.
        assert!(owner.start().await.is_err());
        assert!(owner.read().unwrap().unwrap().bmc_identity.is_some());
        fixture.reject_delete_once.store(true, SeqCst);
        assert!(owner.cleanup().await.is_err());
        assert!(owner.read().unwrap().is_some());
        owner.cleanup().await.unwrap();
        assert_eq!(fixture.deletes.load(SeqCst), 1);
        assert!(owner.read().unwrap().is_none());

        // A pre-existing manual session never receives a Start or Delete.
        fixture.bmc.store(3, SeqCst);
        assert!(owner.start().await.is_err());
        assert!(owner.read().unwrap().is_none());
        assert_eq!(fixture.deletes.load(SeqCst), 1);

        // A recovered receipt cannot revoke a replacement.
        let record = Receipt {
            target: owner.provider.target().into(),
            id: "c".repeat(32),
            bmc_identity: Some("different".into()),
            deadline: now() + 1800,
            egress: "8.8.8.8".parse().unwrap(),
            manual: false,
        };
        owner.write(&record).unwrap();
        assert!(owner.cleanup().await.is_err());
        assert_eq!(fixture.deletes.load(SeqCst), 1);

        // A start may take effect even if its response is lost.
        fs::remove_file(dir.join("session.json")).unwrap();
        fixture.bmc.store(0, SeqCst);
        fixture.lose_start_response.store(true, SeqCst);
        assert!(owner.start().await.is_err());
        assert!(owner.read().unwrap().unwrap().bmc_identity.is_none());
        assert!(owner.cleanup().await.is_err());
        assert_eq!(fixture.deletes.load(SeqCst), 1);
        assert_eq!(fixture.bmc.load(SeqCst), 1);

        owner.publish(Phase::NeedsAttention, None);
        assert!(owner.reconcile_closed().await.is_err());
        let mut pending = owner.read().unwrap().unwrap();
        pending.deadline -= RECONCILE_GRACE.as_secs() + 1;
        owner.write(&pending).unwrap();
        assert!(owner.reconcile_closed().await.is_err());
        assert_eq!(fixture.deletes.load(SeqCst), 1);
        fixture.bmc.store(0, SeqCst);
        owner.reconcile_closed().await.unwrap();
        assert!(owner.read().unwrap().is_none());
        assert!(owner.status().phase.can_start());
        assert_eq!(fixture.deletes.load(SeqCst), 1);

        // An open session discovered after an uncertain start can be resumed.
        owner.write(&pending).unwrap();
        fixture.bmc.store(1, SeqCst);
        owner.resume_or_cleanup().await;
        assert_eq!(fixture.deletes.load(SeqCst), 2);
        assert!(owner.read().unwrap().is_none());

        // A manually opened provider session survives local console cleanup.
        fixture.bmc.store(3, SeqCst);
        assert!(
            owner
                .start_manual("operator", "manual-fixture")
                .await
                .is_err()
        );
        let manual = owner.read().unwrap().unwrap();
        assert!(manual.manual);
        let receipt = fs::read_to_string(dir.join("session.json")).unwrap();
        assert!(!receipt.contains("manual-fixture"));
        owner.resume_or_cleanup().await;
        assert!(owner.read().unwrap().is_none());
        assert_eq!(fixture.bmc.load(SeqCst), 3);
        assert_eq!(fixture.deletes.load(SeqCst), 2);

        provider_task.abort();
        runtime_task.abort();
        fs::remove_dir_all(dir).unwrap();
    }
}
