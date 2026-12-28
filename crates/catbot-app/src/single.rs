//! Single-instance loopback door (`127.0.0.1:8797`, distinct from Catbot V1's `:8787`).
//!
//! When a second `catbot-v2` launch starts, it asks the already-running instance to show and focus
//! its window, then exits cleanly instead of opening a duplicate window.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use tao::event_loop::EventLoopProxy;

use crate::AppEvent;

/// Loopback control door for single-instance focus handoff (V1 uses `:8787`, V2 uses `:8797`).
pub const SINGLE_DOOR: &str = "127.0.0.1:8797";

fn allow_multiple() -> bool {
    std::env::var("CATBOT_V2_ALLOW_MULTI")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
        || std::env::args().any(|a| a == "--new-window")
}

/// If another Catbot V2 desktop window is already running, asks it to come forward and returns true.
pub fn hand_to_running() -> bool {
    if allow_multiple() {
        return false;
    }
    let Ok(addr) = SINGLE_DOOR.parse::<SocketAddr>() else { return false };
    send_show(addr)
}

fn send_show(addr: SocketAddr) -> bool {
    match TcpStream::connect_timeout(&addr, Duration::from_millis(250)) {
        Ok(mut stream) => {
            let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
            let _ = stream.write_all(b"show\n");
            true
        }
        Err(_) => false,
    }
}

/// Listens on [`SINGLE_DOOR`] for later launches and wakes the desktop event loop immediately.
pub fn listen(proxy: EventLoopProxy<AppEvent>) {
    if allow_multiple() {
        return;
    }
    let Ok(listener) = TcpListener::bind(SINGLE_DOOR) else {
        eprintln!("catbot-v2: could not bind single-instance door {SINGLE_DOOR}");
        return;
    };
    let _ = std::thread::Builder::new()
        .name("catbot-v2-single".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                let _ = BufReader::new(stream.take(32)).read_line(&mut line);
                if line.trim() == "show" && proxy.send_event(AppEvent::ShowWindow).is_err() {
                    break;
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_door_delivers_show_command() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(stream.take(32)).read_line(&mut line).unwrap();
            line
        });
        assert!(send_show(addr));
        assert_eq!(handle.join().unwrap().trim(), "show");
    }
}
