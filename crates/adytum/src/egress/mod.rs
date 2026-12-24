//! What a cell may reach. [`never()`] is the list no cell reaches, which every
//! firewall Adytum writes is held to. [`Egress`] gives a sealed cell, which
//! has no network, a route to the places an [`Allowlist`] names and to
//! nothing else.
//!
//! The route is not a network. A small program in the cell listens on the
//! cell's own loopback and carries each connection over its stdin and
//! stdout, as `adytum view` carries the screen the other way. This process,
//! on this machine, reads where the connection asks to go, checks it against
//! the allowlist, resolves the name itself, checks the addresses, connects,
//! and writes down what it refused. Whatever runs in the cell, as root too,
//! can only ask.

mod denials;
mod destination;
mod mux;
mod proxy;
mod ranges;

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::task::JoinHandle;

pub use denials::{Denials, Why};
pub use destination::{Allowlist, Destination, Host};
pub use proxy::{Dial, SystemDial};
pub use ranges::{never, METADATA, METADATA_HOSTS};

use crate::exec::{tail, Duplex};
use crate::{CellName, CellSpec, Driver, Error, ExecOpts, KindName, Refusal, RefusalCode};

/// The program in the cell.
pub const CARRY: &str = include_str!("carry.py");
/// Where the cell finds the proxy, unless the caller picks another port.
pub const PORT: u16 = 3128;
const READY_WAIT: Duration = Duration::from_secs(60);
const END_WAIT: Duration = Duration::from_secs(5);
const HEARD: usize = 4096;

/// Refuses a cell an allowlist would hold nothing back in, and one whose
/// commands could not reach the proxy.
pub fn check_cell(spec: &CellSpec) -> Result<(), Error> {
    let kind = spec.kind.name();
    let own_network = matches!(kind, KindName::Lima | KindName::OpenShell) || !spec.sealed;
    if own_network {
        return Err(Refusal::new(
            RefusalCode::EgressOpenCell,
            format!("{} has a network of its own, so an allowlist would hold nothing back.", spec.name),
            "Use a sealed container, microsandbox or Firecracker cell, which has no other way out.",
        )
        .into());
    }
    if matches!(kind, KindName::Bubblewrap | KindName::Wsl) {
        return Err(Error::Unsupported { what: format!("an allowlist for a sealed {} cell (each of its commands has a loopback of its own)", kind.word()) });
    }
    Ok(())
}

/// The command that listens in the cell.
pub fn carry_argv(port: u16) -> Vec<String> {
    ["python3", "-I", "-c", CARRY].iter().map(|a| (*a).to_owned()).chain([port.to_string()]).collect()
}

/// The last of what the program said on stderr, and the task that reads it.
struct Heard {
    said: Arc<Mutex<Vec<u8>>>,
    task: JoinHandle<()>,
}

/// Reads the program's stderr until it ends and keeps the last of it.
/// Anything in the cell that runs as the same user can write there, and what
/// nobody reads is held in this machine's memory, whole.
fn listen(stream: &mut Duplex) -> Option<Heard> {
    let mut chunks = stream.take_stderr()?;
    let said = Arc::new(Mutex::new(Vec::new()));
    let keep = said.clone();
    let task = tokio::spawn(async move {
        while let Some(chunk) = chunks.recv().await {
            let mut kept = keep.lock().unwrap_or_else(PoisonError::into_inner);
            kept.extend_from_slice(&chunk);
            let over = kept.len().saturating_sub(HEARD);
            kept.drain(..over);
        }
    });
    Some(Heard { said, task })
}

/// Why the program did not listen. It may still run, so it is not waited for
/// long; its stream takes it along.
async fn did_not_listen(stream: Duplex, heard: Option<Heard>) -> Error {
    let (status, mut stderr) = match tokio::time::timeout(END_WAIT, stream.finish()).await {
        Ok(Ok(out)) => (out.status, out.stderr),
        Ok(Err(e)) => return e,
        Err(_) => (None, Vec::new()),
    };
    if let Some(Heard { said, task }) = heard {
        let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
        stderr.extend_from_slice(&said.lock().unwrap_or_else(PoisonError::into_inner));
    }
    let said = tail(&String::from_utf8_lossy(&stderr));
    let stderr = if said.is_empty() { "It did not start listening; the cell needs python3.".to_owned() } else { said };
    Error::Tool { what: "the cell's proxy port".to_owned(), status, stderr }
}

/// A sealed cell's one route out. It closes when this is dropped.
pub struct Egress {
    port: u16,
    task: JoinHandle<Error>,
}

impl Egress {
    /// Starts the program in the running cell `spec` through its own
    /// `driver`, and returns once it listens. What it refuses goes to
    /// `<adytum_home>/egress/<cell>.jsonl` on this machine.
    pub async fn open(driver: Arc<dyn Driver>, spec: &CellSpec, allow: Allowlist, adytum_home: &Path, port: u16) -> Result<Egress, Error> {
        Egress::open_with(driver, spec, allow, adytum_home, port, Arc::new(SystemDial)).await
    }

    /// The same, reaching out through `dial`.
    pub async fn open_with(driver: Arc<dyn Driver>, spec: &CellSpec, allow: Allowlist, adytum_home: &Path, port: u16, dial: Arc<dyn Dial>) -> Result<Egress, Error> {
        check_cell(spec)?;
        let denials = Denials::open(adytum_home, &spec.name)?;
        let mut stream = driver.stream(&spec.name, &carry_argv(port), ExecOpts::default()).await?;
        let heard = listen(&mut stream);
        let ready = tokio::time::timeout(READY_WAIT, mux::ready(&mut stream)).await;
        if !matches!(ready, Ok(true)) {
            if ready.is_err() {
                stream.kill();
            }
            return Err(did_not_listen(stream, heard).await);
        }
        let rules = Arc::new(proxy::Rules { allow, denials, dial });
        Ok(Egress { port, task: tokio::spawn(mux::carry(stream, rules)) })
    }

    /// The proxy as a program in the cell names it, for `HTTPS_PROXY`.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Where refusals for `cell` are written.
    pub fn denials_path(adytum_home: &Path, cell: &CellName) -> std::path::PathBuf {
        adytum_home.join("egress").join(format!("{cell}.jsonl"))
    }

    /// Waits until the route closes by itself, and says why it did.
    pub async fn closed(&mut self) -> Error {
        match (&mut self.task).await {
            Ok(why) => why,
            Err(e) => Error::Tool { what: "the cell's proxy".to_owned(), status: None, stderr: e.to_string() },
        }
    }
}

impl Drop for Egress {
    fn drop(&mut self) {
        // The stream goes with the task, and the program in the cell ends
        // when its stdin does.
        self.task.abort();
    }
}
