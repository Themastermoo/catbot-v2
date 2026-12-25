//! The private channel between a running turn and its helper: a Unix socket in a folder only this
//! user can open; on Windows, a port on 127.0.0.1 behind a one-time token.

#[cfg(unix)]
pub use unix::{accept, connect, open};
#[cfg(not(unix))]
pub use windows::{accept, connect, open};

#[cfg(unix)]
mod unix {
    use std::path::{Path, PathBuf};
    use tokio::net::{UnixListener, UnixStream};

    pub fn open(dir: &Path) -> std::io::Result<(PathBuf, UnixListener)> {
        let socket = dir.join("approve.sock");
        let listener = UnixListener::bind(&socket)?;
        Ok((socket, listener))
    }

    pub async fn accept(listener: &mut UnixListener) -> Option<UnixStream> {
        listener.accept().await.ok().map(|(stream, _)| stream)
    }

    pub async fn connect(socket: &Path) -> Option<UnixStream> {
        UnixStream::connect(socket).await.ok()
    }
}

#[cfg(not(unix))]
mod windows {
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    pub struct Listener {
        listener: TcpListener,
        token: String,
    }

    pub fn open(dir: &Path) -> std::io::Result<(PathBuf, Listener)> {
        let bound = std::net::TcpListener::bind("127.0.0.1:0")?;
        bound.set_nonblocking(true)?;
        let addr = bound.local_addr()?;
        let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let file = dir.join("approve.door");
        engine_kit::write_private(&file, format!("{addr}\n{token}\n").as_bytes())?;
        Ok((file, Listener { listener: TcpListener::from_std(bound)?, token }))
    }

    /// The next one that knows the token; others are dropped.
    pub async fn accept(door: &mut Listener) -> Option<TcpStream> {
        loop {
            let (mut stream, _) = door.listener.accept().await.ok()?;
            let mut said = vec![0u8; door.token.len() + 1];
            let read = tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut said)).await;
            if matches!(read, Ok(Ok(_))) && said[..door.token.len()] == *door.token.as_bytes() && said[door.token.len()] == b'\n' {
                return Some(stream);
            }
        }
    }

    pub async fn connect(file: &Path) -> Option<TcpStream> {
        let text = std::fs::read_to_string(file).ok()?;
        let mut lines = text.lines();
        let (addr, token) = (lines.next()?, lines.next()?);
        let mut stream = TcpStream::connect(addr).await.ok()?;
        stream.write_all(format!("{token}\n").as_bytes()).await.ok()?;
        Some(stream)
    }
}
