//! The record of what a cell was refused, on this machine, in a folder no
//! cell has.

use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{CellName, Error};

/// About a hundred thousand denials. A cell can cause a denial at will, so
/// the file has an end.
const MOST_BYTES: u64 = 16 * 1024 * 1024;

/// Why a connection was refused, as the log says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The allowlist does not name it.
    NotAllowed,
    /// A model provider's API the allowlist does not name.
    ModelApi,
    /// An address or a name no cell may reach, asked for outright.
    Never,
    /// An allowed name that resolved to an address no cell may reach.
    ResolvesNever,
    /// A request for the proxy to make itself, rather than a tunnel.
    NotTunnel,
    /// Not a request the proxy could read.
    Unreadable,
}

impl Why {
    pub fn as_str(self) -> &'static str {
        match self {
            Why::NotAllowed => "not_allowed",
            Why::ModelApi => "model_api",
            Why::Never => "never",
            Why::ResolvesNever => "resolves_never",
            Why::NotTunnel => "not_tunnel",
            Why::Unreadable => "unreadable",
        }
    }
}

/// One JSON object a line: when (milliseconds since 1970), the cell, where
/// it asked to go and why not. Never what it sent.
pub struct Denials {
    path: PathBuf,
    cell: CellName,
    file: Mutex<(File, u64)>,
    most: u64,
}

fn failed(source: io::Error) -> Error {
    Error::Io { what: "write the log of refused connections", source }
}

fn full(path: &Path) -> Error {
    failed(io::Error::other(format!("{} is full, so no route is open; read it, then move it away", path.display())))
}

impl Denials {
    /// `<adytum home>/egress/<cell>.jsonl`, added to if it is there.
    pub fn open(adytum_home: &Path, cell: &CellName) -> Result<Denials, Error> {
        Denials::with_limit(adytum_home, cell, MOST_BYTES)
    }

    fn with_limit(adytum_home: &Path, cell: &CellName, most: u64) -> Result<Denials, Error> {
        let folder = adytum_home.join("egress");
        std::fs::create_dir_all(&folder).map_err(failed)?;
        let path = folder.join(format!("{cell}.jsonl"));
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).map_err(failed)?;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(failed)?;
        let size = file.metadata().map_err(failed)?.len();
        if size >= most {
            return Err(full(&path));
        }
        Ok(Denials { path, cell: cell.clone(), file: Mutex::new((file, size)), most })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// An error means the denial is not on record, and the caller closes the
    /// route rather than go on without one.
    pub fn write(&self, to: &str, why: Why) -> Result<(), Error> {
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let line = format!("{}\n", serde_json::json!({ "at": at, "cell": self.cell, "to": to, "why": why.as_str() }));
        let mut held = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        if held.1 >= self.most {
            return Err(full(&self.path));
        }
        held.0.write_all(line.as_bytes()).map_err(failed)?;
        held.1 += line.len() as u64;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_log_refuses_rather_than_forget() {
        let home = std::env::temp_dir().join(format!("adytum-denials-{}", std::process::id()));
        let cell: CellName = "adytum-log".parse().unwrap();
        let log = Denials::with_limit(&home, &cell, 100).unwrap();
        log.write("a.example.com:443", Why::NotAllowed).unwrap();
        log.write("b.example.com:443", Why::Never).unwrap();
        assert!(log.write("c.example.com:443", Why::NotAllowed).is_err());
        let text = std::fs::read_to_string(log.path()).unwrap();
        let lines: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[1]["cell"].as_str(), lines[1]["to"].as_str(), lines[1]["why"].as_str()), (Some("adytum-log"), Some("b.example.com:443"), Some("never")));
        assert!(Denials::with_limit(&home, &cell, 100).is_err(), "a full log opens no route");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(log.path()).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(home.join("egress")).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
