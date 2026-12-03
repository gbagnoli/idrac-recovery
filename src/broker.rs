use std::{io, path::Path, time::Duration};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Status,
    Start,
    Stop,
}

#[derive(Deserialize)]
pub struct Status {
    pub phase: Phase,
    pub expires_at: Option<String>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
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
        matches!(self, Self::Starting | Self::Ready)
    }

    pub fn ready(&self) -> bool {
        *self == Self::Ready
    }
}

pub async fn request(socket: &Path, action: Action) -> io::Result<Status> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut stream = UnixStream::connect(socket).await?;
        stream.write_all(&serde_json::to_vec(&action)?).await?;
        stream.shutdown().await?;
        let mut response = Vec::new();
        stream.take(4097).read_to_end(&mut response).await?;
        if response.len() > 4096 {
            return Err(io::Error::other("controller response too large"));
        }
        Ok(serde_json::from_slice(&response)?)
    })
    .await
    .map_err(io::Error::other)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    #[tokio::test]
    async fn sends_only_the_action_and_decodes_status() {
        let path =
            std::env::temp_dir().join(format!("idrac-broker-test-{}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let server = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut input = Vec::new();
            stream.read_to_end(&mut input).await.unwrap();
            assert_eq!(input, br#""start""#);
            stream.write_all(br#"{"phase":"starting"}"#).await.unwrap();
        };
        let (response, ()) = tokio::join!(request(&path, Action::Start), server);
        std::fs::remove_file(path).unwrap();
        assert!(response.unwrap().phase == Phase::Starting);
    }
}
