//! microsandbox cells: a libkrun microVM per cell, through `msb`, on a Mac
//! (Hypervisor.framework) or on Linux (KVM), including inside a Lima cell
//! made with `microsandbox` and `nested_virtualization` on.
//!
//! The driver pins one version of `msb` (it moves fast and refuses a
//! mismatched runtime) and gives it a home of Adytum's (`MSB_HOME`), so its
//! listing never shows another tool's sandboxes. Every sandbox carries the
//! label `adytum=1`, its wall and its ledger id. A sealed cell has no
//! network (`--no-net`); an open one gets microsandbox's `public` profile:
//! the public internet only, with this machine, its loopback, the private
//! ranges, link-local and metadata addresses denied by microsandbox's own
//! network stack on this machine, outside the guest, so root in the cell
//! cannot lift it. Commands run as uid 1000 unless the caller asks for root.
//! Copies go through `exec`, never `msb copy`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::copy::{self, Channel};
use crate::exec::{tail, Command, Duplex, Output, Runner, SystemRunner};
use crate::{check_command, check_guest_path, CellId, CellName, CellSpec, CellState, Driver, Error, ExecOpts, GuestUser, Kind, Listed};

/// The version the driver speaks and the live tests pass on.
pub const VERSION: &str = "0.8.4";
/// The user a command runs as: it needs no name in the image.
pub const CELL_USER: &str = "1000:1000";
const ROOT: &str = "0:0";
pub const OURS_LABEL: &str = "adytum=1";
pub const CELL_LABEL: &str = "adytum.cell";
pub const WALL_LABEL: &str = "adytum.wall";
/// The libkrunfw that release ships.
pub const LIBKRUNFW_VERSION: &str = "5.6.1";
/// Where a Lima cell made with `microsandbox` on keeps its sandboxes.
pub const IN_CELL_HOME: &str = "/var/lib/adytum/microsandbox";

/// `--net public` is microsandbox's default, which counts two places clouds
/// serve metadata as the public internet; the first rule that matches wins,
/// and these come before the profile's.
const OPEN_RULES: &str = "deny@168.63.129.16,deny@192.0.0.0/24";

const CREATE_DEADLINE: Duration = Duration::from_secs(30 * 60);
const COPY_DEADLINE: Duration = Duration::from_secs(10 * 60);
const QUICK_DEADLINE: Duration = Duration::from_secs(2 * 60);
/// `msb stop` waits forever without one.
const STOP_SECONDS: &str = "120";

pub struct Microsandbox {
    runner: Arc<dyn Runner>,
    msb: PathBuf,
    home: String,
    libkrunfw: Option<PathBuf>,
}

fn failure(what: &str, out: &Output) -> Error {
    let stderr = if out.timed_out { "It did not finish before its deadline and was stopped.".to_owned() } else { tail(&out.stderr_lossy()) };
    Error::Tool { what: what.to_owned(), status: out.status, stderr }
}

/// `msb ls --format json`: name and status, such as `Running` or `Stopped`.
pub fn parse_ls(text: &str) -> Result<Vec<Listed>, Error> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(text).map_err(|e| Error::Tool { what: "msb ls".to_owned(), status: Some(0), stderr: format!("its output was not a JSON list: {e}") })?;
    let mut out = Vec::new();
    for entry in entries {
        let Some(name) = entry.get("name").and_then(serde_json::Value::as_str).and_then(|n| n.parse::<CellName>().ok()) else { continue };
        let state = match entry.get("status").and_then(serde_json::Value::as_str).unwrap_or_default() {
            "Running" | "Starting" => CellState::Running,
            "Created" | "Stopped" => CellState::Stopped,
            _ => CellState::Broken,
        };
        out.push(Listed { name, state, id: None });
    }
    Ok(out)
}

impl Microsandbox {
    /// `msb` through `runner`, with `home` as its `MSB_HOME`, and
    /// `libkrunfw` as its `MSB_LIBKRUNFW_PATH` when `msb` would not find
    /// the library by itself.
    pub fn new(runner: Arc<dyn Runner>, msb: PathBuf, home: String, libkrunfw: Option<PathBuf>) -> Result<Microsandbox, Error> {
        crate::process::check_root(&home)?;
        Ok(Microsandbox { runner, msb, home, libkrunfw })
    }

    /// `msb` on this machine's PATH, with `home` such as
    /// `<ADYTUM_HOME>/microsandbox`. A `libkrunfw` beside `msb` or in the
    /// `lib` folder above it is passed on, as the release lays them out.
    pub fn system(home: &Path) -> Result<Microsandbox, Error> {
        let msb = find_on_path("msb").unwrap_or_else(|| PathBuf::from("msb"));
        let libkrunfw = msb.parent().and_then(libkrunfw_near);
        Microsandbox::new(Arc::new(SystemRunner::new()), msb, home.to_string_lossy().into_owned(), libkrunfw)
    }

    /// `msb` inside a Lima cell made with `microsandbox` on, through the
    /// cell's runner, which runs as root there.
    pub fn in_cell(runner: Arc<dyn Runner>) -> Microsandbox {
        let lib = format!("/usr/local/lib/adytum/microsandbox-{VERSION}/lib/libkrunfw.so.{LIBKRUNFW_VERSION}");
        Microsandbox { runner, msb: PathBuf::from("/usr/local/bin/msb"), home: IN_CELL_HOME.to_owned(), libkrunfw: Some(PathBuf::from(lib)) }
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(&self.msb).env("MSB_HOME", &self.home).pass_env(&["PATH", "HOME"]);
        if let Some(lib) = &self.libkrunfw {
            cmd = cmd.env("MSB_LIBKRUNFW_PATH", lib);
        }
        cmd
    }

    async fn run_ok(&self, cmd: Command, what: &str) -> Result<Output, Error> {
        let out = self.runner.run(&cmd).await?;
        if out.success() {
            return Ok(out);
        }
        Err(failure(what, &out))
    }

    async fn state(&self, name: &CellName) -> Result<CellState, Error> {
        self.list().await?.into_iter().find(|l| &l.name == name).map(|l| l.state).ok_or_else(|| Error::NotFound { name: name.to_string() })
    }

    /// `msb exec` starts a stopped sandbox for the command; Adytum runs
    /// commands only in a cell that was started.
    async fn require_running(&self, name: &CellName) -> Result<(), Error> {
        match self.state(name).await? {
            CellState::Running => Ok(()),
            _ => Err(Error::Unsupported { what: format!("a command in {name} while it is stopped (start it first)") }),
        }
    }

    /// `msb exec` for `argv`. `stream` forwards stdin and output as they
    /// come; otherwise the command gets `stdin` or EOF.
    fn exec_command(&self, name: &CellName, argv: &[String], env: &[(String, String)], user: &str, stream: bool, stdin: bool) -> Command {
        let mut cmd = self.cli().args(["exec", "--quiet", "--no-tty", "--user", user]);
        if stream {
            cmd = cmd.arg("--stream");
        } else if !stdin {
            cmd = cmd.arg("--no-stdin");
        }
        for (key, value) in env {
            cmd = cmd.arg("--env").arg(format!("{key}={value}"));
        }
        cmd.arg(name.as_str()).arg("--").args(argv)
    }

    fn user(owner: Option<&GuestUser>, root: bool) -> &str {
        match (owner.map(GuestUser::as_str), root) {
            (_, true) | (Some("root"), _) => ROOT,
            (Some(other), false) => other,
            (None, false) => CELL_USER,
        }
    }

    /// Whether the sandbox `name` carries the ledger's `id`.
    async fn carries(&self, name: &CellName, id: &CellId) -> Result<bool, Error> {
        let cmd = self.cli().args(["ls", "--format", "json", "--label"]).arg(format!("{CELL_LABEL}={id}")).deadline(QUICK_DEADLINE);
        let out = self.run_ok(cmd, "msb ls").await?;
        Ok(parse_ls(&out.stdout_lossy())?.iter().any(|l| &l.name == name))
    }
}

fn find_on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let found = std::env::split_paths(&path).map(|dir| dir.join(program)).find(|p| p.is_file())?;
    std::fs::canonicalize(&found).ok().or(Some(found))
}

fn libkrunfw_near(bin: &Path) -> Option<PathBuf> {
    let named = |dir: &Path| -> Option<PathBuf> {
        std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("libkrunfw.")))
    };
    named(bin).or_else(|| named(&bin.parent()?.join("lib")))
}

#[async_trait]
impl Driver for Microsandbox {
    async fn create(&self, spec: &CellSpec, id: &CellId) -> Result<(), Error> {
        crate::policy::check_spec(spec)?;
        let Kind::Microsandbox(options) = &spec.kind else { return Err(Error::Unsupported { what: "a cell of another kind".to_owned() }) };
        let refuse = |what: &str| Err(Error::Unsupported { what: what.to_owned() });
        if !spec.mounts.is_empty() {
            return refuse("host folders in a microsandbox cell (copy them in instead)");
        }
        if !spec.ports.is_empty() {
            return refuse("published ports on a microsandbox cell");
        }
        if spec.network.is_some() {
            return refuse("a named network for a microsandbox cell");
        }
        if spec.clone_from.is_some() {
            return refuse("cloning a microsandbox cell");
        }
        let mut cmd = self
            .cli()
            .args(["create", "--quiet", "--name", spec.name.as_str()])
            .args(["--label", OURS_LABEL, "--label"])
            .arg(format!("{WALL_LABEL}={}", spec.wall))
            .arg("--label")
            .arg(format!("{CELL_LABEL}={id}"))
            .args(["--user", CELL_USER, "--cpus"])
            .arg(spec.resources.cpus.to_string())
            .arg("--memory")
            .arg(format!("{}M", spec.resources.memory_mib));
        cmd = if spec.sealed { cmd.arg("--no-net") } else { cmd.args(["--net", "public", "--net-rule", OPEN_RULES]) };
        let out = self.runner.run(&cmd.arg(options.image.as_str()).deadline(CREATE_DEADLINE)).await?;
        if !out.success() {
            return Err(failure("msb create", &out));
        }
        // `msb create` boots the sandbox; a new cell is stopped.
        self.stop(&spec.name).await
    }

    async fn start(&self, name: &CellName) -> Result<(), Error> {
        self.state(name).await?;
        self.run_ok(self.cli().args(["start", "--quiet", name.as_str()]).deadline(QUICK_DEADLINE), "msb start").await.map(drop)
    }

    async fn exec(&self, name: &CellName, argv: &[String], opts: ExecOpts) -> Result<Output, Error> {
        check_command(argv, &opts.env)?;
        self.require_running(name).await?;
        let mut cmd = self.exec_command(name, argv, &opts.env, Microsandbox::user(None, opts.root), false, opts.stdin.is_some());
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
        check_command(argv, &opts.env)?;
        self.require_running(name).await?;
        let mut cmd = self.exec_command(name, argv, &opts.env, Microsandbox::user(None, opts.root), true, true);
        if let Some(deadline) = opts.deadline {
            cmd = cmd.deadline(deadline);
        }
        self.runner.duplex(&cmd).await
    }

    async fn copy_in(&self, name: &CellName, host: &Path, guest: &str, owner: Option<&GuestUser>) -> Result<(), Error> {
        check_guest_path(guest)?;
        self.require_running(name).await?;
        let user = Microsandbox::user(owner, false);
        let as_owner = |argv: Vec<String>| self.exec_command(name, &argv, &[], user, true, true);
        let local = SystemRunner::new();
        let channel = Channel { local: &local, remote: &*self.runner, as_owner: &as_owner, fail: &failure, quick: QUICK_DEADLINE, deadline: COPY_DEADLINE };
        copy::send(&channel, host, guest).await
    }

    async fn copy_out(&self, name: &CellName, guest: &str, host: &Path) -> Result<(), Error> {
        check_guest_path(guest)?;
        self.require_running(name).await?;
        let as_owner = |argv: Vec<String>| self.exec_command(name, &argv, &[], CELL_USER, true, true);
        let local = SystemRunner::new();
        let channel = Channel { local: &local, remote: &*self.runner, as_owner: &as_owner, fail: &failure, quick: QUICK_DEADLINE, deadline: COPY_DEADLINE };
        copy::fetch(&channel, guest, host).await
    }

    async fn stop(&self, name: &CellName) -> Result<(), Error> {
        if self.state(name).await? != CellState::Running {
            return Ok(());
        }
        let out = self.runner.run(&self.cli().args(["stop", "--quiet", "--timeout", STOP_SECONDS, name.as_str()]).deadline(QUICK_DEADLINE + QUICK_DEADLINE)).await?;
        if out.success() {
            return Ok(());
        }
        // A guest that does not stop in time is stopped hard.
        self.run_ok(self.cli().args(["stop", "--quiet", "--force", name.as_str()]).deadline(QUICK_DEADLINE), "msb stop").await.map(drop)
    }

    /// Only the sandbox that carries `id`: one that took the name since is
    /// someone else's, and is left alone.
    async fn remove(&self, name: &CellName, id: &CellId) -> Result<(), Error> {
        if !self.carries(name, id).await? {
            return Err(Error::NotFound { name: name.to_string() });
        }
        self.run_ok(self.cli().args(["rm", "--quiet", "--force", name.as_str()]).deadline(QUICK_DEADLINE), "msb rm").await.map(drop)
    }

    async fn list(&self) -> Result<Vec<Listed>, Error> {
        let out = self.run_ok(self.cli().args(["ls", "--format", "json", "--label", OURS_LABEL]).deadline(QUICK_DEADLINE), "msb ls").await?;
        parse_ls(&out.stdout_lossy())
    }
}
