pub mod hardening;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::exec::{Command, Runner, SystemRunner};
use crate::lima::{lima_home_in, LONGEST_SOCKET, NETWORK_NAME_LEN, NETWORK_SOCKET_SUFFIX, SOCKET_BUDGET};
use crate::Error;

/// The Lima versions the live tests have passed against.
pub const KNOWN_LIMA_VERSIONS: &[&str] = &["2.1.2"];

/// `adytum-` and 47 more characters.
const LONGEST_CELL_NAME: usize = 54;
const SHORTEST_USEFUL_NAME: usize = 16;
const FREE_DISK_FAIL: u64 = 20 * 1024 * 1024 * 1024;

/// What [`checks`] reads; [`gather`] reads it from this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    /// What `limactl --version` says, such as `2.1.2`.
    pub limactl: Option<String>,
    pub home: Option<PathBuf>,
    pub lima_home_exists: bool,
    /// Whether Lima has already downloaded the default image.
    pub image_cached: bool,
    /// Bytes free on the disk that holds Adytum's folder.
    pub free_bytes: Option<u64>,
    /// The chip, such as `Apple M3 Max`, and the macOS version, such as
    /// `26.5`: what Lima's nested virtualization needs.
    pub chip: Option<String>,
    pub macos: Option<String>,
    pub ledger: LedgerStatus,
    /// The system Adytum runs on, as `std::env::consts::OS` says it.
    pub os: &'static str,
    /// What `bwrap --version` says, such as `0.9.0`.
    pub bwrap: Option<String>,
    /// Whether the kernel lets only programs AppArmor names make user
    /// namespaces, as Ubuntu 24.04 and later do.
    pub userns_restricted: bool,
    /// What `msb --version` says, such as `0.8.4`.
    pub msb: Option<String>,
    /// Whether `/dev/kvm` is here, which microsandbox needs on Linux.
    pub kvm: bool,
    /// The WSL version `wsl --version` gives on Windows, such as `2.6.1.0`.
    pub wsl: Option<String>,
    /// What a Linux host's own settings do to every wall on it; `None` on
    /// another system.
    pub hardening: Option<hardening::Hardening>,
}

/// The oldest bubblewrap with `--disable-userns`, which Adytum passes.
pub const OLDEST_BWRAP: (u32, u32) = (0, 8);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerStatus {
    Missing,
    Open {
        unsettled: usize,
    },
    SetUpAgain(String),
    /// A newer Adytum wrote cells this one cannot read.
    Newer(String),
    Unreadable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    /// Something will go wrong or work worse.
    Warn {
        fix: String,
    },
    /// Adytum cannot do its job until this is fixed.
    Fail {
        fix: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub id: &'static str,
    pub message: String,
    pub verdict: Verdict,
}

impl Finding {
    pub fn ok(id: &'static str, message: impl Into<String>) -> Finding {
        Finding { id, message: message.into(), verdict: Verdict::Ok }
    }

    pub fn warn(id: &'static str, message: impl Into<String>, fix: impl Into<String>) -> Finding {
        Finding { id, message: message.into(), verdict: Verdict::Warn { fix: fix.into() } }
    }

    pub fn fail(id: &'static str, message: impl Into<String>, fix: impl Into<String>) -> Finding {
        Finding { id, message: message.into(), verdict: Verdict::Fail { fix: fix.into() } }
    }

    pub fn fix(&self) -> Option<&str> {
        match &self.verdict {
            Verdict::Ok => None,
            Verdict::Warn { fix } | Verdict::Fail { fix } => Some(fix),
        }
    }
}

/// As `{"id", "ok", "level", "message", "fix"}`, the shape `adytum doctor
/// --json` prints.
impl Serialize for Finding {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let level = match self.verdict {
            Verdict::Ok => "info",
            Verdict::Warn { .. } => "warn",
            Verdict::Fail { .. } => "fail",
        };
        let mut out = s.serialize_struct("Finding", 5)?;
        out.serialize_field("id", self.id)?;
        out.serialize_field("ok", &(self.verdict == Verdict::Ok))?;
        out.serialize_field("level", level)?;
        out.serialize_field("message", &self.message)?;
        out.serialize_field("fix", &self.fix())?;
        out.end()
    }
}

/// Reads this machine: `limactl`, Adytum's folder, Lima's download cache,
/// the free disk and the ledger. Changes nothing.
pub async fn gather() -> Machine {
    let runner = SystemRunner::new();
    let ask = |program: &'static str, args: Vec<String>| {
        let runner = &runner;
        async move {
            let cmd = Command::new(program).args(args).pass_env(&["PATH", "HOME"]).deadline(Duration::from_secs(15));
            let out = runner.run(&cmd).await.ok()?;
            out.success().then(|| out.stdout_lossy())
        }
    };
    let limactl = ask("limactl", vec!["--version".to_owned()]).await.and_then(|text| version(&text));
    let line = |text: String| text.lines().next().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned);
    let (chip, macos) = if cfg!(target_os = "macos") {
        (ask("sysctl", vec!["-n".to_owned(), "machdep.cpu.brand_string".to_owned()]).await.and_then(line), ask("sw_vers", vec!["-productVersion".to_owned()]).await.and_then(line))
    } else {
        (None, None)
    };
    let home = crate::home();
    let free_bytes = match &home {
        Some(home) => ask("df", vec!["-Pk".to_owned(), nearest_existing(home).to_string_lossy().into_owned()]).await.and_then(|text| parse_df(&text)),
        None => None,
    };
    let image_cached = crate::lima::image(crate::lima::DEFAULT_IMAGE)
        .zip(lima_cache_dir())
        .is_some_and(|(pin, dir)| dir.join("download/by-url-sha256").join(sha256_hex(&pin.location)).join("data").is_file());
    let ledger = match home.as_deref().and_then(crate::cells::unsettled) {
        None => LedgerStatus::Missing,
        Some(Ok(unsettled)) => LedgerStatus::Open { unsettled },
        Some(Err(Error::SetUpAgain(why))) => LedgerStatus::SetUpAgain(why),
        Some(Err(Error::LedgerNewer(why))) => LedgerStatus::Newer(why),
        Some(Err(e)) => LedgerStatus::Unreadable(e.to_string()),
    };
    let os = std::env::consts::OS;
    let bwrap = if os == "linux" { ask("bwrap", vec!["--version".to_owned()]).await.and_then(|text| version(&text)) } else { None };
    let msb = ask("msb", vec!["--version".to_owned()]).await.and_then(|text| version(&text));
    let kvm = Path::new("/dev/kvm").exists();
    let wsl = if os == "windows" {
        let cmd =
            Command::new("wsl").arg("--version").env("WSL_UTF8", "1").pass_env(&["PATH", "SystemRoot", "windir", "USERPROFILE", "LOCALAPPDATA"]).deadline(Duration::from_secs(15));
        runner.run(&cmd).await.ok().filter(crate::exec::Output::success).and_then(|out| version(&out.stdout_lossy().replace('\0', "")))
    } else {
        None
    };
    let userns_restricted = std::fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns").is_ok_and(|v| v.trim() == "1");
    Machine {
        limactl,
        lima_home_exists: home.as_deref().is_some_and(|h| lima_home_in(h).exists()),
        home,
        image_cached,
        free_bytes,
        chip,
        macos,
        ledger,
        os,
        bwrap,
        userns_restricted,
        msb,
        kvm,
        wsl,
        hardening: (os == "linux").then(|| hardening::read(Path::new("/"))),
    }
}

pub fn checks(machine: &Machine) -> Vec<Finding> {
    let mut out = vec![limactl(machine.limactl.as_deref())];
    let Some(home) = &machine.home else {
        out.push(Finding::fail(
            "adytum-home",
            "Adytum's folder cannot be found: neither ADYTUM_HOME nor HOME is set.",
            "Set ADYTUM_HOME to a folder Adytum may keep its cells in, such as ~/.adytum.",
        ));
        return out;
    };
    let lima = lima_home_in(home);
    out.push(if machine.lima_home_exists {
        Finding::ok("lima-home", format!("Adytum's Lima folder exists at {}.", lima.display()))
    } else {
        Finding::ok("lima-home", format!("Adytum's Lima folder {} does not exist yet; the first `adytum create` makes it.", lima.display()))
    });
    out.push(socket_path(&lima));
    out.push(network_socket_path(&lima));
    out.push(if machine.image_cached {
        Finding::ok("image-cache", format!("The pinned image {} is in Lima's download cache.", crate::lima::DEFAULT_IMAGE))
    } else {
        Finding::ok("image-cache", format!("The pinned image {} is not in Lima's download cache yet, so the first create downloads it.", crate::lima::DEFAULT_IMAGE))
    });
    out.push(nested_virtualization(machine.chip.as_deref(), machine.macos.as_deref()));
    out.push(bubblewrap(machine));
    out.push(microsandbox(machine));
    out.push(firecracker(machine));
    out.push(wsl(machine));
    out.push(backends(machine));
    out.extend(hardening::findings(machine));
    out.push(disk(machine.free_bytes));
    out.extend(ledger(&machine.ledger));
    out
}

fn limactl(version: Option<&str>) -> Finding {
    let known = KNOWN_LIMA_VERSIONS.join(", ");
    match version {
        None => Finding::fail("limactl", "limactl was not found, so Adytum cannot make VM cells.", "Install Lima (https://lima-vm.io) so that `limactl` is on PATH."),
        Some(v) if KNOWN_LIMA_VERSIONS.contains(&v) => Finding::ok("limactl", format!("limactl {v}, a version the live tests pass on.")),
        Some(v) => Finding::warn(
            "limactl",
            format!("limactl {v} is not a version the live tests have run on (they know {known}); its answers may differ."),
            format!("Install Lima {known}, or run the live tests on this version first."),
        ),
    }
}

/// A named network's socket is `<lima>/_networks/<name>/<name>_qemu.sock`
/// and its NUL, the same length for every network.
fn network_socket_path(lima: &Path) -> Finding {
    let used = lima.as_os_str().len() + "/_networks/".len() + NETWORK_NAME_LEN + 1 + NETWORK_NAME_LEN + NETWORK_SOCKET_SUFFIX.len() + 1;
    if used <= SOCKET_BUDGET {
        Finding::ok("network-socket", format!("A named network's socket path fits ({used} of {SOCKET_BUDGET} bytes)."))
    } else {
        Finding::warn(
            "network-socket",
            format!("Adytum's folder is too long for named networks: Lima's socket for one would take {used} of {SOCKET_BUDGET} bytes, so `--network` is refused."),
            "Set ADYTUM_HOME to a shorter folder, such as ~/.adytum, to use --network.",
        )
    }
}

/// How long a cell name can be is what the socket budget leaves after the
/// Lima folder, the two slashes, the socket's name and its NUL.
fn socket_path(lima: &Path) -> Finding {
    let used = lima.as_os_str().len() + 2 + LONGEST_SOCKET.len() + 1;
    let room = SOCKET_BUDGET.saturating_sub(used);
    if room >= LONGEST_CELL_NAME {
        Finding::ok("socket-path", format!("Lima's longest socket path fits for any cell name ({} of {SOCKET_BUDGET} bytes at most).", used + LONGEST_CELL_NAME))
    } else if room >= SHORTEST_USEFUL_NAME {
        Finding::warn(
            "socket-path",
            format!("Adytum's folder is long: a cell name over {room} characters would make a socket path Lima cannot use, and Adytum refuses it."),
            "Keep cell names short, or set ADYTUM_HOME to a shorter folder such as ~/.adytum.",
        )
    } else {
        Finding::fail(
            "socket-path",
            format!("Adytum's folder {} is too long: Lima's sockets would not fit in it (room for a {room}-character name).", lima.display()),
            "Set ADYTUM_HOME to a shorter folder, such as ~/.adytum.",
        )
    }
}

/// Lima runs a VM inside a cell with vz on an Apple M3 or later chip and
/// macOS 15 or later. Only cells that ask for it need it, so either answer
/// is information, not a problem.
fn nests(chip: Option<&str>, macos: Option<&str>) -> bool {
    let generation = chip.and_then(|c| c.strip_prefix("Apple M")).and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u32>().ok());
    let major = macos.and_then(|v| v.split('.').next()?.parse::<u32>().ok());
    generation.is_some_and(|g| g >= 3) && major.is_some_and(|m| m >= 15)
}

fn nested_virtualization(chip: Option<&str>, macos: Option<&str>) -> Finding {
    let id = "nested-virtualization";
    match (chip, macos) {
        (Some(chip), Some(macos)) if nests(Some(chip), Some(macos)) => {
            Finding::ok(id, format!("This Mac ({chip}, macOS {macos}) can run VMs inside Lima cells made with nested virtualization on."))
        }
        (Some(chip), Some(macos)) => Finding::ok(
            id,
            format!("This Mac ({chip}, macOS {macos}) cannot run VMs inside Lima cells: that needs an Apple M3 or later chip and macOS 15 or later, so leave nested virtualization off."),
        ),
        _ => Finding::ok(id, "Nested virtualization needs a Mac with an Apple M3 or later chip and macOS 15 or later, and this does not look like one."),
    }
}

fn parse_bwrap_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split('.').map(|p| p.parse::<u32>().ok());
    Some((parts.next()??, parts.next()??))
}

fn bubblewrap(machine: &Machine) -> Finding {
    let id = "backend-bubblewrap";
    if machine.os != "linux" {
        return Finding::ok(id, "bubblewrap cells run on Linux; on this machine they run inside a Lima cell made with --bubblewrap.");
    }
    let Some(version) = machine.bwrap.as_deref() else {
        return Finding::ok(id, "bwrap was not found, so bubblewrap cells cannot run on this machine; Lima cells made with --bubblewrap install it for theirs.");
    };
    if parse_bwrap_version(version).is_none_or(|v| v < OLDEST_BWRAP) {
        return Finding::warn(
            id,
            format!("bwrap {version} is older than 0.8, which bubblewrap cells need for --disable-userns."),
            "Install bubblewrap 0.8 or later from your distribution.",
        );
    }
    if machine.userns_restricted {
        return Finding::warn(
            id,
            format!("bwrap {version} is here, but this kernel lets only programs AppArmor names make user namespaces, so bubblewrap cells will not start."),
            "Load an AppArmor profile that allows userns for /usr/bin/bwrap, as Ubuntu documents (the boot script of a Lima cell made with --bubblewrap writes one), or ask whoever runs this machine to.",
        );
    }
    Finding::ok(id, format!("bubblewrap cells can run here with bwrap {version}: each command gets namespaces of its own and no network; they share this machine's kernel."))
}

fn microsandbox(machine: &Machine) -> Finding {
    let id = "backend-microsandbox";
    let known = crate::microsandbox::VERSION;
    let Some(version) = machine.msb.as_deref() else {
        return Finding::ok(
            id,
            format!("msb was not found, so microsandbox cells cannot run on this machine; install microsandbox {known} from its GitHub release to make them. Lima cells made with --microsandbox install it for theirs."),
        );
    };
    if version != known {
        return Finding::warn(
            id,
            format!("msb {version} is not the version Adytum speaks ({known}); microsandbox refuses a mismatched runtime and changes its commands between versions."),
            format!("Install microsandbox {known}."),
        );
    }
    if machine.os == "linux" && !machine.kvm {
        return Finding::warn(
            id,
            format!("msb {version} is here, but /dev/kvm is not, so its microVMs cannot start."),
            "Run on a machine or VM with KVM, such as a Lima cell made with --nested-virtualization.",
        );
    }
    Finding::ok(id, format!("microsandbox cells can run here with msb {version}: a microVM each, with the public internet only, or no network when sealed."))
}

/// Firecracker runs only inside a Lima cell, which gives it KVM and the root
/// its jailer, TAP devices and firewall need, so what counts here is whether
/// this machine can make such a cell. Either answer is information.
fn firecracker(machine: &Machine) -> Finding {
    let id = "backend-firecracker";
    let version = crate::firecracker::VERSION;
    if machine.os == "linux" {
        return Finding::ok(
            id,
            "Firecracker cells run only in a Lima cell made with --firecracker; Adytum does not run Firecracker on Linux itself, since its jailer, TAP devices and firewall need root.",
        );
    }
    if machine.limactl.is_some() && nests(machine.chip.as_deref(), machine.macos.as_deref()) {
        return Finding::ok(
            id,
            format!("Firecracker cells can run here, in a Lima cell made with --firecracker --nested-virtualization, which installs Firecracker {version}, its jailer, and a pinned guest kernel and root file system: a microVM each, as an unprivileged user, with the internet only, or no network when sealed."),
        );
    }
    Finding::ok(id, "Firecracker cells need a Lima cell with nested virtualization, which this machine cannot make, so they cannot run here.")
}

fn wsl(machine: &Machine) -> Finding {
    let id = "backend-wsl";
    if machine.os != "windows" {
        return Finding::ok(id, "WSL cells run on Windows with WSL 2.");
    }
    let Some(version) = machine.wsl.as_deref() else {
        return Finding::ok(id, "wsl.exe did not answer, so WSL cells cannot run here; install WSL 2 with `wsl --install --no-distribution` to make them.");
    };
    Finding::ok(
        id,
        format!("WSL cells can run here with WSL {version}: a distro each, in the one WSL VM every distro shares, where root in any distro can lift an open cell's guard."),
    )
}

/// Which kinds of cell this machine can make, from the findings above, in
/// one line a person can read.
fn backends(machine: &Machine) -> Finding {
    let mut kinds = Vec::new();
    if machine.limactl.is_some() {
        kinds.push("Lima VMs (hypervisor)");
        kinds.push("containers in Lima cells (gVisor, or runc)");
        kinds.push("bubblewrap cells in Lima cells (namespaces, the VM's kernel)");
    }
    if machine.limactl.is_some() && machine.os != "linux" && nests(machine.chip.as_deref(), machine.macos.as_deref()) {
        kinds.push("Firecracker cells in Lima cells (microVMs, KVM)");
    }
    if machine.msb.as_deref() == Some(crate::microsandbox::VERSION) && (machine.os != "linux" || machine.kvm) {
        kinds.push("microsandbox cells (microVMs)");
    }
    if machine.os == "windows" && machine.wsl.is_some() {
        kinds.push("WSL distros (Hyper-V, one WSL VM shared by every distro)");
    }
    if machine.os == "linux" && machine.bwrap.is_some() && !machine.userns_restricted {
        kinds.push("bubblewrap cells (namespaces, this machine's kernel)");
    }
    if kinds.is_empty() {
        return Finding::warn("backends", "This machine can make no kind of cell yet.", "Install Lima, on Linux bubblewrap, or on Windows WSL 2.");
    }
    Finding::ok("backends", format!("Cells this machine can make: {}. `adytum ls --json` says what each cell isolates.", kinds.join("; ")))
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

fn disk(free: Option<u64>) -> Finding {
    match free {
        None => {
            Finding::warn("disk", "Could not read how much disk is free where Adytum keeps its cells.", "Run `df -h` on Adytum's folder and make sure at least 20 GiB is free.")
        }
        Some(free) if free < FREE_DISK_FAIL => Finding::fail(
            "disk",
            format!("Only {} is free where Adytum keeps its cells; a VM needs at least {}.", gib(free), gib(FREE_DISK_FAIL)),
            "Free disk space, remove unused cells with `adytum rm`, or move ADYTUM_HOME to a bigger disk.",
        ),
        Some(free) => Finding::ok("disk", format!("{} is free where Adytum keeps its cells.", gib(free))),
    }
}

fn ledger(status: &LedgerStatus) -> Vec<Finding> {
    match status {
        LedgerStatus::Missing => vec![Finding::ok("ledger", "There is no ledger yet; the first command makes it.")],
        LedgerStatus::Open { unsettled: 0 } => vec![Finding::ok("ledger", "The ledger opens."), Finding::ok("ledger-settled", "Every operation in the ledger is settled.")],
        LedgerStatus::Open { unsettled } => vec![
            Finding::ok("ledger", "The ledger opens."),
            Finding::warn(
                "ledger-settled",
                format!("{unsettled} operations started and never settled, probably because Adytum was stopped part-way."),
                "Run any adytum command to finish them.",
            ),
        ],
        LedgerStatus::SetUpAgain(why) => vec![Finding::fail("ledger", format!("The ledger cannot be used: {why}"), crate::error::RESET)],
        LedgerStatus::Newer(why) => vec![Finding::fail("ledger", format!("A newer adytum wrote the ledger, so this build cannot read it ({why})."), crate::error::UPDATE)],
        LedgerStatus::Unreadable(why) => {
            vec![Finding::fail("ledger", format!("The ledger could not be opened: {why}"), "Check that Adytum's folder can be read and written and the disk is not full.")]
        }
    }
}

pub fn has_failure(findings: &[Finding]) -> bool {
    findings.iter().any(|f| matches!(f.verdict, Verdict::Fail { .. }))
}

/// One line per finding, and a `fix:` line under each that is not ok.
pub fn render_human(findings: &[Finding]) -> String {
    let mut out = String::new();
    for f in findings {
        let mark = match f.verdict {
            Verdict::Ok => "● ok  ",
            Verdict::Warn { .. } => "▲ warn",
            Verdict::Fail { .. } => "✕ fail",
        };
        let _ = writeln!(out, "{mark} {}: {}", f.id, f.message);
        if let Some(fix) = f.fix() {
            let _ = writeln!(out, "       fix: {fix}");
        }
    }
    out
}

/// `{"ok": bool, "checks": [...]}`, where `ok` means nothing failed.
pub fn render_json(findings: &[Finding]) -> String {
    let value = serde_json::json!({ "ok": !has_failure(findings), "checks": findings });
    format!("{value:#}\n")
}

fn version(text: &str) -> Option<String> {
    text.lines().next()?.split_whitespace().last().map(|w| w.trim_start_matches('v').to_owned())
}

/// The column before the first one ending in `%` is "Available" in
/// 1024-byte blocks; a file system's name may hold spaces.
fn parse_df(text: &str) -> Option<u64> {
    let tokens: Vec<&str> = text.lines().nth(1)?.split_whitespace().collect();
    let at = tokens.iter().position(|t| t.ends_with('%'))?;
    let blocks: u64 = tokens.get(at.checked_sub(1)?)?.parse().ok()?;
    blocks.checked_mul(1024)
}

fn nearest_existing(path: &Path) -> &Path {
    path.ancestors().find(|p| p.exists()).unwrap_or(path)
}

fn lima_cache_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    if cfg!(target_os = "macos") {
        return home.map(|h| h.join("Library/Caches/lima"));
    }
    let base = std::env::var_os("XDG_CACHE_HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or_else(|| home.map(|h| h.join(".cache")));
    base.map(|b| b.join("lima"))
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    })
}

#[cfg(test)]
mod tests;
