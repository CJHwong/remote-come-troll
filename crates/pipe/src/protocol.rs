//! The pipe wire contract.
//!
//! The ALPN and magic byte were bumped for the enrollment protocol. An older
//! client cannot reach the privileged listener at all, which is the safe
//! direction: it must update the phone app and pair again.
//!
//! Each stream starts with the magic and one length-prefixed JSON greeting:
//! either a device token (an already enrolled phone) or a single-use pairing
//! code (a phone scanning the current code). The studio answers with its own
//! greeting and then the stream becomes an opaque HTTP byte relay.

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const ALPN: &[u8] = b"rc-troll-pipe/2";
pub const HANDSHAKE: [u8; 5] = *b"rctp2";
const MAX_GREETING: usize = 1024;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Hello {
    /// The device token issued by a previous enrollment.
    #[serde(default)]
    pub token: String,
    /// The single-use pairing code shown by the studio.
    #[serde(default)]
    pub code: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    /// Present only when the studio issued a new device token.
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub error: String,
}

pub async fn write_greeting<T: AsyncWrite + Unpin>(
    stream: &mut T,
    value: &impl Serialize,
) -> Result<()> {
    let data = serde_json::to_vec(value)?;
    if data.is_empty() || data.len() > MAX_GREETING {
        bail!("greeting is too large");
    }
    stream.write_all(&(data.len() as u16).to_be_bytes()).await?;
    stream.write_all(&data).await?;
    Ok(())
}

pub async fn read_greeting<T: AsyncRead + Unpin>(stream: &mut T) -> Result<Vec<u8>> {
    let mut length = [0u8; 2];
    stream.read_exact(&mut length).await?;
    let length = u16::from_be_bytes(length) as usize;
    if length == 0 || length > MAX_GREETING {
        bail!("invalid greeting length");
    }
    let mut data = vec![0u8; length];
    stream.read_exact(&mut data).await?;
    Ok(data)
}

/// How both ends notice a dead path. iroh keeps the relay path open as a backup and moves a
/// connection onto it only when the direct path is abandoned, and it abandons a path only when
/// that path's idle timer fires: 15 s by default, with a 5 s heartbeat. The phone and the studio
/// machine share a Wi-Fi network that drops traffic between them for 20 to 45 s at a time while
/// both still reach the internet, so every request stalled for the whole drop. A 1 s heartbeat
/// and a 3 s idle limit move a connection onto the relay about 3 s into a drop. The relay path
/// keeps iroh's own 30 s limit.
///
/// The whole connection closes after 8 s without a packet on any path. With heartbeats every
/// second on every path, only a connection whose peer is gone goes that quiet: a studio machine
/// that restarted, or a phone whose app was frozen. At noq's default of 30 s, the phone kept
/// sending every request into such a connection for half a minute.
pub fn transport() -> iroh::endpoint::QuicTransportConfig {
    iroh::endpoint::QuicTransportConfig::builder()
        .max_idle_timeout(Some(
            Duration::from_secs(8)
                .try_into()
                .expect("8 s is a valid idle timeout"),
        ))
        .default_path_keep_alive_interval(Duration::from_secs(1))
        .default_path_max_idle_timeout(Duration::from_secs(3))
        .keep_alive_interval(Duration::from_secs(2))
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_greeting_round_trips_and_an_oversized_one_is_refused() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        write_greeting(
            &mut client,
            &Hello {
                token: "a".into(),
                code: String::new(),
            },
        )
        .await
        .unwrap();
        let data = read_greeting(&mut server).await.unwrap();
        let hello: Hello = serde_json::from_slice(&data).unwrap();
        assert_eq!(hello.token, "a");
        let mut bad = vec![0xffu8; 2];
        bad.extend(std::iter::repeat_n(b'x', MAX_GREETING + 1));
        let (mut client, mut server) = tokio::io::duplex(4096);
        client.write_all(&bad).await.unwrap();
        assert!(read_greeting(&mut server).await.is_err());
    }
}
