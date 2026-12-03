use std::{
    error::Error,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::http::HeaderMap;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::{digest, signature};
use serde::Deserialize;

pub struct Access {
    client: reqwest::Client,
    issuer: String,
    audience: String,
    email: String,
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: String,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: Vec<String>,
    email: String,
    exp: u64,
    nbf: Option<u64>,
}

#[derive(Deserialize)]
struct Keys {
    keys: Vec<Key>,
}

#[derive(Deserialize)]
struct Key {
    kid: String,
    kty: String,
    n: String,
    e: String,
}

impl Access {
    pub fn new(issuer: String, audience: String, email: String) -> Result<Self, Box<dyn Error>> {
        if audience.is_empty() || email.is_empty() {
            return Err("Access audience and email are required".into());
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            client,
            issuer,
            audience,
            email,
        })
    }

    pub async fn authorize(&self, headers: &HeaderMap) -> Option<String> {
        let mut values = headers.get_all("cf-access-jwt-assertion").iter();
        let token = values.next()?.to_str().ok()?;
        if values.next().is_some() || token.len() > 8192 {
            return None;
        }
        let (signed, sig) = token.rsplit_once('.')?;
        let (header, claims) = signed.split_once('.')?;
        let header: Header = serde_json::from_slice(&B64.decode(header).ok()?).ok()?;
        if header.alg != "RS256" {
            return None;
        }
        let claims: Claims = serde_json::from_slice(&B64.decode(claims).ok()?).ok()?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        if claims.iss != self.issuer
            || !claims.aud.contains(&self.audience)
            || claims.email != self.email
            || claims.exp <= now
            || claims.nbf.is_some_and(|nbf| nbf > now)
        {
            return None;
        }
        let keys: Keys = self
            .client
            .get(format!("{}/cdn-cgi/access/certs", self.issuer))
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json()
            .await
            .ok()?;
        let mut keys = keys
            .keys
            .iter()
            .filter(|key| key.kty == "RSA" && key.kid == header.kid);
        let key = keys.next()?;
        if keys.next().is_some() {
            return None;
        }
        signature::RsaPublicKeyComponents {
            n: B64.decode(&key.n).ok()?,
            e: B64.decode(&key.e).ok()?,
        }
        .verify(
            &signature::RSA_PKCS1_2048_8192_SHA256,
            signed.as_bytes(),
            &B64.decode(sig).ok()?,
        )
        .ok()?;
        Some(B64.encode(digest::digest(&digest::SHA256, token.as_bytes())))
    }
}
