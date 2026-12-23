//! Container cells through a docker-compatible command: `nerdctl` as root
//! inside a Lima cell, or `docker` on this machine. Every container runs
//! under gVisor unless its options say runc, as an unprivileged user with no
//! capabilities and no way to gain any, and a sealed one has no network. Copies go through `tar` and
//! `dd` in the container, as the copy's owner, never through `cp`, which
//! nerdctl documents as unsafe with an untrusted container. The image needs
//! `sleep`, and for copies `tar`, `dd`, `chmod`, `cat` and `test`, as busybox and
//! every common base image have them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::copy::{self, Channel};
use crate::exec::{tail, Command, Duplex, Output, Runner, SystemRunner};
use crate::verify::Outside;
use crate::{check_command, check_guest_path, CellId, CellName, CellSpec, CellState, Driver, Error, ExecOpts, GuestUser, Kind, Listed, Refusal, RefusalCode, Runtime};

/// The user a container's commands run as. It has no name in most images,
/// and needs none.
pub const CELL_USER: &str = "1000:1000";
const ROOT: &str = "0:0";
pub const WALL_LABEL: &str = "adytum.wall";
/// The ledger's id for the cell: what proves a container is the one made.
pub const CELL_LABEL: &str = "adytum.cell";
/// On a container with a named network: the bridge it is on, so removing
/// the last one there removes the bridge.
pub const NETWORK_LABEL: &str = "adytum.network";

const PULL_DEADLINE: Duration = Duration::from_secs(30 * 60);
const COPY_DEADLINE: Duration = Duration::from_secs(10 * 60);
const QUICK_DEADLINE: Duration = Duration::from_secs(2 * 60);

pub struct Oci {
    runner: Arc<dyn Runner>,
    program: PathBuf,
    pass: &'static [&'static str],
    gvisor: &'static str,
    /// Whether the program shows a container as containerd keeps it
    /// (`inspect --mode native`), as nerdctl does and docker does not.
    native: bool,
}

impl Oci {
    /// `program` takes docker's arguments; nothing of this process's
    /// environment is passed to it.
    pub fn new(runner: Arc<dyn Runner>, program: impl Into<PathBuf>) -> Oci {
        Oci { runner, program: program.into(), pass: &[], gvisor: "io.containerd.runsc.v1", native: true }
    }

    /// `docker` on this machine, with the variables it finds its daemon by.
    /// gVisor is the runtime docker knows as `runsc`.
    pub fn docker() -> Oci {
        Oci { pass: &["PATH", "HOME", "DOCKER_HOST", "DOCKER_CONTEXT", "DOCKER_CONFIG"], gvisor: "runsc", native: false, ..Oci::new(Arc::new(SystemRunner::new()), "docker") }
    }

    /// `nerdctl` through `runner`, such as a Lima cell's
    /// [`Host::runner`](crate::Host::runner).
    pub fn nerdctl(runner: Arc<dyn Runner>) -> Oci {
        Oci::new(runner, "nerdctl")
    }

    fn cli(&self) -> Command {
        Command::new(&self.program).pass_env(self.pass)
    }

    async fn run_ok(&self, cmd: Command, what: &str) -> Result<Output, Error> {
        let out = self.runner.run(&cmd).await?;
        if out.success() {
            return Ok(out);
        }
        Err(failure(what, &out))
    }

    async fn require(&self, name: &CellName) -> Result<CellState, Error> {
        self.list().await?.into_iter().find(|c| &c.name == name).map(|c| c.state).ok_or_else(|| Error::NotFound { name: name.to_string() })
    }

    fn exec_command(&self, name: &CellName, argv: &[String], opts: &ExecOpts, interactive: bool) -> Result<Command, Error> {
        check_command(argv, &opts.env)?;
        let mut cmd = self.cli().arg("exec");
        if interactive {
            cmd = cmd.arg("-i");
        }
        cmd = cmd.args(["--user", if opts.root { ROOT } else { CELL_USER }]);
        for (key, value) in &opts.env {
            cmd = cmd.arg("-e").arg(format!("{key}={value}"));
        }
        Ok(cmd.arg(name.as_str()).args(argv))
    }

    fn channel_user(owner: Option<&GuestUser>) -> &str {
        owner.map_or(CELL_USER, GuestUser::as_str)
    }
}

/// Never `NotFound`: what a container prints can look like the runtime's
/// own words. Whether a container exists is read from `ps` alone.
fn failure(what: &str, out: &Output) -> Error {
    let stderr = if out.timed_out { "It did not finish before its deadline and was stopped.".to_owned() } else { tail(&out.stderr_lossy()) };
    Error::Tool { what: what.to_owned(), status: out.status, stderr }
}

/// docker and nerdctl both refuse a name in use; the name is someone
/// else's then, and nothing is to be cleaned up.
fn name_in_use(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("already in use") || s.contains("is already used") || s.contains("conflict")
}

/// nerdctl ends a failed command's stderr with a line of its own, which
/// holds the command's exit code; nerdctl itself exits 1.
fn without_exec_note(mut out: Output) -> Output {
    let text = out.stderr_lossy();
    let body = text.trim_end_matches('\n');
    let (rest, last) = body.rsplit_once('\n').unwrap_or(("", body));
    if let Some((_, code)) = last.split_once("msg=\"exec failed with exit code ") {
        if let Ok(code) = code.trim_end_matches('"').trim().parse::<i32>() {
            out.status = Some(code);
        }
        out.stderr = if rest.is_empty() { Vec::new() } else { format!("{rest}\n").into_bytes() };
    }
    out
}

/// docker says `State`; nerdctl says only `Status`, such as `Up` or
/// `Exited (0) 3 seconds ago`.
fn state_of(entry: &serde_json::Value) -> CellState {
    let text = |key: &str| entry.get(key).and_then(serde_json::Value::as_str).unwrap_or_default().to_ascii_lowercase();
    let (state, status) = (text("State"), text("Status"));
    match state.as_str() {
        "running" => CellState::Running,
        "created" | "exited" => CellState::Stopped,
        "" if status.starts_with("up") => CellState::Running,
        "" if status.starts_with("created") || status.starts_with("exited") => CellState::Stopped,
        _ => CellState::Broken,
    }
}

/// One JSON object per line, as `ps --format '{{json .}}'` prints them.
/// Only containers Adytum made: named `adytum-*` and carrying the
/// `adytum.cell` label with the id they were made with.
pub fn parse_ps(text: &str) -> Result<Vec<Listed>, Error> {
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let entry: serde_json::Value =
            serde_json::from_str(line).map_err(|e| Error::Tool { what: "ps".to_owned(), status: Some(0), stderr: format!("its output was not JSON: {e}") })?;
        let labels = entry.get("Labels").and_then(serde_json::Value::as_str).unwrap_or_default();
        let Some(id) = labels.split(',').find_map(|l| l.strip_prefix(&format!("{CELL_LABEL}="))?.parse::<CellId>().ok()) else { continue };
        let names = entry.get("Names").and_then(serde_json::Value::as_str).unwrap_or_default();
        for name in names.split(',').filter_map(|n| n.trim().trim_start_matches('/').parse::<CellName>().ok()) {
            out.push(Listed { name, state: state_of(&entry), id: Some(id) });
        }
    }
    Ok(out)
}

/// The strings of a JSON list; `null`, as docker writes an empty one, is
/// none, and anything else is not a list Adytum can read.
fn strings(list: Option<&serde_json::Value>, name: impl Fn(&serde_json::Value) -> Option<&str>) -> Option<Vec<String>> {
    match list? {
        serde_json::Value::Null => Some(Vec::new()),
        // An entry with no name still counts, so nothing odd reads as nothing.
        serde_json::Value::Array(all) => Some(all.iter().map(|v| name(v).unwrap_or("something unnamed").to_owned()).collect()),
        _ => None,
    }
}

/// Whether docker's network mode is the host's network. A container on
/// another's network has whatever network that one has.
fn own_or_host(mode: &str) -> Option<bool> {
    let joined = mode.is_empty() || mode.starts_with("container:") || mode.starts_with("ns:");
    (!joined).then_some(mode == "host")
}

/// What `docker inspect` says of a container, or `nerdctl inspect --mode
/// native`, whose `Spec` is the OCI configuration runc or runsc was given.
/// What neither says is left `None`.
pub fn parse_inspect(text: &str) -> Result<Outside, Error> {
    let bad = |why: String| Error::Tool { what: "inspect".to_owned(), status: Some(0), stderr: why };
    let all: Vec<serde_json::Value> = serde_json::from_str(text).map_err(|e| bad(format!("its output was not a JSON list: {e}")))?;
    let [entry] = all.as_slice() else { return Err(bad(format!("it named {} containers", all.len()))) };
    if let Some(host) = entry.get("HostConfig").filter(|h| h.is_object()) {
        let options = strings(host.get("SecurityOpt"), serde_json::Value::as_str);
        // docker lists what was added to its default set, and the set is gone
        // only when ALL was dropped.
        let dropped = strings(host.get("CapDrop"), serde_json::Value::as_str);
        let added = strings(host.get("CapAdd"), serde_json::Value::as_str);
        let capabilities = dropped.zip(added).map(|(dropped, mut added)| {
            if !dropped.iter().any(|c| c.eq_ignore_ascii_case("ALL")) {
                added.push("the-default-set".to_owned());
            }
            added
        });
        return Ok(Outside {
            runtime: host.get("Runtime").and_then(serde_json::Value::as_str).map(str::to_owned),
            privileged: host.get("Privileged").and_then(serde_json::Value::as_bool),
            devices: strings(host.get("Devices"), |d| d.get("PathOnHost")?.as_str()),
            capabilities,
            host_network: host.get("NetworkMode").and_then(serde_json::Value::as_str).and_then(own_or_host),
            no_new_privs: options.map(|o| o.iter().any(|s| matches!(s.as_str(), "no-new-privileges" | "no-new-privileges:true" | "no-new-privileges=true"))),
            monitor: None,
        });
    }
    let Some(spec) = entry.get("Spec").filter(|s| s.is_object()) else { return Err(bad("it said nothing of how the container was made".to_owned())) };
    let at = |path: &str| spec.pointer(path);
    // A set that is not there is empty: the OCI configuration leaves it out.
    let sets = ["bounding", "effective", "permitted", "inheritable", "ambient"];
    let listed = |path: &str, name: fn(&serde_json::Value) -> Option<&str>| at(path).map_or_else(|| Some(Vec::new()), |list| strings(Some(list), name));
    let held: Option<Vec<Vec<String>>> = sets.iter().map(|s| listed(&format!("/process/capabilities/{s}"), serde_json::Value::as_str)).collect();
    let held = held.map(|sets| {
        let mut held = sets.concat();
        held.sort();
        held.dedup();
        held
    });
    let network = |all: &Vec<serde_json::Value>| match all.iter().find(|n| n.get("type").and_then(serde_json::Value::as_str) == Some("network")) {
        None => Some(true),
        // One with a path was there before the container, and may be the host's.
        Some(joined) if joined.get("path").is_some_and(|p| p.as_str() != Some("")) => None,
        Some(_) => Some(false),
    };
    Ok(Outside {
        runtime: entry.pointer("/Runtime/Name").and_then(serde_json::Value::as_str).map(str::to_owned),
        // Only a privileged container sees all of /proc: nothing is masked.
        privileged: at("/linux").map(|_| at("/linux/maskedPaths").and_then(serde_json::Value::as_array).is_none_or(Vec::is_empty)),
        devices: at("/linux").and_then(|_| listed("/linux/devices", |d| d.get("path")?.as_str())),
        capabilities: at("/process").and(held),
        host_network: at("/linux/namespaces").and_then(serde_json::Value::as_array).and_then(network),
        no_new_privs: at("/process").map(|p| p.get("noNewPrivileges").and_then(serde_json::Value::as_bool).unwrap_or(false)),
        monitor: None,
    })
}

/// The bridge of a named network, from its wall and name as a Lima
/// network's is, so one name behind two walls is two bridges.
fn bridge_name(wall: &crate::Wall, network: &crate::NetworkName) -> String {
    use std::fmt::Write as _;
    let mut name = String::from(BRIDGE_PREFIX);
    for byte in crate::model::network_digest(wall, network).iter().take(BRIDGE_HASH_CHARS / 2) {
        let _ = write!(name, "{byte:02x}");
    }
    name
}

fn is_bridge_name(name: &str) -> bool {
    name.strip_prefix(BRIDGE_PREFIX).is_some_and(|h| h.len() == BRIDGE_HASH_CHARS && h.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)))
}

const BRIDGE_PREFIX: &str = "adytum-";
const BRIDGE_HASH_CHARS: usize = 20;

impl Oci {
    /// Makes the wall's bridge for `network` if it is not there yet.
    async fn bridge(&self, wall: &crate::Wall, network: &crate::NetworkName) -> Result<String, Error> {
        let name = bridge_name(wall, network);
        if self.runner.run(&self.cli().args(["network", "inspect", &name]).deadline(QUICK_DEADLINE)).await?.success() {
            return Ok(name);
        }
        let made = self.runner.run(&self.cli().args(["network", "create", "--label"]).arg(format!("{WALL_LABEL}={wall}")).arg(&name).deadline(QUICK_DEADLINE)).await?;
        // Another create may have made it in between.
        if made.success() || made.stderr_lossy().contains("already exists") {
            return Ok(name);
        }
        Err(failure("network create", &made))
    }
}

#[async_trait]
impl Driver for Oci {
    async fn create(&self, spec: &CellSpec, id: &CellId) -> Result<(), Error> {
        crate::policy::check_spec(spec)?;
        let Kind::Container(options) = &spec.kind else { return Err(Error::Unsupported { what: "a cell of another kind".to_owned() }) };
        let refuse = |what: &str| Err(Error::Unsupported { what: what.to_owned() });
        if !spec.mounts.is_empty() {
            return refuse("host folders in a container cell (copy them in instead)");
        }
        if spec.network.is_some() && spec.parent.is_none() {
            return refuse("a named network for a container on this machine");
        }
        if spec.network.is_some() && spec.sealed {
            return refuse("a named network for a sealed container cell (it has no network)");
        }
        if spec.clone_from.is_some() {
            return refuse("cloning a container cell");
        }
        // Nested cells publish nothing and a container here is sealed, so no
        // container has a network to publish from.
        if !spec.ports.is_empty() {
            return refuse("published ports on a container cell");
        }
        let image = options.image.as_str();
        self.run_ok(self.cli().args(["pull", "--quiet", image]).deadline(PULL_DEADLINE), "pull").await?;
        let bridge = match &spec.network {
            Some(network) => Some(self.bridge(&spec.wall, network).await?),
            None => None,
        };
        let mut cmd = self
            .cli()
            .args(["create", "--name", spec.name.as_str()])
            .arg("--label")
            .arg(format!("{WALL_LABEL}={}", spec.wall))
            .arg("--label")
            .arg(format!("{CELL_LABEL}={id}"))
            .args(["--init", "--user", CELL_USER, "--cap-drop", "ALL", "--security-opt", "no-new-privileges", "--pids-limit", "4096"])
            // Its main process only sleeps; and gVisor's shim cannot write nerdctl's own log.
            .args(["--log-driver", "none"])
            .arg("--cpus")
            .arg(spec.resources.cpus.to_string())
            .arg("--memory")
            .arg(format!("{}m", spec.resources.memory_mib))
            // Memory and swap together: without it docker adds as much swap again.
            .arg("--memory-swap")
            .arg(format!("{}m", spec.resources.memory_mib));
        if options.runtime == Runtime::Gvisor {
            cmd = cmd.args(["--runtime", self.gvisor]);
        }
        if spec.sealed {
            cmd = cmd.args(["--network", "none"]);
        }
        if let Some(bridge) = &bridge {
            cmd = cmd.args(["--network", bridge]).arg("--label").arg(format!("{NETWORK_LABEL}={bridge}"));
        }
        let cmd = cmd.arg(image).args(["sleep", "infinity"]).deadline(QUICK_DEADLINE);
        let out = self.runner.run(&cmd).await?;
        if out.success() {
            return Ok(());
        }
        if name_in_use(&out.stderr_lossy()) {
            return Err(Refusal::new(
                RefusalCode::NameTaken,
                format!("Something else took the name {} while its image was pulled.", spec.name),
                "Pick another name; Adytum leaves that container alone.",
            )
            .into());
        }
        Err(failure("create", &out))
    }

    async fn start(&self, name: &CellName) -> Result<(), Error> {
        self.require(name).await?;
        self.run_ok(self.cli().args(["start", name.as_str()]).deadline(QUICK_DEADLINE), "start").await.map(drop)
    }

    async fn exec(&self, name: &CellName, argv: &[String], opts: ExecOpts) -> Result<Output, Error> {
        let mut cmd = self.exec_command(name, argv, &opts, opts.stdin.is_some())?;
        if let Some(bytes) = opts.stdin {
            cmd = cmd.stdin_bytes(bytes);
        }
        if let Some(deadline) = opts.deadline {
            cmd = cmd.deadline(deadline);
        }
        Ok(without_exec_note(self.runner.run(&cmd).await?))
    }

    async fn stream(&self, name: &CellName, argv: &[String], opts: ExecOpts) -> Result<Duplex, Error> {
        if opts.stdin.is_some() {
            return Err(Error::Unsupported { what: "stdin bytes for a stream (write them to the stream)".to_owned() });
        }
        let mut cmd = self.exec_command(name, argv, &opts, true)?;
        if let Some(deadline) = opts.deadline {
            cmd = cmd.deadline(deadline);
        }
        Ok(self.runner.duplex(&cmd).await?.map_end(without_exec_note))
    }

    async fn copy_in(&self, name: &CellName, host: &Path, guest: &str, owner: Option<&GuestUser>) -> Result<(), Error> {
        check_guest_path(guest)?;
        let user = Oci::channel_user(owner);
        let as_owner = |argv: Vec<String>| self.cli().args(["exec", "-i", "--user", user, name.as_str()]).args(argv);
        let fail = |what: &str, out: &Output| failure(what, &without_exec_note(out.clone()));
        let local = SystemRunner::new();
        let channel = Channel { local: &local, remote: &*self.runner, as_owner: &as_owner, fail: &fail, quick: QUICK_DEADLINE, deadline: COPY_DEADLINE };
        copy::send(&channel, host, guest).await
    }

    async fn copy_out(&self, name: &CellName, guest: &str, host: &Path) -> Result<(), Error> {
        check_guest_path(guest)?;
        let as_owner = |argv: Vec<String>| self.cli().args(["exec", "-i", "--user", CELL_USER, name.as_str()]).args(argv);
        let fail = |what: &str, out: &Output| failure(what, &without_exec_note(out.clone()));
        let local = SystemRunner::new();
        let channel = Channel { local: &local, remote: &*self.runner, as_owner: &as_owner, fail: &fail, quick: QUICK_DEADLINE, deadline: COPY_DEADLINE };
        copy::fetch(&channel, guest, host).await
    }

    async fn stop(&self, name: &CellName) -> Result<(), Error> {
        self.require(name).await?;
        self.run_ok(self.cli().args(["stop", name.as_str()]).deadline(QUICK_DEADLINE), "stop").await.map(drop)
    }

    /// Only the container that carries `id`: one that took the name since
    /// is someone else's, and is left alone.
    async fn remove(&self, name: &CellName, id: &CellId) -> Result<(), Error> {
        let ours = self.list().await?.into_iter().any(|l| &l.name == name && l.id.as_ref() == Some(id));
        if !ours {
            return Err(Error::NotFound { name: name.to_string() });
        }
        let label = format!("{{{{ index .Config.Labels \"{NETWORK_LABEL}\" }}}}");
        let bridge = self.run_ok(self.cli().args(["inspect", "--format", &label, name.as_str()]).deadline(QUICK_DEADLINE), "inspect").await?;
        let bridge = bridge.stdout_lossy().trim().to_owned();
        self.run_ok(self.cli().args(["rm", "--force", name.as_str()]).deadline(QUICK_DEADLINE), "rm").await?;
        if !is_bridge_name(&bridge) {
            return Ok(());
        }
        // The bridge goes with the last container on it.
        let out = self.runner.run(&self.cli().args(["network", "rm", &bridge]).deadline(QUICK_DEADLINE)).await?;
        if out.success() || out.stderr_lossy().contains("in use") {
            return Ok(());
        }
        Err(failure("network rm", &out))
    }

    async fn outside(&self, name: &CellName) -> Result<Outside, Error> {
        let mode: &[&str] = if self.native { &["inspect", "--mode", "native"] } else { &["inspect", "--type", "container"] };
        let out = self.run_ok(self.cli().args(mode).arg(name.as_str()).deadline(QUICK_DEADLINE), "inspect").await?;
        parse_inspect(&out.stdout_lossy())
    }

    async fn list(&self) -> Result<Vec<Listed>, Error> {
        let out = self.run_ok(self.cli().args(["ps", "--all", "--format", "{{json .}}"]).deadline(QUICK_DEADLINE), "ps").await?;
        parse_ps(&out.stdout_lossy())
    }
}
