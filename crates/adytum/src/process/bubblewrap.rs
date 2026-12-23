//! bubblewrap cells on Linux: a folder, and `bwrap` around every command,
//! with user, process, network, IPC and host-name namespaces of its own. The
//! command sees the host's `/usr` and `/etc` read-only, its own `home` at
//! `/home/cell` and its own `tmp` at `/tmp`, and nothing else of the host's
//! files. It has no network at all: its network namespace holds only a
//! loopback of its own. It cannot make user namespaces of its own, and its
//! processes end with the command.
//!
//! On this machine `bwrap` runs as the person who runs Adytum; in a Lima
//! cell it runs as that cell's unprivileged user, through `setpriv`. Either
//! way the command's user ids are those of its own user namespace, mapped
//! to that unprivileged user: "root" with `ExecOpts::root` is root only
//! there, with no capabilities. A flaw in the kernel is a flaw in the wall,
//! since the kernel is the host's.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;

use crate::copy::{self, Channel};
use crate::exec::{Command, Duplex, Output, Runner, SystemRunner};
use crate::process::{check_copy_path, check_root, failure, tool, Folders, COPY_DEADLINE, QUICK_DEADLINE};
use crate::{check_command, CellId, CellName, CellSpec, Driver, Error, ExecOpts, GuestUser, Kind, Listed};

/// Where the cell's own folder appears to its commands.
pub const HOME: &str = "/home/cell";
pub const TMP: &str = "/tmp";
pub const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
/// The user and group a command runs as inside its namespace.
pub const CELL_UID: &str = "1000";
/// Where a Lima cell keeps its bubblewrap cells.
pub const IN_CELL_ROOT: &str = "/var/lib/adytum/bubblewrap";
/// The Lima cell's unprivileged user, which runs `bwrap` there.
pub const IN_CELL_USER: &str = "cell";

pub struct Bubblewrap {
    runner: Arc<dyn Runner>,
    root: String,
    /// Who runs `bwrap`, when the runner itself runs as root.
    user: Option<String>,
}

impl Bubblewrap {
    /// Cells under `root`, with `bwrap` run as the runner's own user.
    pub fn new(runner: Arc<dyn Runner>, root: String) -> Result<Bubblewrap, Error> {
        check_root(&root)?;
        Ok(Bubblewrap { runner, root, user: None })
    }

    /// Cells inside a Lima cell, through `runner`, which runs as root there,
    /// such as the cell's [`Host::runner`](crate::Host::runner). `bwrap`
    /// runs as the cell's unprivileged user.
    pub fn in_cell(runner: Arc<dyn Runner>) -> Bubblewrap {
        Bubblewrap { runner, root: IN_CELL_ROOT.to_owned(), user: Some(IN_CELL_USER.to_owned()) }
    }

    /// Cells under `root` on this machine, such as `<ADYTUM_HOME>/bubblewrap`.
    pub fn system(root: &Path) -> Result<Bubblewrap, Error> {
        Bubblewrap::new(Arc::new(SystemRunner::new()), root.to_string_lossy().into_owned())
    }

    fn folders(&self) -> Folders<'_> {
        Folders { runner: &*self.runner, root: &self.root }
    }

    fn uid(owner: Option<&GuestUser>, root: bool) -> Result<&'static str, Error> {
        match (owner.map(GuestUser::as_str), root) {
            (_, true) | (Some("root"), _) => Ok("0"),
            (None | Some("cell"), false) => Ok(CELL_UID),
            (Some(other), false) => Err(Error::Unsupported { what: format!("the owner {other} in a bubblewrap cell (it has cell and root)") }),
        }
    }

    fn wrap(&self, name: &CellName, argv: &[String], env: &[(String, String)], uid: &str) -> Result<Command, Error> {
        check_command(argv, env)?;
        Ok(self.command(name, argv, env, uid))
    }

    /// The `bwrap` line for `argv`, which the caller checked or made.
    fn command(&self, name: &CellName, argv: &[String], env: &[(String, String)], uid: &str) -> Command {
        let dir = self.folders().dir(name);
        let mut cmd = match &self.user {
            Some(user) => tool("setpriv").arg(format!("--reuid={user}")).arg(format!("--regid={user}")).args(["--init-groups", "--inh-caps=-all", "--", "bwrap"]),
            None => tool("bwrap"),
        };
        cmd = cmd
            .args(["--unshare-user", "--unshare-ipc", "--unshare-pid", "--unshare-net", "--unshare-uts", "--unshare-cgroup-try", "--disable-userns"])
            .args(["--die-with-parent", "--new-session", "--cap-drop", "ALL", "--hostname", "adytum"])
            .args(["--uid", uid, "--gid", uid])
            .args(["--ro-bind", "/usr", "/usr"])
            .args(["--ro-bind-try", "/bin", "/bin", "--ro-bind-try", "/sbin", "/sbin", "--ro-bind-try", "/lib", "/lib", "--ro-bind-try", "/lib64", "/lib64"])
            .args(["--ro-bind", "/etc", "/etc", "--proc", "/proc", "--dev", "/dev"])
            .arg("--bind")
            .arg(format!("{dir}/home"))
            .arg(HOME)
            .arg("--bind")
            .arg(format!("{dir}/tmp"))
            .arg(TMP)
            .args(["--chdir", HOME, "--clearenv"])
            .args(["--setenv", "HOME", HOME, "--setenv", "TMPDIR", TMP, "--setenv", "PATH", PATH, "--setenv", "LANG", "C.UTF-8"]);
        for (key, value) in env {
            cmd = cmd.arg("--setenv").arg(key).arg(value);
        }
        cmd.arg("--").args(argv)
    }

    /// What pkill finds this cell's `bwrap` processes by: the start of the
    /// line [`Bubblewrap::command`] writes, up to the cell's own folder. A
    /// pattern that misses reads as nothing to end, so only what POSIX calls
    /// special is escaped (GNU reads `\'` and `\<` as anchors), and a byte
    /// outside ASCII is any byte, since pkill shows it as `?` without a
    /// locale.
    fn running_pattern(&self, name: &CellName) -> String {
        let mut dir = String::new();
        for c in self.folders().dir(name).chars() {
            if !c.is_ascii() {
                dir.push_str(&".".repeat(c.len_utf8()));
                continue;
            }
            if matches!(c, '.' | '[' | ']' | '(' | ')' | '{' | '}' | '*' | '+' | '?' | '|' | '^' | '$') {
                dir.push('\\');
            }
            dir.push(c);
        }
        format!("^([^ ]*/)?bwrap --unshare-user .* --bind {dir}/home {HOME} ")
    }

    /// Kills every command that runs in the cell. A sandbox's processes end
    /// with its `bwrap`, which runs outside it, where nothing in the cell can
    /// change what it is called.
    async fn end_commands(&self, name: &CellName) -> Result<(), Error> {
        let kill = tool("pkill").args(["--signal", "KILL", "--full", "--"]).arg(self.running_pattern(name));
        let out = self.runner.run(&kill.deadline(QUICK_DEADLINE)).await?;
        // 1 is pkill's word for nothing to end.
        if !matches!(out.status, Some(0 | 1)) || out.timed_out {
            return Err(failure("pkill", &out));
        }
        Ok(())
    }

    fn writable() -> [&'static str; 2] {
        [HOME, TMP]
    }
}

fn copy_failure(what: &str, out: &Output) -> Error {
    failure(what, out)
}

#[async_trait]
impl Driver for Bubblewrap {
    async fn create(&self, spec: &CellSpec, id: &CellId) -> Result<(), Error> {
        crate::policy::check_spec(spec)?;
        if !matches!(spec.kind, Kind::Bubblewrap) {
            return Err(Error::Unsupported { what: "a cell of another kind".to_owned() });
        }
        let refuse = |what: &str| Err(Error::Unsupported { what: what.to_owned() });
        if !spec.ports.is_empty() {
            return refuse("published ports on a bubblewrap cell (it has no network)");
        }
        if spec.network.is_some() {
            return refuse("a named network for a bubblewrap cell (it has no network)");
        }
        if !spec.mounts.is_empty() {
            return refuse("host folders in a bubblewrap cell (copy them in instead)");
        }
        if self.user.is_none() {
            let who = self.runner.run(&tool("id").arg("-u").deadline(QUICK_DEADLINE)).await?;
            if who.stdout_lossy().trim() == "0" {
                return refuse("a bubblewrap cell made by root (its commands would run as root outside their namespace; run Adytum as yourself)");
            }
        }
        self.folders().create(&spec.name, id, self.user.as_deref()).await
    }

    async fn start(&self, name: &CellName) -> Result<(), Error> {
        self.folders().set_running(name, true).await
    }

    async fn exec(&self, name: &CellName, argv: &[String], opts: ExecOpts) -> Result<Output, Error> {
        self.folders().require(name).await?;
        let mut cmd = self.wrap(name, argv, &opts.env, Bubblewrap::uid(None, opts.root)?)?;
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
        let mut cmd = self.wrap(name, argv, &opts.env, Bubblewrap::uid(None, opts.root)?)?;
        if let Some(deadline) = opts.deadline {
            cmd = cmd.deadline(deadline);
        }
        self.runner.duplex(&cmd).await
    }

    async fn copy_in(&self, name: &CellName, host: &Path, guest: &str, owner: Option<&GuestUser>) -> Result<(), Error> {
        check_copy_path(guest, &Bubblewrap::writable())?;
        let uid = Bubblewrap::uid(owner, false)?;
        self.folders().require(name).await?;
        let as_owner = |argv: Vec<String>| self.command(name, &argv, &[], uid);
        let local = SystemRunner::new();
        let channel = Channel { local: &local, remote: &*self.runner, as_owner: &as_owner, fail: &copy_failure, quick: QUICK_DEADLINE, deadline: COPY_DEADLINE };
        copy::send(&channel, host, guest).await
    }

    async fn copy_out(&self, name: &CellName, guest: &str, host: &Path) -> Result<(), Error> {
        check_copy_path(guest, &Bubblewrap::writable())?;
        self.folders().require(name).await?;
        let as_owner = |argv: Vec<String>| self.command(name, &argv, &[], CELL_UID);
        let local = SystemRunner::new();
        let channel = Channel { local: &local, remote: &*self.runner, as_owner: &as_owner, fail: &copy_failure, quick: QUICK_DEADLINE, deadline: COPY_DEADLINE };
        copy::fetch(&channel, guest, host).await
    }

    /// Ends every command that runs in the cell, then marks it stopped.
    async fn stop(&self, name: &CellName) -> Result<(), Error> {
        self.folders().require(name).await?;
        self.end_commands(name).await?;
        self.folders().set_running(name, false).await
    }

    /// Only the cell that carries `id`, and its commands first: one may run
    /// in a cell marked stopped too.
    async fn remove(&self, name: &CellName, id: &CellId) -> Result<(), Error> {
        if self.folders().require(name).await?.id.as_ref() != Some(id) {
            return Err(Error::NotFound { name: name.to_string() });
        }
        self.end_commands(name).await?;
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
