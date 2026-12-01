//! Process cells: a folder on a host, and a sandbox around each command run
//! in it. Neither kind has a network or a kernel of its own; see
//! [`seatbelt`](crate::seatbelt) and [`bubblewrap`](crate::bubblewrap).
//!
//! Every file the driver keeps is made, read and removed through the host's
//! [`Runner`], so the same code serves this machine and a cell, and a test
//! sees each command. A cell's folder holds `id` (the ledger's id for it),
//! `running` while it is started, and `home` and `tmp`, the only places its
//! programs may write.

#[cfg(feature = "bubblewrap")]
pub mod bubblewrap;
#[cfg(feature = "seatbelt")]
pub mod seatbelt;

use std::time::Duration;

use crate::exec::{tail, Command, Output, Runner};
use crate::{CellId, CellName, CellState, Error, Listed};

pub(crate) const QUICK_DEADLINE: Duration = Duration::from_secs(2 * 60);
pub(crate) const COPY_DEADLINE: Duration = Duration::from_secs(10 * 60);
const CLONE_DEADLINE: Duration = Duration::from_secs(30 * 60);

/// Where the driver finds the host's tools: the system's own folders, never
/// the caller's PATH.
pub(crate) const SYSTEM_PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// A host tool, found on [`SYSTEM_PATH`].
pub(crate) fn tool(program: &str) -> Command {
    Command::new(program).env("PATH", SYSTEM_PATH)
}

pub(crate) fn failure(what: &str, out: &Output) -> Error {
    let stderr = if out.timed_out { "It did not finish before its deadline and was stopped.".to_owned() } else { tail(&out.stderr_lossy()) };
    Error::Tool { what: what.to_owned(), status: out.status, stderr }
}

/// A host path Adytum puts in a command or a profile: absolute, and free of
/// what a profile string or an argument list could misread.
pub(crate) fn check_root(root: &str) -> Result<(), Error> {
    let bad = |rule: &'static str| Err(Error::BadPath { path: root.to_owned(), rule });
    if !root.starts_with('/') || root.len() < 2 || root.ends_with('/') {
        return bad("a process cell's folder must be an absolute path, without a slash at the end");
    }
    if root.chars().any(|c| c.is_control() || c == '"' || c == '\\') {
        return bad("a process cell's folder may not hold quotes, backslashes or control characters");
    }
    if root.split('/').any(|part| part == ".." || part == ".") {
        return bad("a process cell's folder may not hold . or ..");
    }
    Ok(())
}

/// The cells under one folder on one host.
pub(crate) struct Folders<'a> {
    pub(crate) runner: &'a dyn Runner,
    pub(crate) root: &'a str,
}

impl Folders<'_> {
    pub(crate) fn dir(&self, name: &CellName) -> String {
        format!("{}/{name}", self.root)
    }

    async fn run_ok(&self, cmd: Command, what: &str) -> Result<Output, Error> {
        let out = self.runner.run(&cmd.deadline(QUICK_DEADLINE)).await?;
        if out.success() {
            return Ok(out);
        }
        Err(failure(what, &out))
    }

    async fn write(&self, path: &str, text: &str) -> Result<(), Error> {
        let cmd = tool("dd").arg(format!("of={path}")).arg("status=none").stdin_bytes(text.as_bytes().to_vec());
        self.run_ok(cmd, "write a cell's record").await.map(drop)
    }

    /// The folder, its id first, so a create cut short leaves a folder a
    /// reconcile can prove is the one it recorded; one cut before the id
    /// is an empty folder, which the next create of the name takes over.
    /// `owner` owns `home` and `tmp`, for a driver whose commands run as
    /// another user than its own.
    pub(crate) async fn create(&self, name: &CellName, id: &CellId, owner: Option<&str>) -> Result<(), Error> {
        let dir = self.dir(name);
        self.run_ok(tool("mkdir").args(["-p", "-m", "0755", "--", &dir]), "mkdir").await?;
        self.write(&format!("{dir}/id"), &format!("{id}\n")).await?;
        let (home, tmp) = (format!("{dir}/home"), format!("{dir}/tmp"));
        self.run_ok(tool("mkdir").args(["-m", "0700", "--", &home, &tmp]), "mkdir").await?;
        if let Some(owner) = owner {
            self.run_ok(tool("chown").arg(format!("{owner}:{owner}")).args(["--", &home, &tmp]), "chown").await?;
        }
        Ok(())
    }

    /// `id` and `running` of every folder; the cells' own files are deeper,
    /// so nothing a cell writes is read here.
    pub(crate) async fn list(&self) -> Result<Vec<Listed>, Error> {
        self.run_ok(tool("mkdir").args(["-p", "-m", "0755", "--", self.root]), "mkdir").await?;
        let find = tool("find").args([
            self.root,
            "-mindepth",
            "2",
            "-maxdepth",
            "2",
            "-type",
            "f",
            "(",
            "-name",
            "id",
            "-o",
            "-name",
            "running",
            ")",
            "-exec",
            "grep",
            "-H",
            "",
            "{}",
            "+",
        ]);
        let out = self.runner.run(&find.deadline(QUICK_DEADLINE)).await?;
        if !out.success() {
            return Err(failure("find", &out));
        }
        Ok(parse_list(self.root, &out.stdout_lossy()))
    }

    pub(crate) async fn require(&self, name: &CellName) -> Result<Listed, Error> {
        self.list().await?.into_iter().find(|l| &l.name == name).ok_or_else(|| Error::NotFound { name: name.to_string() })
    }

    pub(crate) async fn set_running(&self, name: &CellName, running: bool) -> Result<(), Error> {
        self.require(name).await?;
        let marker = format!("{}/running", self.dir(name));
        if running {
            self.write(&marker, "1\n").await
        } else {
            self.run_ok(tool("rm").args(["-f", "--", &marker]), "rm").await.map(drop)
        }
    }

    /// Only the folder that carries `id`.
    pub(crate) async fn remove(&self, name: &CellName, id: &CellId) -> Result<(), Error> {
        let ours = self.list().await?.into_iter().any(|l| &l.name == name && l.id.as_ref() == Some(id));
        if !ours {
            return Err(Error::NotFound { name: name.to_string() });
        }
        self.run_ok(tool("rm").args(["-rf", "--", &self.dir(name)]), "rm").await.map(drop)
    }

    /// A stopped copy with its own id. `cp -P` copies a link as a link, so a
    /// link the source's programs made never pulls a host file in.
    pub(crate) async fn clone_cell(&self, from: &CellName, to: &CellName, id: &CellId) -> Result<(), Error> {
        let source = self.require(from).await?;
        if source.state != CellState::Stopped {
            return Err(Error::Unsupported { what: format!("cloning {from} while it runs (stop it first)") });
        }
        let dir = self.dir(to);
        let copy = tool("cp").args(["-R", "-P", "-p", "--", &self.dir(from), &dir]).deadline(CLONE_DEADLINE);
        let out = self.runner.run(&copy).await?;
        if !out.success() {
            let _ = self.runner.run(&tool("rm").args(["-rf", "--", &dir]).deadline(QUICK_DEADLINE)).await;
            return Err(failure("cp", &out));
        }
        self.write(&format!("{dir}/id"), &format!("{id}\n")).await
    }
}

/// Lines `<root>/<name>/id:<id>` and `<root>/<name>/running:1`, as
/// `grep -H` prints them. Only names Adytum's, one level under `root`.
pub(crate) fn parse_list(root: &str, text: &str) -> Vec<Listed> {
    let mut out: Vec<Listed> = Vec::new();
    let prefix = format!("{root}/");
    for line in text.lines() {
        let Some(rest) = line.strip_prefix(&prefix) else { continue };
        let Some((path, value)) = rest.split_once(':') else { continue };
        let Some((name, file)) = path.split_once('/') else { continue };
        let Ok(name) = name.parse::<CellName>() else { continue };
        let at = if let Some(at) = out.iter().position(|l| l.name == name) {
            at
        } else {
            out.push(Listed { name, state: CellState::Stopped, id: None });
            out.len() - 1
        };
        match file {
            "id" => out[at].id = value.trim().parse::<CellId>().ok(),
            "running" => out[at].state = CellState::Running,
            _ => {}
        }
    }
    out
}

/// A guest path a copy may use: absolute, and inside one of `writable`.
pub(crate) fn check_copy_path(guest: &str, writable: &[&str]) -> Result<(), Error> {
    crate::check_guest_path(guest)?;
    if writable.iter().any(|w| guest == *w || guest.starts_with(&format!("{w}/"))) {
        return Ok(());
    }
    Err(Error::Unsupported { what: format!("the path {guest}: a process cell's programs write only in {}", writable.join(" and ")) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_reads_ids_and_running_markers_one_level_down() {
        let id = CellId::from_bytes([3; 16]);
        let text = format!("/r/adytum-a/id:{id}\n/r/adytum-a/running:1\n/r/adytum-b/id:{id}\n/r/pane/id:{id}\n/r/adytum-c/id:junk\n/other/adytum-d/id:{id}\n");
        let listed = parse_list("/r", &text);
        let names: Vec<String> = listed.iter().map(|l| l.name.to_string()).collect();
        assert_eq!(names, ["adytum-a", "adytum-b", "adytum-c"]);
        assert_eq!(listed[0], Listed { name: "adytum-a".parse().unwrap(), state: CellState::Running, id: Some(id) });
        assert_eq!(listed[1].state, CellState::Stopped);
        assert_eq!(listed[2].id, None, "an id that does not parse proves nothing");
    }

    #[test]
    fn a_root_with_what_a_profile_would_misread_is_refused() {
        for bad in ["rel/path", "/", "/a/", "/a\"b", "/a\\b", "/a/../b", "/a\nb", "/a/./b"] {
            assert!(check_root(bad).is_err(), "{bad:?}");
        }
        assert!(check_root("/Users/x/.adytum/seatbelt").is_ok());
    }

    #[test]
    fn a_copy_lands_only_where_the_cell_may_write() {
        let writable = ["/home/cell", "/tmp"];
        for ok in ["/home/cell", "/home/cell/a/b", "/tmp/x"] {
            assert!(check_copy_path(ok, &writable).is_ok(), "{ok}");
        }
        for bad in ["/home/cellar", "/etc/passwd", "/home/cell/../x", "home/cell", "/"] {
            assert!(check_copy_path(bad, &writable).is_err(), "{bad}");
        }
    }
}
