//! Container health probe for the distroless runtime image (no shell, no curl).
//!
//! Compiled by the Dockerfile with plain `rustc` (std only, no dependencies) and installed as
//! `/app/healthcheck`. Sends `GET <path>` to the server on loopback and exits 0 on HTTP 200,
//! 1 otherwise.
//!
//!   /app/healthcheck            # GET /readyz
//!   /app/healthcheck /healthz   # liveness only
//!
//! The port is taken from STELLAR_SERVER__BIND (default 8080).

use std::env;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(3);

fn probe(port: u16, path: &str) -> Result<bool, std::io::Error> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: stellar-healthcheck\r\nConnection: close\r\n\r\n"
    )?;
    // The status line is all that matters: "HTTP/1.1 200 OK".
    let mut head = [0u8; 12];
    stream.read_exact(&mut head)?;
    Ok(head.starts_with(b"HTTP/1.") && &head[8..] == b" 200")
}

fn main() -> ExitCode {
    let port = env::var("STELLAR_SERVER__BIND")
        .ok()
        .and_then(|bind| bind.rsplit(':').next().and_then(|p| p.parse().ok()))
        .unwrap_or(8080);
    let path = env::args().nth(1).unwrap_or_else(|| "/readyz".to_owned());
    match probe(port, &path) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("healthcheck: {path} did not answer 200");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("healthcheck: {path}: {error}");
            ExitCode::FAILURE
        }
    }
}
