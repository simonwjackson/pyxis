//! Bounded length-prefixed JSON frames on one QUIC stream.
//!
//! A frame is a big-endian u32 length and that many bytes of JSON. A frame above
//! [`MAX_FRAME`] is refused before it is read, so a peer cannot make this core allocate
//! without bound. An early end of stream is an error.

use std::io;

use serde::{de::DeserializeOwned, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// A record value is at most 256 KiB; base64 and fields stay well inside this.
pub const MAX_FRAME: usize = 1024 * 1024;

pub async fn send<W: AsyncWrite + Unpin>(writer: &mut W, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame too large",
        ));
    }
    writer.write_u32(bytes.len() as u32).await?;
    writer.write_all(&bytes).await
}

pub async fn receive<R: AsyncRead + Unpin, T: DeserializeOwned>(reader: &mut R) -> io::Result<T> {
    let length = reader.read_u32().await? as usize;
    if length > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_round_trip_and_oversized_frames_are_refused() {
        let (mut a, mut b) = tokio::io::duplex(64 * 1024);
        send(&mut a, &serde_json::json!({ "hello": 1 }))
            .await
            .unwrap();
        let value: serde_json::Value = receive(&mut b).await.unwrap();
        assert_eq!(value["hello"], 1);
        a.write_u32((MAX_FRAME + 1) as u32).await.unwrap();
        let result: io::Result<serde_json::Value> = receive(&mut b).await;
        assert!(result.is_err());
    }
}
