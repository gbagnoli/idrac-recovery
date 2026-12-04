use std::{net::Ipv4Addr, path::PathBuf, time::Duration};

use reqwest::{Client, Method, StatusCode};
use serde::Deserialize;
use serde_json::json;

use crate::provider::{Access, Result};

pub struct Runtime {
    client: Client,
    image: String,
    port: u16,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Inspect {
    id: String,
    config: Config,
    state: ContainerState,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Config {
    labels: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContainerState {
    running: bool,
}

const OWNER: &str = "io.skillet.idrac-recovery.session";

fn name(id: &str, suffix: &str) -> String {
    format!("idrac-recovery-{id}{suffix}")
}

impl Runtime {
    pub fn new(socket: PathBuf, image: String, port: u16) -> Result<Self> {
        let versioned = if let Some((repository, digest)) = image.split_once("@sha256:") {
            !repository.is_empty()
                && digest.len() == 64
                && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        } else {
            image.rsplit('/').next().is_some_and(|component| {
                component.split_once(':').is_some_and(|(name, tag)| {
                    !name.is_empty() && !tag.is_empty() && !tag.contains(':')
                })
            })
        };
        if !versioned || port == 0 {
            return Err(
                "console image must have an explicit tag or SHA-256 digest and a valid port".into(),
            );
        }
        Ok(Self {
            client: Client::builder()
                .unix_socket(socket)
                .timeout(Duration::from_secs(8))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            image,
            port,
        })
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("http://localhost/v4.0.0/libpod/{path}"))
    }

    pub async fn require_rootless(&self) -> Result<()> {
        let info: serde_json::Value = self
            .request(Method::GET, "info")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if info["host"]["security"]["rootless"].as_bool() != Some(true) {
            return Err("Podman socket must belong to a dedicated rootless runtime".into());
        }
        Ok(())
    }

    async fn inspect(&self, session: &str) -> Result<Option<Inspect>> {
        let response = self
            .request(
                Method::GET,
                &format!("containers/{}/json", name(session, "")),
            )
            .send()
            .await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let container: Inspect = response.error_for_status()?.json().await?;
        if container.config.labels.get(OWNER).map(String::as_str) != Some(session)
            || container.id.len() != 64
            || !container.id.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("refusing an unrelated console container".into());
        }
        Ok(Some(container))
    }

    pub async fn start(
        &self,
        session: &str,
        access: &Access,
        host: Ipv4Addr,
        timeout: u64,
    ) -> Result<()> {
        for (suffix, value) in [("-user", &access.login), ("-password", &access.password)] {
            self.request(Method::POST, "secrets/create")
                .query(&[("name", name(session, suffix))])
                .body(value.clone())
                .send()
                .await?
                .error_for_status()?;
        }
        self.request(Method::POST, "containers/create").json(&json!({
            "name": name(session, ""),
            "image": self.image,
            "labels": {OWNER: session},
            "env": {"IDRAC_HOST": host.to_string()},
            "httpproxy": false,
            "secret_env": {"IDRAC_USER": name(session, "-user"), "IDRAC_PASSWORD": name(session, "-password")},
            "portmappings": [{"host_ip":"127.0.0.1", "host_port":self.port, "container_port":5800, "protocol":"tcp"}],
            "timeout": timeout,
                "stop_timeout": 2,
            "log_configuration": {"driver": "none"},
            "image_volume_mode": "tmpfs",
        })).send().await?.error_for_status()?;
        let container = self
            .inspect(session)
            .await?
            .ok_or("console disappeared after creation")?;
        self.request(Method::POST, &format!("containers/{}/start", container.id))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    pub async fn running(&self, session: &str) -> Result<bool> {
        Ok(self
            .inspect(session)
            .await?
            .is_some_and(|container| container.state.running))
    }

    pub async fn stop(&self, session: &str) -> Result<()> {
        if let Some(container) = self.inspect(session).await? {
            self.delete(&format!("containers/{}?force=true&v=true", container.id))
                .await?;
        }
        for suffix in ["-user", "-password"] {
            self.delete(&format!("secrets/{}", name(session, suffix)))
                .await?;
        }
        Ok(())
    }

    async fn delete(&self, path: &str) -> Result<()> {
        let response = self.request(Method::DELETE, path).send().await?;
        if response.status() != StatusCode::NOT_FOUND {
            response.error_for_status()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::{SecureRandom, SystemRandom};

    #[test]
    fn accepts_explicit_tags_and_existing_digests() {
        for image in [
            "docker.io/domistyle/idrac6:latest".to_string(),
            format!("docker.io/domistyle/idrac6@sha256:{}", "a".repeat(64)),
        ] {
            assert!(Runtime::new("/tmp/fixture.sock".into(), image, 5800).is_ok());
        }
        assert!(
            Runtime::new(
                "/tmp/fixture.sock".into(),
                "localhost:5000/idrac6".into(),
                5800
            )
            .is_err()
        );
    }

    #[tokio::test]
    #[ignore = "requires a disposable Podman socket, a pre-pulled running fixture image, and a free port"]
    async fn real_podman_starts_and_removes_owned_container() {
        let runtime = Runtime::new(
            std::env::var("TEST_PODMAN_SOCKET").unwrap().into(),
            std::env::var("TEST_CONSOLE_IMAGE").unwrap(),
            std::env::var("TEST_CONSOLE_PORT").unwrap().parse().unwrap(),
        )
        .unwrap();
        runtime.require_rootless().await.unwrap();
        let mut bytes = [0; 16];
        SystemRandom::new().fill(&mut bytes).unwrap();
        let session: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let access = Access {
            status: "created".into(),
            url: "https://192.0.2.10".into(),
            login: "fixture-user".into(),
            password: "fixture-password".into(),
            expires_at: None,
        };
        let started = runtime
            .start(&session, &access, "192.0.2.10".parse().unwrap(), 10)
            .await;
        let running = runtime.running(&session).await;
        let inspect = runtime
            .request(
                Method::GET,
                &format!("containers/{}/json", name(&session, "")),
            )
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let cleanup = runtime.stop(&session).await;
        started.unwrap();
        assert!(running.unwrap());
        cleanup.unwrap();
        assert!(!inspect.contains("fixture-password"));
        assert!(!runtime.running(&session).await.unwrap());
    }
}
