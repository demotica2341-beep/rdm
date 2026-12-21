//! The pipe between `rdm-host` and the background service.
//!
//! The browser starts `rdm-host` and ends it when it closes. If the service
//! runs, `rdm-host` only passes the browser's messages on to it, and the
//! service keeps the downloads. The messages hold login cookies, so they go
//! over a pipe only this user can write to: a named pipe with a random name
//! on Windows, a socket with owner-only permissions elsewhere. The first
//! message is a [`Hello`]; until it arrives the service says nothing.

use std::io;

use anyhow::{Context, Result};
use rdm_library::Library;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::frame::{read_frame, write_frame};
use crate::host::Hub;
use crate::system;

/// Introduces an `rdm-host` to the service.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hello {
    /// The browser's window, for the folder window to open in front of.
    parent_window: Option<isize>,
}

#[cfg(windows)]
mod pipe {
    use super::*;
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};

    pub type Client = NamedPipeClient;

    /// Accepts connections from `rdm-host`.
    pub struct Listener {
        address: String,
        next: NamedPipeServer,
    }

    impl Listener {
        pub fn bind(lib: &Library) -> Result<Self> {
            let mut random = [0u8; 16];
            getrandom::fill(&mut random).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
            let address = format!(r"\\.\pipe\rdm-{:032x}", u128::from_ne_bytes(random));
            // Windows lets only this user (and administrators) write to it.
            let next = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&address)
                .context("opening the service's pipe")?;
            lib.set_service_address(&address)?;
            Ok(Self { address, next })
        }

        pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
            self.next.connect().await?;
            let next = ServerOptions::new().create(&self.address)?;
            Ok(std::mem::replace(&mut self.next, next))
        }
    }

    pub async fn connect(address: &str) -> io::Result<Client> {
        const ERROR_PIPE_BUSY: i32 = 231;
        for _ in 0..50 {
            match ClientOptions::new().open(address) {
                // Another browser is connecting this instant.
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                other => return other,
            }
        }
        Err(io::ErrorKind::TimedOut.into())
    }
}

#[cfg(unix)]
mod pipe {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::{UnixListener, UnixStream};

    pub type Client = UnixStream;

    /// Accepts connections from `rdm-host`.
    pub struct Listener(UnixListener);

    impl Listener {
        pub fn bind(lib: &Library) -> Result<Self> {
            // Only one service runs, so an old socket is a leftover.
            let path = lib.dir().join("service.sock");
            let _ = std::fs::remove_file(&path);
            let l = UnixListener::bind(&path).with_context(|| format!("opening {}", path.display()))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            lib.set_service_address(&path.display().to_string())?;
            Ok(Self(l))
        }

        pub async fn accept(&mut self) -> io::Result<UnixStream> {
            Ok(self.0.accept().await?.0)
        }
    }

    pub async fn connect(address: &str) -> io::Result<Client> {
        UnixStream::connect(address).await
    }
}

pub use pipe::{Client, Listener};

/// The service's side of one connection: waits for the greeting, then runs
/// a browser session.
pub async fn serve_client<S>(hub: Hub, stream: S) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut reader, writer) = tokio::io::split(stream);
    let Some(frame) = read_frame(&mut reader).await? else {
        return Ok(());
    };
    let hello: Hello = serde_json::from_slice(&frame).context("unreadable greeting")?;
    let picker = hello.parent_window.map(|w| system::folder_picker(Some(w)));
    hub.session(reader, writer, picker).await
}

/// Connects to the running service.
pub async fn connect(lib: &Library, parent_window: Option<isize>) -> Result<Client> {
    let address = lib
        .service_address()
        .context("the background service isn't running")?;
    let mut c = pipe::connect(&address)
        .await
        .context("connecting to the background service")?;
    write_frame(&mut c, &serde_json::to_vec(&Hello { parent_window })?).await?;
    Ok(c)
}

/// Passes messages between the browser and the service until one of them
/// closes.
pub async fn relay<R, W>(mut reader: R, mut writer: W, service: Client) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (mut from, mut to) = tokio::io::split(service);
    tokio::select! {
        r = tokio::io::copy(&mut reader, &mut to) => r.map(drop),
        r = tokio::io::copy(&mut from, &mut writer) => r.map(drop),
    }
}
