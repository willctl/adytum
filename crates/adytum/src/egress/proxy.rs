//! One connection from a cell: an HTTP `CONNECT` to a place the allowlist
//! names, or a refusal on record.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{copy_bidirectional, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::timeout;

use super::denials::{Denials, Why};
use super::destination::{Allowlist, Destination, Host};
use super::ranges::never;
use crate::Error;

const HEAD_LIMIT: usize = 8 * 1024;
const HEAD_WAIT: Duration = Duration::from_secs(30);
const DIAL_WAIT: Duration = Duration::from_secs(20);

/// How this machine finds and reaches an address; tests put their own here.
#[async_trait]
pub trait Dial: Send + Sync {
    async fn resolve(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>>;
    /// `PermissionDenied` when the address turned out to be this machine's.
    async fn connect(&self, to: SocketAddr) -> io::Result<TcpStream>;
}

/// This machine's own resolver and network.
pub struct SystemDial;

#[async_trait]
impl Dial for SystemDial {
    async fn resolve(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok(tokio::net::lookup_host((name, port)).await?.collect())
    }

    async fn connect(&self, to: SocketAddr) -> io::Result<TcpStream> {
        let stream = TcpStream::connect(to).await?;
        // An address on the internet can be this machine's own, and its
        // services are not the internet.
        if stream.local_addr()?.ip() == stream.peer_addr()?.ip() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "that address is this machine's"));
        }
        Ok(stream)
    }
}

pub(super) struct Rules {
    pub allow: Allowlist,
    pub denials: Denials,
    pub dial: Arc<dyn Dial>,
}

enum Asked {
    Tunnel(Destination),
    /// Another method, and where it was for if that could be read.
    Other(Option<Destination>),
    Unreadable,
}

fn asked(head: &[u8]) -> Asked {
    let Some(line) = std::str::from_utf8(head).ok().and_then(|text| text.split("\r\n").next()) else { return Asked::Unreadable };
    let mut words = line.split(' ');
    let (Some(method), Some(target), Some(version), None) = (words.next(), words.next(), words.next(), words.next()) else { return Asked::Unreadable };
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") || method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Asked::Unreadable;
    }
    if method == "CONNECT" {
        return target.parse().map_or(Asked::Unreadable, Asked::Tunnel);
    }
    let place = target.strip_prefix("http://").and_then(|rest| rest.split(['/', '?', '#']).next());
    Asked::Other(place.and_then(|p| p.parse().or_else(|_| format!("{p}:80").parse()).ok()))
}

async fn answer<S: AsyncWrite + Unpin>(cell: &mut S, status: &str, text: &str) {
    let body = format!("adytum: {text}\n");
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    // The cell may be gone; that changes nothing here.
    let _ = cell.write_all(format!("{head}{body}").as_bytes()).await;
    let _ = cell.shutdown().await;
}

/// The bytes up to the blank line, and any that came after it.
async fn read_head<S: AsyncRead + Unpin>(cell: &mut S) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let mut held = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        let n = cell.read(&mut buf).await?;
        if n == 0 {
            return Ok(None);
        }
        held.extend_from_slice(buf.get(..n).unwrap_or_default());
        if let Some(end) = held.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = held.split_off(end + 4);
            return Ok(Some((held, rest)));
        }
        if held.len() > HEAD_LIMIT {
            return Err(io::Error::other("the request's head is too long"));
        }
    }
}

impl Rules {
    /// Why `to` is refused before anything is resolved.
    fn refuses(&self, to: &Destination) -> Option<Why> {
        if to.never().is_some() {
            return Some(Why::Never);
        }
        if self.allow.allows(to) {
            return None;
        }
        Some(if to.is_model_api() { Why::ModelApi } else { Why::NotAllowed })
    }

    /// Serves one connection. An error means a denial could not be put on
    /// record, and ends every route.
    pub(super) async fn serve<S: AsyncRead + AsyncWrite + Unpin>(&self, mut cell: S) -> Result<(), Error> {
        let (head, early) = match timeout(HEAD_WAIT, read_head(&mut cell)).await {
            Ok(Ok(Some(read))) => read,
            // It connected and left without asking for anything.
            Ok(Ok(None)) => return Ok(()),
            Ok(Err(_)) | Err(_) => return self.deny(&mut cell, "", Why::Unreadable).await,
        };
        let to = match asked(&head) {
            Asked::Tunnel(to) => to,
            Asked::Other(to) => return self.deny(&mut cell, &to.map(|t| t.to_string()).unwrap_or_default(), Why::NotTunnel).await,
            Asked::Unreadable => return self.deny(&mut cell, "", Why::Unreadable).await,
        };
        let place = to.to_string();
        if let Some(why) = self.refuses(&to) {
            return self.deny(&mut cell, &place, why).await;
        }
        let found = match &to.host {
            Host::Ip(ip) => Ok(vec![SocketAddr::new(*ip, to.port)]),
            Host::Name(name) => timeout(DIAL_WAIT, self.dial.resolve(name, to.port)).await.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into())),
        };
        let Ok(found) = found else {
            answer(&mut cell, "502 Bad Gateway", &format!("{place} did not resolve.")).await;
            return Ok(());
        };
        // One bad address among good ones is a name set up to be tried again.
        if found.iter().any(|a| never(a.ip()).is_some()) {
            return self.deny(&mut cell, &place, Why::ResolvesNever).await;
        }
        for address in found {
            // The address that was checked, never the name again.
            match timeout(DIAL_WAIT, self.dial.connect(address)).await {
                Ok(Ok(mut far)) => {
                    if cell.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.is_ok() && far.write_all(&early).await.is_ok() {
                        let _ = copy_bidirectional(&mut cell, &mut far).await;
                    }
                    return Ok(());
                }
                Ok(Err(e)) if e.kind() == io::ErrorKind::PermissionDenied => return self.deny(&mut cell, &place, Why::ResolvesNever).await,
                Ok(Err(_)) | Err(_) => {}
            }
        }
        answer(&mut cell, "502 Bad Gateway", &format!("{place} could not be reached.")).await;
        Ok(())
    }

    async fn deny<S: AsyncWrite + Unpin>(&self, cell: &mut S, to: &str, why: Why) -> Result<(), Error> {
        // On record first, so a refusal the cell saw is always there.
        self.denials.write(to, why)?;
        let place = if to.is_empty() { "that" } else { to };
        let (status, text) = match why {
            Why::NotAllowed | Why::ModelApi => ("403 Forbidden", format!("{place} is not on this cell's allowlist.")),
            Why::Never => ("403 Forbidden", format!("no cell may reach {place}.")),
            Why::ResolvesNever => ("403 Forbidden", format!("{place} resolves to an address no cell may reach.")),
            Why::NotTunnel => ("405 Method Not Allowed", "this proxy only carries CONNECT; use https, or a client that tunnels http.".to_owned()),
            Why::Unreadable => ("400 Bad Request", "that is not a CONNECT request with a full host name and a port.".to_owned()),
        };
        answer(cell, status, &text).await;
        Ok(())
    }
}
