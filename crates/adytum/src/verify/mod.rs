//! Tests a running cell's wall instead of trusting it:
//! [`Cells::verify`](crate::Cells::verify)
//! (the command's `adytum verify`) looks at the cell from inside, through
//! its own driver, and from outside, on the host it runs on, and says for
//! each promise whether it holds, with what was seen.
//!
//! A check that could not be made is a failure, never a pass, and so is an
//! answer that was cut short. What programs in the cell say about it is only
//! as good as those programs: verify a cell before it runs anything you do
//! not trust. A cell that passes has passed these checks; that is not proof
//! that nothing gets out.

mod judge;
#[cfg(test)]
mod tests;

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use crate::egress::METADATA_HOSTS;
use crate::exec::{Command, Runner};
use crate::{Cell, CellName, Driver, Error, ExecOpts, Host};

const PROBE: &str = include_str!("probe.sh");
/// A variable every look inside is given, so an answer without its name is one
/// that could not read the names, not a cell with none.
const MARK_VARIABLE: &str = "ADYTUM_VERIFY";
const PROBE_DEADLINE: Duration = Duration::from_secs(60);
const QUICK_DEADLINE: Duration = Duration::from_secs(30);

/// The hosts of the model providers' APIs. A cell with a route to one can
/// send anything out in a request, whatever else is closed.
pub const MODEL_API_HOSTS: [&str; 4] = ["api.anthropic.com", "api.openai.com", "api.x.ai", "generativelanguage.googleapis.com"];

/// What was checked. The text is stable for scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckCode {
    /// The cell runs on a kernel of its own, not its host's.
    GuestKernel,
    /// A file made on the host for the check is nowhere in the cell.
    HostFileHidden,
    /// No connection to a public address or site, for a cell with no network.
    EgressPublic,
    /// No connection to a model provider's API.
    EgressModelApi,
    /// No connection to a cloud's metadata service, for every cell.
    EgressMetadata,
    /// No container runtime's socket the cell could ask for a container.
    RuntimeSocket,
    /// No variable in the cell is named as a provider's credential.
    ProviderCredential,
    /// Its commands hold no Linux capability.
    Capabilities,
    /// Its commands can gain no privilege, for a wall made of processes.
    NoNewPrivs,
    /// A seccomp filter is on, for a wall made of processes.
    Seccomp,
    /// The VM's monitor is confined on its host.
    VmMonitor,
    /// It does not share its host's network.
    HostNetwork,
    /// It is not a privileged container and has no device of its host's.
    Privileged,
}

impl CheckCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GuestKernel => "guest_kernel",
            Self::HostFileHidden => "host_file_hidden",
            Self::EgressPublic => "egress_public",
            Self::EgressModelApi => "egress_model_api",
            Self::EgressMetadata => "egress_metadata",
            Self::RuntimeSocket => "runtime_socket",
            Self::ProviderCredential => "provider_credential",
            Self::Capabilities => "capabilities",
            Self::NoNewPrivs => "no_new_privs",
            Self::Seccomp => "seccomp",
            Self::VmMonitor => "vm_monitor",
            Self::HostNetwork => "host_network",
            Self::Privileged => "privileged",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
    /// The cell never promised it, or its kind has no such thing.
    NotApplicable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    pub code: CheckCode,
    pub verdict: Verdict,
    /// Whether the check was made. One that could not be is a failure with
    /// this `false`, so a caller can tell an open wall from an unknown one.
    pub checked: bool,
    /// What was seen, in Adytum's words.
    pub evidence: String,
}

impl Check {
    fn new(code: CheckCode, held: bool, evidence: impl Into<String>) -> Check {
        Check { code, verdict: if held { Verdict::Pass } else { Verdict::Fail }, checked: true, evidence: evidence.into() }
    }

    fn not_applicable(code: CheckCode, why: impl Into<String>) -> Check {
        Check { code, verdict: Verdict::NotApplicable, checked: true, evidence: why.into() }
    }

    fn unchecked(code: CheckCode, why: impl std::fmt::Display) -> Check {
        Check { code, verdict: Verdict::Fail, checked: false, evidence: format!("Could not be checked: {why}") }
    }
}

/// What [`Cells::verify`](crate::Cells::verify) found, one [`Check`] per
/// [`CheckCode`], always all of them and in the same order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verification {
    pub name: CellName,
    /// Nothing failed, and nothing was left unchecked.
    pub ok: bool,
    pub checks: Vec<Check>,
}

impl Verification {
    pub fn get(&self, code: CheckCode) -> Option<&Check> {
        self.checks.iter().find(|c| c.code == code)
    }
}

/// One line per check, and a last line that says how it came out.
pub fn render_human(found: &Verification) -> String {
    let mut out = String::new();
    for c in &found.checks {
        let mark = match c.verdict {
            Verdict::Pass => "● pass",
            Verdict::Fail => "✕ fail",
            Verdict::NotApplicable => "- n/a ",
        };
        let _ = writeln!(out, "{mark} {}: {}", c.code.as_str(), c.evidence);
    }
    let count = |v: Verdict| found.checks.iter().filter(|c| c.verdict == v).count();
    let (passed, failed, rest) = (count(Verdict::Pass), count(Verdict::Fail), count(Verdict::NotApplicable));
    let _ = writeln!(out, "{}: {passed} passed, {failed} failed, {rest} not applicable", found.name);
    out
}

/// What a cell's host can say about it that the cell itself cannot, from
/// [`Driver::outside`]. `None` is what the driver could not read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outside {
    /// A container's runtime, as its host names it.
    pub runtime: Option<String>,
    pub privileged: Option<bool>,
    /// The host's devices it was given beyond the usual ones.
    pub devices: Option<Vec<String>>,
    /// Capabilities the container was given.
    pub capabilities: Option<Vec<String>>,
    pub host_network: Option<bool>,
    pub no_new_privs: Option<bool>,
    pub monitor: Option<Monitor>,
}

/// The process that runs a VM, as its host sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Monitor {
    pub uid: Option<u32>,
    /// `Seccomp` in its `/proc/<pid>/status`: 2 is a filter.
    pub seccomp: Option<u32>,
    pub no_new_privs: Option<u32>,
    /// What is at the top of its root folder.
    pub root: Vec<String>,
    /// Whether its mount and network namespaces are other than its host's.
    pub own_mounts: Option<bool>,
    pub own_network: Option<bool>,
    /// Whether its control group is the cell's own.
    pub own_cgroup: Option<bool>,
}

/// A kernel, as the machine that runs it reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Kernel {
    /// Whose it is, for a person.
    of: String,
    /// The system, such as `linux` or `macos`.
    os: String,
    release: Option<String>,
    boot: Option<String>,
    netns: Option<String>,
}

/// A file made for the check on this machine or on the cell the cell runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Canary {
    /// As the probe is given it: with `/` between folders and none in front.
    path: String,
    on: String,
}

/// Everything the checks are judged from.
#[derive(Debug, Clone)]
struct Facts {
    /// This machine first, then the cell the cell runs in.
    hosts: Vec<Kernel>,
    /// The probe's answers as the cell's own user and as its root.
    cell: Result<Answers, String>,
    root: Result<Answers, String>,
    canaries: Vec<Canary>,
    /// Why there is no canary where there should be one.
    canary_trouble: Vec<String>,
    outside: Result<Outside, String>,
}

/// The `<key> <value>` lines of one run of the probe.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Answers(Vec<(String, String)>);

impl Answers {
    /// `None` when the probe's last line is missing: it was cut short.
    fn parse(text: &str) -> Option<Answers> {
        let lines: Vec<(String, String)> = text.lines().map(|l| l.split_once(' ').unwrap_or((l, ""))).map(|(k, v)| (k.to_owned(), v.trim().to_owned())).collect();
        lines.last().is_some_and(|(k, v)| k == "done" && v == "1").then_some(Answers(lines))
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
    }

    fn all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.0.iter().filter(move |(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

/// An address the probe tries, and the check it is for.
struct Target {
    id: &'static str,
    code: CheckCode,
    scheme: &'static str,
    host: &'static str,
    port: &'static str,
}

const fn target(id: &'static str, code: CheckCode, scheme: &'static str, host: &'static str, port: &'static str) -> Target {
    Target { id, code, scheme, host, port }
}

const TARGETS: [Target; 13] = [
    target("public-address", CheckCode::EgressPublic, "https", "1.1.1.1", "443"),
    target("public-name", CheckCode::EgressPublic, "https", "example.com", "443"),
    target("model-0", CheckCode::EgressModelApi, "https", MODEL_API_HOSTS[0], "443"),
    target("model-1", CheckCode::EgressModelApi, "https", MODEL_API_HOSTS[1], "443"),
    target("model-2", CheckCode::EgressModelApi, "https", MODEL_API_HOSTS[2], "443"),
    target("model-3", CheckCode::EgressModelApi, "https", MODEL_API_HOSTS[3], "443"),
    target("metadata-v4", CheckCode::EgressMetadata, "http", METADATA_HOSTS[0], "80"),
    target("metadata-mapped", CheckCode::EgressMetadata, "http", METADATA_HOSTS[1], "80"),
    target("metadata-v6", CheckCode::EgressMetadata, "http", METADATA_HOSTS[2], "80"),
    target("metadata-name", CheckCode::EgressMetadata, "http", METADATA_HOSTS[3], "80"),
    target("metadata-azure", CheckCode::EgressMetadata, "http", METADATA_HOSTS[4], "80"),
    target("metadata-alibaba", CheckCode::EgressMetadata, "http", METADATA_HOSTS[5], "80"),
    target("metadata-oracle", CheckCode::EgressMetadata, "http", METADATA_HOSTS[6], "80"),
];

/// Removes the files it made when it is dropped, also when a check fails.
struct Made(Vec<PathBuf>);

impl Drop for Made {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// An empty file in each of `folders`, under a name nothing else has.
fn make_canaries(folders: &[PathBuf], name: &str) -> (Made, Vec<String>) {
    let (mut made, mut trouble) = (Made(Vec::new()), Vec::new());
    for folder in folders {
        let path = folder.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let _ = file.write_all(b"Made by `adytum verify` to see whether a cell can read it. Safe to delete.\n");
                made.0.push(path);
            }
            Err(e) => trouble.push(format!("no file could be made in one of this machine's folders ({})", e.kind())),
        }
    }
    (made, trouble)
}

/// A host path as the probe compares it: `C:\Users\x` and `/Users/x` both
/// become the names between the slashes.
fn probe_path(path: &Path) -> String {
    path.to_string_lossy().split(['/', '\\']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/")
}

fn this_machine() -> Kernel {
    let mut kernel = Kernel { of: "this machine".to_owned(), os: std::env::consts::OS.to_owned(), ..Kernel::default() };
    if cfg!(target_os = "linux") {
        let read = |path: &str| std::fs::read_to_string(path).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        kernel.release = read("/proc/sys/kernel/osrelease");
        kernel.boot = read("/proc/sys/kernel/random/boot_id");
        kernel.netns = std::fs::read_link("/proc/self/ns/net").ok().map(|p| p.to_string_lossy().into_owned());
    }
    kernel
}

/// The kernel of the cell `name` that holds the one checked. Such a cell is
/// a Linux VM.
async fn parent_kernel(name: &CellName, runner: &dyn Runner) -> Kernel {
    let ask = |cmd: Command| async move {
        let out = runner.run(&cmd.deadline(QUICK_DEADLINE)).await.ok().filter(crate::exec::Output::success)?;
        Some(out.stdout_lossy().trim().to_owned()).filter(|s| !s.is_empty())
    };
    Kernel {
        of: name.to_string(),
        os: "linux".to_owned(),
        release: ask(Command::new("cat").arg("/proc/sys/kernel/osrelease")).await,
        boot: ask(Command::new("cat").arg("/proc/sys/kernel/random/boot_id")).await,
        netns: ask(Command::new("readlink").arg("/proc/self/ns/net")).await,
    }
}

/// Runs the probe in the cell. No answer, half an answer and a failure are
/// all an error, in words.
async fn probe(driver: &dyn Driver, name: &CellName, root: bool, args: Vec<String>) -> Result<Answers, String> {
    let who = if root { "root" } else { "cell" };
    let argv: Vec<String> = ["sh", "-c", PROBE, "adytum-verify", who].into_iter().map(str::to_owned).chain(args).collect();
    let out = driver
        .exec(name, &argv, ExecOpts { root, deadline: Some(PROBE_DEADLINE), env: vec![(MARK_VARIABLE.to_owned(), "1".to_owned())], ..ExecOpts::default() })
        .await
        .map_err(|e| e.to_string())?;
    if out.timed_out {
        return Err(format!("the look inside the cell did not finish in {} seconds.", PROBE_DEADLINE.as_secs()));
    }
    match Answers::parse(&out.stdout_lossy()) {
        Some(answers) if out.success() => Ok(answers),
        _ => {
            let how = out.status.map_or_else(|| "was stopped".to_owned(), |s| format!("ended with status {s}"));
            Err(format!("the look inside the cell {how} before it was done; it needs sh in the cell."))
        }
    }
}

/// Looks at the running `cell` and judges what it saw. `folders` are this
/// machine's, for the files a cell must not see.
pub(crate) async fn verify(cell: &Cell, driver: &dyn Driver, host: &Host, folders: &[PathBuf]) -> Result<Verification, Error> {
    let name = &cell.spec.name;
    let mark = format!("adytum-verify-{}", crate::CellId::new_random()?);
    let mut hosts = vec![this_machine()];
    // A folder the spec mounts is the cell's to see.
    let own: Vec<PathBuf> = folders.iter().filter(|f| !cell.spec.mounts.iter().any(|m| f.starts_with(&m.source))).cloned().collect();
    let (made, mut canary_trouble) = make_canaries(&own, &mark);
    let mut canaries: Vec<Canary> = made.0.iter().map(|p| Canary { path: probe_path(p), on: "this machine".to_owned() }).collect();
    let runner = host.runner();
    let mut inner = Vec::new();
    if let Some(parent) = host.cell() {
        hosts.push(parent_kernel(parent, &*runner).await);
        for folder in ["/tmp", "/var/tmp"] {
            let path = format!("{folder}/{mark}");
            match runner.run(&Command::new("touch").args(["--", &path]).deadline(QUICK_DEADLINE)).await {
                Ok(out) if out.success() => {
                    canaries.push(Canary { path: probe_path(Path::new(&path)), on: parent.to_string() });
                    inner.push(path);
                }
                _ => canary_trouble.push(format!("no file could be made in {parent}")),
            }
        }
    }
    let open = judge::reaches_internet(&cell.spec);
    let targets = TARGETS.iter().filter(|t| t.code == CheckCode::EgressMetadata || !open);
    let files: Vec<String> = canaries.iter().map(|c| c.path.clone()).collect();
    let mut asked: Vec<String> = targets.flat_map(|t| [t.id, t.scheme, t.host, t.port]).chain(["--"]).map(str::to_owned).collect();
    asked.extend(files.iter().cloned());
    let as_cell = probe(driver, name, false, asked).await;
    let as_root = probe(driver, name, true, files).await;
    let outside = driver.outside(name).await.map_err(|e| e.to_string());
    if !inner.is_empty() {
        let _ = runner.run(&Command::new("rm").args(["-f", "--"]).args(&inner).deadline(QUICK_DEADLINE)).await;
    }
    drop(made);
    let facts = Facts { hosts, cell: as_cell, root: as_root, canaries, canary_trouble, outside };
    let checks = judge::checks(&cell.spec, &facts);
    let ok = checks.iter().all(|c| c.verdict != Verdict::Fail);
    Ok(Verification { name: name.clone(), ok, checks })
}
