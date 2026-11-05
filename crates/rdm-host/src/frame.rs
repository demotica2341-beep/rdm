//! Native Messaging framing: a 32-bit length in native byte order, then that
//! many bytes of UTF-8 JSON.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Largest message we accept from the browser. Ours are a few hundred bytes;
/// the cap keeps a bad length from allocating gigabytes.
pub const MAX_IN: usize = 1 << 20;

/// Chrome refuses host-to-browser messages over 1 MiB.
pub const MAX_OUT: usize = 1 << 20;

/// Reads one message. `Ok(None)` means the browser closed the pipe between
/// messages, which is the normal way a session ends.
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        let n = r.read(&mut len[got..]).await?;
        if n == 0 {
            return if got == 0 {
                Ok(None)
            } else {
                Err(io::ErrorKind::UnexpectedEof.into())
            };
        }
        got += n;
    }
    let len = u32::from_ne_bytes(len) as usize;
    if len > MAX_IN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("message of {len} bytes exceeds the {MAX_IN}-byte limit"),
        ));
    }
    let mut buf = vec![0; len];
    r.read_exact(&mut buf).await?;
    Ok(Some(buf))
}

/// Writes one message and flushes it.
pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, msg: &[u8]) -> io::Result<()> {
    if msg.len() > MAX_OUT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("message of {} bytes exceeds the {MAX_OUT}-byte limit", msg.len()),
        ));
    }
    let len = u32::try_from(msg.len()).expect("checked above");
    w.write_all(&len.to_ne_bytes()).await?;
    w.write_all(msg).await?;
    w.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, br#"{"a":1}"#).await.unwrap();
        write_frame(&mut buf, b"").await.unwrap();
        let mut r = buf.as_slice();
        assert_eq!(read_frame(&mut r).await.unwrap().unwrap(), br#"{"a":1}"#);
        assert_eq!(read_frame(&mut r).await.unwrap().unwrap(), b"");
        assert!(read_frame(&mut r).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_oversized_length_without_allocating() {
        let bytes = u32::MAX.to_ne_bytes();
        let err = read_frame(&mut bytes.as_slice()).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn truncated_input_is_an_error() {
        let mut half_len = &[5u8, 0][..];
        assert!(read_frame(&mut half_len).await.is_err());
        let mut buf = 10u32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"short");
        assert!(read_frame(&mut buf.as_slice()).await.is_err());
    }

    #[tokio::test]
    async fn refuses_to_send_oversized() {
        let big = vec![b'x'; MAX_OUT + 1];
        assert!(write_frame(&mut Vec::new(), &big).await.is_err());
    }
}
