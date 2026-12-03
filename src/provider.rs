use std::{net::Ipv4Addr, time::Duration};

use reqwest::{Client, Method, StatusCode, Url, header::HeaderValue};
use serde::Deserialize;
use serde_json::json;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct Provider {
    client: Client,
    endpoint: String,
    token: HeaderValue,
    host: Ipv4Addr,
    egress_url: String,
}

#[derive(Deserialize)]
pub struct Access {
    pub status: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub login: String,
    #[serde(default)]
    pub password: String,
    pub expires_at: Option<String>,
}

impl Access {
    pub fn identity(&self) -> Result<String> {
        let expiry = self.expires_at.as_deref().filter(|value| !value.is_empty());
        if self.login.is_empty() || self.url.is_empty() || expiry.is_none() {
            return Err("Scaleway did not return a session identity".into());
        }
        let bytes = serde_json::to_vec(&(&self.url, &self.login, expiry))?;
        Ok(ring::digest::digest(&ring::digest::SHA256, &bytes)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }
}

impl Provider {
    pub fn new(zone: &str, server: u64, mut token: HeaderValue, host: Ipv4Addr) -> Result<Self> {
        if !matches!(zone, "fr-par-1" | "fr-par-2" | "nl-ams-1") || server == 0 {
            return Err("invalid Dedibox server or zone".into());
        }
        token.set_sensitive(true);
        Ok(Self {
            client: Client::builder()
                .timeout(Duration::from_secs(8))
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()?,
            endpoint: format!(
                "https://api.scaleway.com/dedibox/v1/zones/{zone}/servers/{server}/bmc-access"
            ),
            token,
            host,
            egress_url: "https://api.ipify.org".into(),
        })
    }

    pub fn target(&self) -> &str {
        &self.endpoint
    }

    fn request(&self, method: Method) -> reqwest::RequestBuilder {
        self.client
            .request(method, &self.endpoint)
            .header("x-auth-token", self.token.clone())
    }

    pub async fn current(&self) -> Result<Option<Access>> {
        let response = self.request(Method::GET).send().await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        require_success(response.status())?;
        Ok(Some(response.json().await?))
    }

    pub async fn start(&self, ip: Ipv4Addr) -> Result<()> {
        let response = self
            .request(Method::POST)
            .json(&json!({"ip": ip}))
            .send()
            .await?;
        require_success(response.status())
    }

    pub async fn stop(&self) -> Result<()> {
        let response = self.request(Method::DELETE).send().await?;
        if response.status() != StatusCode::NOT_FOUND {
            require_success(response.status())?;
        }
        Ok(())
    }

    pub async fn egress(&self) -> Result<Ipv4Addr> {
        let response = self.client.get(&self.egress_url).send().await?;
        require_success(response.status())?;
        let ip = response.text().await?.trim().parse::<Ipv4Addr>()?;
        let [first, second, ..] = ip.octets();
        if ip.is_private()
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_documentation()
            || first == 0
            || first >= 224
            || (first == 100 && (64..=127).contains(&second))
        {
            return Err("egress lookup did not return a public IPv4 address".into());
        }
        Ok(ip)
    }

    pub fn verify_console(&self, access: &Access) -> Result<Ipv4Addr> {
        let url = Url::parse(&access.url)?;
        if url.scheme() != "https"
            || url
                .host_str()
                .and_then(|host| host.parse::<Ipv4Addr>().ok())
                != Some(self.host)
            || url.port_or_known_default() != Some(443)
            || !url.username().is_empty()
            || url.password().is_some()
            || access.password.is_empty()
        {
            return Err("unexpected BMC endpoint or missing credential".into());
        }
        Ok(self.host)
    }
}

fn require_success(status: StatusCode) -> Result<()> {
    if !status.is_success() {
        return Err(format!("upstream returned HTTP {status}").into());
    }
    Ok(())
}

#[cfg(test)]
impl Provider {
    pub fn use_fixture(&mut self, origin: &str) {
        self.endpoint = format!("{origin}/bmc");
        self.egress_url = format!("{origin}/ip");
    }
}
