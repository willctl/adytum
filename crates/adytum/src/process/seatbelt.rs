//! Seatbelt cells on a Mac: a folder, and `sandbox-exec` with a profile of
//! Adytum's around every command. The profile denies everything, then
//! allows running programs, reading the system's own folders, and reading
//! and writing the cell's `home` and `tmp`. It allows no network at all, and
//! talks to one system service, the one that answers user lookups.
//!
//! A command runs as the person who runs Adytum, not as another user:
//! macOS has no way to switch users without root. It cannot reach their
//! files, the network or other programs' services, but it shares this
//! machine's kernel, and a flaw in Seatbelt or the kernel is a flaw in the
//! wall. docs/design.md says what else it cannot promise.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;

use crate::copy::{self, Channel};
use crate::exec::{Command, Duplex, Output, Runner, SystemRunner};
use crate::process::{check_copy_path, check_root, failure, tool, Folders, COPY_DEADLINE, QUICK_DEADLINE};
use crate::{check_command, CellId, CellName, CellSpec, Driver, Error, ExecOpts, GuestUser, Kind, Listed};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
/// Where a command finds programs: the system's own, as the profile lets
/// it read nothing else.
pub const PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// Folders the profile lets a cell read: the system's programs and
/// libraries, and the command line tools, which hold no one's files.
const SYSTEM_READ: &[&str] =
    &["/usr", "/bin", "/sbin", "/System", "/Library/Apple", "/Library/Developer/CommandLineTools", "/private/var/db/dyld", "/private/var/db/timezone", "/private/var/select"];

pub struct Seatbelt {
    runner: Arc<dyn Runner>,
    root: String,
    profile: String,
}

/// `path` with its links resolved, as Seatbelt compares paths: the part
/// that exists is resolved, and the rest is kept as written.
fn resolved(path: &Path) -> Result<PathBuf, Error> {
    if !path.is_absolute() {
        return Err(Error::BadPath { path: path.display().to_string(), rule: "a process cell's folder must be an absolute path" });
    }
    let existing = path.ancestors().find(|p| p.exists()).unwrap_or(Path::new("/"));
    let real = std::fs::canonicalize(existing).map_err(|source| Error::Io { what: "resolve Adytum's folder", source })?;
    match path.strip_prefix(existing) {
        Ok(rest) if !rest.as_os_str().is_empty() => Ok(real.join(rest)),
        _ => Ok(real),
    }
}

fn quoted(text: &str) -> String {
    format!("\"{text}\"")
}

/// The profile for cells under `root`. [`Seatbelt::new`] checks `root`, so it
/// holds no quote or backslash to escape.
pub fn profile(root: &str) -> String {
    let mut ancestors: Vec<String> = Path::new(root).ancestors().map(|p| quoted(&p.to_string_lossy())).collect();
    ancestors.reverse();
    let system: Vec<String> = SYSTEM_READ.iter().map(|p| format!("(subpath {})", quoted(p))).collect();
    [
        "(version 1)",
        "(deny default)",
        "(allow process-exec process-fork)",
        "(allow signal (target same-sandbox))",
        "(allow process-info* (target same-sandbox))",
        "(allow sysctl-read)",
        "(allow mach-lookup (global-name \"com.apple.system.opendirectoryd.libinfo\"))",
        &format!("(allow file-read-metadata (literal {}))", ancestors.join(") (literal ")),
        "(allow file-read-metadata (literal \"/tmp\") (literal \"/var\") (literal \"/etc\") (literal \"/private\") (literal \"/private/var\") (literal \"/private/var/db\"))",
        &format!("(allow file-read* {})", system.join(" ")),
        // dyld reads the root folder's own entry at every start; nothing under it.
        "(allow file-read* (literal \"/\"))",
        "(allow file-read* file-write-data (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/random\") (literal \"/dev/urandom\") (literal \"/dev/dtracehelper\"))",
        "(allow file-read* file-write* (subpath \"/dev/fd\"))",
        "(allow file-read* file-write* (subpath (param \"HOME\")) (subpath (param \"TMP\")))",
        "(allow file-read-metadata (literal (param \"CELL\")))",
        "(deny network*)",
    ]
    .join("\n")
        + "\n"
}

impl Seatbelt {
    /// Cells in folders under `root`, which must already be free of links,
    /// as [`Seatbelt::system`] makes it.
    pub fn new(runner: Arc<dyn Runner>, root: String) -> Result<Seatbelt, Error> {
        check_root(&root)?;
        let profile = profile(&root);
        Ok(Seatbelt { runner, root, profile })
    }

    /// Cells under `root` on this machine, such as `<ADYTUM_HOME>/seatbelt`.
    pub fn system(root: &Path) -> Result<Seatbelt, Error> {
        let root = resolved(root)?.to_string_lossy().into_owned();
        Seatbelt::new(Arc::new(SystemRunner::new()), root)
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    /// The profile every command runs under.
    pub fn profile_text(&self) -> &str {
        &self.profile
    }

    fn folders(&self) -> Folders<'_> {
        Folders { runner: &*self.runner, root: &self.root }
    }

    /// The cell's own folder, where its programs may write.
    pub fn home(&self, name: &CellName) -> String {
        format!("{}/home", self.folders().dir(name))
    }

    fn writable(&self, name: &CellName) -> [String; 2] {
        let dir = self.folders().dir(name);
        [format!("{dir}/home"), format!("{dir}/tmp")]
    }

    /// `argv` under the profile, in the cell's home, with the variables a
    /// command needs and those the caller names.
    fn wrap(&self, name: &CellName, argv: &[String], env: &[(String, String)], root: bool) -> Result<Command, Error> {
        check_command(argv, env)?;
        if root {
            return Err(Error::Unsupported { what: "root in a Seatbelt cell (its commands run as you, never as root)".to_owned() });
        }
        Ok(self.command(name, argv, env))
    }

    /// As [`Seatbelt::wrap`], for an argument list Adytum made itself.
    fn command(&self, name: &CellName, argv: &[String], env: &[(String, String)]) -> Command {
        let dir = self.folders().dir(name);
        let [home, tmp] = self.writable(name);
        let mut cmd = Command::new(SANDBOX_EXEC)
            .arg("-p")
            .arg(&self.profile)
            .arg("-D")
            .arg(format!("HOME={home}"))
            .arg("-D")
            .arg(format!("TMP={tmp}"))
            .arg("-D")
            .arg(format!("CELL={dir}"))
            .args(argv)
            .cwd(&home)
            .env("HOME", &home)
            .env("TMPDIR", format!("{tmp}/"))
            .env("PATH", PATH)
            .env("LANG", "C.UTF-8")
            // tar would read and write AppleDouble files for extended attributes.
            .env("COPYFILE_DISABLE", "1");
        for (key, value) in env {
            cmd = cmd.env(key, value);
        }
        cmd
    }

    /// Ends what still runs from the cell's folder: a program a command
    /// left running in the background.
    async fn end_leftovers(&self, name: &CellName) -> Result<(), Error> {
        let dir = self.folders().dir(name);
        let found = self.runner.run(&tool("lsof").args(["-t", "-a", "-d", "cwd", "+D", &dir]).deadline(QUICK_DEADLINE)).await?;
        let pids: Vec<String> = found.stdout_lossy().lines().filter(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit())).map(str::to_owned).collect();
        if pids.is_empty() {
            return Ok(());
        }
        // A process that ended in between is no failure.
        let _ = self.runner.run(&tool("kill").arg("-KILL").args(&pids).deadline(QUICK_DEADLINE)).await?;
        Ok(())
    }

    fn check_owner(owner: Option<&GuestUser>) -> Result<(), Error> {
        match owner {
            None => Ok(()),
            Some(user) => Err(Error::Unsupported { what: format!("the owner {user} in a Seatbelt cell (its files are yours)") }),
        }
    }
}

fn copy_failure(what: &str, out: &Output) -> Error {
    failure(what, out)
}

#[async_trait]
impl Driver for Seatbelt {
    async fn create(&self, spec: &CellSpec, id: &CellId) -> Result<(), Error> {
        crate::policy::check_spec(spec)?;
        if !matches!(spec.kind, Kind::Seatbelt) {
            return Err(Error::Unsupported { what: "a cell of another kind".to_owned() });
        }
        let refuse = |what: &str| Err(Error::Unsupported { what: what.to_owned() });
        if spec.parent.is_some() {
            return refuse("a Seatbelt cell inside another cell");
        }
        if !spec.ports.is_empty() {
            return refuse("published ports on a Seatbelt cell (it has no network)");
        }
        if spec.network.is_some() {
            return refuse("a named network for a Seatbelt cell (it has no network)");
        }
        if !spec.mounts.is_empty() {
            return refuse("host folders in a Seatbelt cell (copy them in instead)");
        }
        self.folders().create(&spec.name, id, None).await
    }

    async fn start(&self, name: &CellName) -> Result<(), Error> {
        self.folders().set_running(name, true).await
    }

    async fn exec(&self, name: &CellName, argv: &[String], opts: ExecOpts) -> Result<Output, Error> {
        self.folders().require(name).await?;
        let mut cmd = self.wrap(name, argv, &opts.env, opts.root)?;
        if let Some(bytes) = opts.stdin {
            cmd = cmd.stdin_bytes(bytes);
        }
        if let Some(deadline) = opts.deadline {
            cmd = cmd.deadline(deadline);
        }
        self.runner.run(&cmd).await
    }

    async fn stream(&self, name: &CellName, argv: &[String], opts: ExecOpts) -> Result<Duplex, Error> {
        if opts.stdin.is_some() {
            return Err(Error::Unsupported { what: "stdin bytes for a stream (write them to the stream)".to_owned() });
        }
        self.folders().require(name).await?;
        let mut cmd = self.wrap(name, argv, &opts.env, opts.root)?;
        if let Some(deadline) = opts.deadline {
            cmd = cmd.deadline(deadline);
        }
        self.runner.duplex(&cmd).await
    }

    async fn copy_in(&self, name: &CellName, host: &Path, guest: &str, owner: Option<&GuestUser>) -> Result<(), Error> {
        Seatbelt::check_owner(owner)?;
        let [home, tmp] = self.writable(name);
        check_copy_path(guest, &[&home, &tmp])?;
        self.folders().require(name).await?;
        let as_owner = |argv: Vec<String>| self.command(name, &argv, &[]);
        let local = SystemRunner::new();
        let channel = Channel { local: &local, remote: &*self.runner, as_owner: &as_owner, fail: &copy_failure, quick: QUICK_DEADLINE, deadline: COPY_DEADLINE };
        copy::send(&channel, host, guest).await
    }

    async fn copy_out(&self, name: &CellName, guest: &str, host: &Path) -> Result<(), Error> {
        let [home, tmp] = self.writable(name);
        check_copy_path(guest, &[&home, &tmp])?;
        self.folders().require(name).await?;
        let as_owner = |argv: Vec<String>| self.command(name, &argv, &[]);
        let local = SystemRunner::new();
        let channel = Channel { local: &local, remote: &*self.runner, as_owner: &as_owner, fail: &copy_failure, quick: QUICK_DEADLINE, deadline: COPY_DEADLINE };
        copy::fetch(&channel, guest, host).await
    }

    async fn stop(&self, name: &CellName) -> Result<(), Error> {
        self.folders().require(name).await?;
        self.end_leftovers(name).await?;
        self.folders().set_running(name, false).await
    }

    async fn remove(&self, name: &CellName, id: &CellId) -> Result<(), Error> {
        let ours = self.folders().list().await?.into_iter().any(|l| &l.name == name && l.id.as_ref() == Some(id));
        if ours {
            self.end_leftovers(name).await?;
        }
        self.folders().remove(name, id).await
    }

    async fn list(&self) -> Result<Vec<Listed>, Error> {
        self.folders().list().await
    }

    async fn clone_cell(&self, from: &CellName, to: &CellSpec, id: &CellId) -> Result<(), Error> {
        crate::policy::check_spec(to)?;
        self.folders().clone_cell(from, &to.name, id).await
    }
}
