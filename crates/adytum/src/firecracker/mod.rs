//! Firecracker cells: a Firecracker microVM per cell, under Firecracker's
//! jailer, in a Lima cell made with `firecracker` and `nested_virtualization`
//! on. The Lima cell gives it KVM, and root for the jailer, the TAP device
//! and the firewall, none of which Adytum asks for on this machine.
//!
//! The Lima cell's boot script installs the pinned release, kernel and root
//! file system, and builds from them a root file system with Adytum's agent
//! ([`AGENT`]) in it, a `cell` user (uid 1000) with no sudo, and root's
//! password locked. Each cell is a folder under [`CELLS`] holding its ledger
//! id, its copy of that file system and its Firecracker configuration. A
//! started cell is a transient systemd unit that runs the jailer, which
//! starts Firecracker in a chroot of its own, in a PID namespace of its own,
//! as an unprivileged user, in a network namespace of the cell's own.
//!
//! Commands go to the agent over vsock, through a relay ([`RELAY`]) that runs
//! as root in the Lima cell and speaks to the socket Firecracker makes in the
//! jail: an argument list, its variables and its user go as JSON, and stdin,
//! stdout, stderr and the exit code come back framed. No shell reads a
//! command, and a sealed cell needs no network card for it.
//!
//! A sealed cell has no network card. An open one has a TAP device in its
//! namespace, a veth pair to the Lima cell, and nftables rules in that
//! namespace, outside the guest, that drop everything it sends to the
//! private, carrier, link-local, loopback and multicast ranges and to the
//! namespace itself, then masquerade the rest; the Lima cell's own firewall
//! drops this machine and its LAN again.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::copy::{self, Channel};
use crate::exec::{Command, Duplex, Output, Runner, SystemRunner};
use crate::process::{failure, tool};
use crate::verify::{Monitor, Outside};
use crate::{check_command, check_guest_path, CellId, CellName, CellSpec, CellState, Driver, Error, ExecOpts, GuestUser, Kind, Listed};

/// The Firecracker version the driver speaks and the live tests pass on.
pub const VERSION: &str = "1.18.0";
/// The guest kernel, from Firecracker's CI artifacts for that release line.
pub const KERNEL: &str = "6.1.188";
/// The guest user a command runs as: uid 1000, with no sudo.
pub const CELL_USER: &str = "cell";
/// The vsock port the agent listens on, below 1024 so only root can.
pub const AGENT_PORT: u32 = 52;
/// The uid and gid the jailer drops Firecracker to in the Lima cell.
pub const VMM_ID: u32 = 64000;
/// Where the Lima cell keeps Firecracker, its jailer and the guest kernel.
pub const LIB: &str = "/usr/local/lib/adytum/firecracker";
/// The root file system every cell starts from, built at the Lima cell's
/// boot.
pub const BASE_ROOTFS: &str = "/var/lib/adytum/firecracker/rootfs.ext4";
/// One folder per cell: `id`, `net` for an open cell, `rootfs.ext4` and
/// `config.json`.
pub const CELLS: &str = "/var/lib/adytum/firecracker/cells";
/// The jailer's chroots, made at each start and removed at each stop.
pub const JAILS: &str = "/var/lib/adytum/firecracker/jail";
/// The agent in the guest.
pub const AGENT: &str = include_str!("agent.py");
/// The relay in the Lima cell.
pub const RELAY: &str = include_str!("relay.py");

const UNIT_PREFIX: &str = "adytum-firecracker-";
const GUEST_CID: u32 = 3;
const TAP: &str = "tap0";
const TAP_ADDRESS: &str = "172.16.0.1";
const GUEST_ADDRESS: &str = "172.16.0.2";
/// Firecracker's CI images read their address from the MAC; Adytum sets it
/// on the kernel's command line instead, so the MAC is only a MAC.
const GUEST_MAC: &str = "06:00:AC:10:00:02";
/// The veth in the cell's namespace; its peer is `adyfc<n>`.
const VETH: &str = "fc0";
/// What Firecracker itself may use beside its guest's memory.
const VMM_MEMORY_MIB: u32 = 256;
/// More than a thread for each of 32 vCPUs and Firecracker's own few.
const VMM_TASKS: u32 = 128;
/// How many open cells one Lima cell can hold: a /30 each in 10.209/16.
const NETS: u16 = 16384;

const CREATE_DEADLINE: Duration = Duration::from_secs(30 * 60);
const COPY_DEADLINE: Duration = Duration::from_secs(10 * 60);
const QUICK_DEADLINE: Duration = Duration::from_secs(2 * 60);
const PROBE_DEADLINE: Duration = Duration::from_secs(10);
const BOOT_WAIT: Duration = Duration::from_secs(120);
const POWEROFF_WAIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(500);

/// The rules of an open cell's namespace. Traffic from the guest that is not
/// a reply goes out only through the veth, and never to a private,
/// carrier, link-local, metadata, loopback, multicast or reserved address; nothing
/// from the guest reaches the namespace itself; and no IPv6 passes.
pub const NAMESPACE_RULES: &str = r#"table inet adytum
delete table inet adytum
table inet adytum {
  chain input {
    type filter hook input priority 0; policy accept;
    iifname "tap0" drop
  }
  chain forward {
    type filter hook forward priority 0; policy drop;
    meta nfproto ipv6 drop
    ct state established,related accept
    iifname "tap0" oifname "fc0" ip daddr { 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 168.63.129.16, 169.254.0.0/16, 172.16.0.0/12, 192.0.0.0/24, 192.168.0.0/16, 198.18.0.0/15, 224.0.0.0/3 } drop
    iifname "tap0" oifname "fc0" accept
  }
  chain postrouting {
    type nat hook postrouting priority srcnat; policy accept;
    oifname "fc0" masquerade
  }
}
"#;

pub struct Firecracker {
    runner: Arc<dyn Runner>,
}

/// One cell's folder, as the listing reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub name: CellName,
    pub id: Option<CellId>,
    /// The cell's network, for an open one.
    pub net: Option<u16>,
}

/// Lines `<CELLS>/<name>/id:<id>` and `<CELLS>/<name>/net:<n>`, as `grep -H`
/// prints them. Only names Adytum's, one level under [`CELLS`].
pub fn parse_records(text: &str) -> Vec<Record> {
    let mut out: Vec<Record> = Vec::new();
    let prefix = format!("{CELLS}/");
    for line in text.lines() {
        let Some((path, value)) = line.strip_prefix(&prefix).and_then(|rest| rest.split_once(':')) else { continue };
        let Some((name, file)) = path.split_once('/') else { continue };
        let Ok(name) = name.parse::<CellName>() else { continue };
        let at = if let Some(at) = out.iter().position(|r| r.name == name) {
            at
        } else {
            out.push(Record { name, id: None, net: None });
            out.len() - 1
        };
        match file {
            "id" => out[at].id = value.trim().parse::<CellId>().ok(),
            "net" => out[at].net = value.trim().parse::<u16>().ok().filter(|n| *n < NETS),
            _ => {}
        }
    }
    out
}

/// What a started cell's unit may use, read from its configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub cpus: u8,
    pub memory_mib: u32,
}

/// The sizes in a cell's `config.json`, or `None` when either is missing, 0
/// or not a number: such a cell is not started, rather than started with no
/// limit.
pub fn parse_bounds(config: &str) -> Option<Bounds> {
    let config: serde_json::Value = serde_json::from_str(config).ok()?;
    let size = |key: &str| config.get("machine-config")?.get(key)?.as_u64().filter(|n| *n > 0);
    Some(Bounds { cpus: size("vcpu_count")?.try_into().ok()?, memory_mib: size("mem_size_mib")?.try_into().ok()? })
}

/// The cells whose units run, from `systemctl list-units --plain
/// --no-legend`.
pub fn parse_units(text: &str) -> BTreeSet<CellName> {
    text.lines().filter_map(|line| line.split_whitespace().next()).filter_map(|unit| unit.strip_prefix(UNIT_PREFIX)?.strip_suffix(".service")?.parse::<CellName>().ok()).collect()
}

/// The lowest network no recorded cell holds.
pub fn free_net(records: &[Record]) -> Option<u16> {
    let used: BTreeSet<u16> = records.iter().filter_map(|r| r.net).collect();
    (0..NETS).find(|n| !used.contains(n))
}

/// The Lima cell's and the namespace's ends of network `n`'s veth pair.
pub fn veth_addresses(n: u16) -> (String, String) {
    let at = u32::from(n) * 4;
    let (third, fourth) = (at / 256, at % 256);
    (format!("10.209.{third}.{}", fourth + 1), format!("10.209.{third}.{}", fourth + 2))
}

/// What Firecracker reads at start, from the cell's spec.
pub fn config(spec: &CellSpec) -> String {
    // No serial console, so nothing in the guest writes to the Lima cell,
    // and no IPv6, which its namespace drops.
    let quiet = "reboot=k panic=1 8250.nr_uarts=0 ipv6.disable=1";
    let boot = if spec.sealed { quiet.to_owned() } else { format!("{quiet} ip={GUEST_ADDRESS}::{TAP_ADDRESS}:255.255.255.252::eth0:off") };
    let mut value = serde_json::json!({
        "boot-source": { "kernel_image_path": "/vmlinux", "boot_args": boot },
        "drives": [{ "drive_id": "rootfs", "path_on_host": "/rootfs.ext4", "is_root_device": true, "is_read_only": false }],
        "machine-config": { "vcpu_count": spec.resources.cpus, "mem_size_mib": spec.resources.memory_mib },
        "vsock": { "guest_cid": GUEST_CID, "uds_path": "/v.sock" },
    });
    if !spec.sealed {
        value["network-interfaces"] = serde_json::json!([{ "iface_id": "eth0", "guest_mac": GUEST_MAC, "host_dev_name": TAP }]);
    }
    format!("{value:#}\n")
}

/// `/proc/<pid>/status` and `cgroup` of a cell's Firecracker, its mount and
/// network namespaces followed by the Lima cell's, and its root folder's names.
pub fn parse_monitor(name: &CellName, status: &str, cgroup: &str, spaces: &str, root: &str) -> Monitor {
    let field = |key: &str| status.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.split_whitespace().next()?.parse::<u32>().ok());
    let spaces: Vec<&str> = spaces.lines().map(str::trim).collect();
    let differ = |its: usize, theirs: usize| (spaces.len() == 4).then(|| spaces[its] != spaces[theirs]);
    Monitor {
        uid: field("Uid"),
        seccomp: field("Seccomp"),
        no_new_privs: field("NoNewPrivs"),
        root: root.lines().map(str::to_owned).filter(|l| !l.is_empty()).collect(),
        own_mounts: differ(0, 2),
        own_network: differ(1, 3),
        own_cgroup: (!cgroup.trim().is_empty()).then(|| cgroup.lines().any(|l| l.split('/').any(|part| part == unit(name)))),
    }
}

fn unit(name: &CellName) -> String {
    format!("{UNIT_PREFIX}{name}.service")
}

fn dir(name: &CellName) -> String {
    format!("{CELLS}/{name}")
}

fn jail_dir(name: &CellName) -> String {
    format!("{JAILS}/firecracker/{name}")
}

fn jail(name: &CellName) -> String {
    format!("{}/root", jail_dir(name))
}

fn strs(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

fn refuse(what: &str) -> Result<(), Error> {
    Err(Error::Unsupported { what: what.to_owned() })
}

/// What a Firecracker cell cannot have, refused before anything runs.
fn check(spec: &CellSpec) -> Result<(), Error> {
    crate::policy::check_spec(spec)?;
    if spec.kind != Kind::Firecracker {
        return refuse("a cell of another kind");
    }
    if !spec.mounts.is_empty() {
        return refuse("host folders in a Firecracker cell (copy them in instead)");
    }
    if !spec.ports.is_empty() {
        return refuse("published ports on a Firecracker cell");
    }
    if spec.network.is_some() {
        return refuse("a named network for a Firecracker cell");
    }
    Ok(())
}

impl Firecracker {
    /// Firecracker inside a Lima cell made with `firecracker` on, through
    /// the cell's runner, which runs as root there.
    pub fn new(runner: Arc<dyn Runner>) -> Firecracker {
        Firecracker { runner }
    }

    async fn run_ok(&self, cmd: Command, what: &str) -> Result<Output, Error> {
        let cmd = if cmd.deadline_limit().is_some() { cmd } else { cmd.deadline(QUICK_DEADLINE) };
        let out = self.runner.run(&cmd).await?;
        if out.success() {
            return Ok(out);
        }
        Err(failure(what, &out))
    }

    /// Runs `cmd` and ignores how it ends: for undoing what may not exist.
    async fn try_run(&self, cmd: Command) {
        let _ = self.runner.run(&cmd.deadline(QUICK_DEADLINE)).await;
    }

    async fn write(&self, path: &str, text: &str) -> Result<(), Error> {
        let cmd = tool("dd").arg(format!("of={path}")).arg("status=none").stdin_bytes(text.as_bytes().to_vec());
        self.run_ok(cmd, "write a cell's record").await.map(drop)
    }

    /// `id` and `net` of every folder; the cell's own files are not read.
    pub async fn records(&self) -> Result<Vec<Record>, Error> {
        self.run_ok(tool("mkdir").args(["-p", "-m", "0700", "--", CELLS]), "mkdir").await?;
        let find =
            tool("find").args([CELLS, "-mindepth", "2", "-maxdepth", "2", "-type", "f", "(", "-name", "id", "-o", "-name", "net", ")", "-exec", "grep", "-H", "", "{}", "+"]);
        let out = self.run_ok(find, "find").await?;
        Ok(parse_records(&out.stdout_lossy()))
    }

    async fn record(&self, name: &CellName) -> Result<Record, Error> {
        self.records().await?.into_iter().find(|r| &r.name == name).ok_or_else(|| Error::NotFound { name: name.to_string() })
    }

    async fn running(&self) -> Result<BTreeSet<CellName>, Error> {
        let cmd = tool("systemctl").args(["list-units", "--type=service", "--state=active,activating,deactivating,reloading", "--plain", "--no-legend", "--no-pager"]);
        let out = self.run_ok(cmd.arg(format!("{UNIT_PREFIX}*")), "systemctl list-units").await?;
        Ok(parse_units(&out.stdout_lossy()))
    }

    async fn is_running(&self, name: &CellName) -> Result<bool, Error> {
        let out = self.runner.run(&tool("systemctl").args(["is-active", "--quiet"]).arg(unit(name)).deadline(QUICK_DEADLINE)).await?;
        Ok(out.success())
    }

    /// A command in a stopped cell has no agent to go to.
    async fn require_running(&self, name: &CellName) -> Result<(), Error> {
        if self.is_running(name).await? {
            return Ok(());
        }
        Err(Error::Unsupported { what: format!("a command in {name} while it is stopped (start it first)") })
    }

    /// The relay that carries `argv` to the agent, run as `user` there.
    fn relay(name: &CellName, argv: &[String], env: &[(String, String)], user: &str) -> Command {
        let request = serde_json::json!({ "argv": argv, "env": env, "user": user }).to_string();
        tool("python3").args(["-I", "-c", RELAY]).arg(format!("{}/v.sock", jail(name))).arg(AGENT_PORT.to_string()).arg(request)
    }

    fn user(owner: Option<&GuestUser>, root: bool) -> &str {
        match (owner.map(GuestUser::as_str), root) {
            (_, true) => "root",
            (Some(other), false) => other,
            (None, false) => CELL_USER,
        }
    }

    /// The cell's folder, its id first, so a create cut short leaves a
    /// folder a reconcile can prove is its own.
    async fn make_folder(&self, spec: &CellSpec, id: &CellId, from: &str) -> Result<(), Error> {
        let records = self.records().await?;
        let dir = dir(&spec.name);
        self.run_ok(tool("mkdir").args(["-p", "-m", "0700", "--", &dir]), "mkdir").await?;
        self.write(&format!("{dir}/id"), &format!("{id}\n")).await?;
        if !spec.sealed {
            let net = free_net(&records).ok_or_else(|| Error::Unsupported { what: format!("more than {NETS} open Firecracker cells in one Lima cell") })?;
            self.write(&format!("{dir}/net"), &format!("{net}\n")).await?;
        }
        let disk = format!("{dir}/rootfs.ext4");
        self.run_ok(tool("cp").args(["--sparse=always", "--", from, &disk]).deadline(CREATE_DEADLINE), "cp").await?;
        // Grows the copy to the cell's disk, never shrinks it.
        self.run_ok(tool("truncate").arg("-s").arg(format!(">{}G", spec.resources.disk_gib)).arg("--").arg(&disk), "truncate").await?;
        let fsck = self.runner.run(&tool("e2fsck").args(["-p", "-f", &disk]).deadline(COPY_DEADLINE)).await?;
        if !matches!(fsck.status, Some(0 | 1)) {
            return Err(failure("e2fsck", &fsck));
        }
        self.run_ok(tool("resize2fs").arg(&disk).deadline(COPY_DEADLINE), "resize2fs").await?;
        self.run_ok(tool("chown").arg(format!("{VMM_ID}:{VMM_ID}")).args(["--", &disk]), "chown").await?;
        self.run_ok(tool("chmod").args(["0600", "--", &disk]), "chmod").await?;
        self.write(&format!("{dir}/config.json"), &config(spec)).await
    }

    /// The cell's network namespace: only a loopback for a sealed cell; for
    /// an open one a TAP device, a veth pair to the Lima cell and the rules.
    async fn network_up(&self, name: &CellName, net: Option<u16>) -> Result<(), Error> {
        self.run_ok(tool("ip").args(["netns", "add", name.as_str()]), "ip netns add").await?;
        let Some(n) = net else {
            return self.run_ok(tool("ip").args(["-n", name.as_str(), "link", "set", "lo", "up"]), "ip link").await.map(drop);
        };
        let (outer, inner) = veth_addresses(n);
        let peer = format!("adyfc{n}");
        let here = format!("link add {peer} type veth peer name {VETH} netns {name}\naddr add {outer}/30 dev {peer}\nlink set {peer} up\n");
        self.run_ok(tool("ip").args(["-batch", "-"]).stdin_bytes(here.into_bytes()), "ip").await?;
        let there = format!(
            "link set lo up\ntuntap add dev {TAP} mode tap user {VMM_ID} group {VMM_ID}\naddr add {TAP_ADDRESS}/30 dev {TAP}\nlink set {TAP} up\naddr add {inner}/30 dev {VETH}\nlink set {VETH} up\nroute add default via {outer}\n"
        );
        self.run_ok(tool("ip").args(["-n", name.as_str(), "-batch", "-"]).stdin_bytes(there.into_bytes()), "ip").await?;
        let sysctl = ["sysctl", "-q", "-w", "net.ipv4.ip_forward=1", "net.ipv6.conf.all.disable_ipv6=1", "net.ipv6.conf.default.disable_ipv6=1"];
        self.run_ok(tool("ip").args(["netns", "exec", name.as_str()]).args(sysctl), "sysctl").await?;
        let rules = tool("ip").args(["netns", "exec", name.as_str(), "nft", "-f", "-"]).stdin_bytes(NAMESPACE_RULES.as_bytes().to_vec());
        self.run_ok(rules, "nft").await.map(drop)
    }

    /// Undoes what a start made: the unit's record, the namespace with its
    /// devices, and the jail. What is not there is no error.
    async fn teardown(&self, name: &CellName) -> Result<(), Error> {
        self.try_run(tool("systemctl").args(["reset-failed", "--quiet"]).arg(unit(name))).await;
        self.try_run(tool("ip").args(["netns", "delete", name.as_str()])).await;
        self.run_ok(tool("rm").args(["-rf", "--", &jail_dir(name)]), "rm").await.map(drop)
    }

    /// The jail, with the cell's disk linked in, so a write in the guest
    /// lands in the cell's own file.
    async fn make_jail(&self, name: &CellName) -> Result<(), Error> {
        let (jail, dir) = (jail(name), dir(name));
        self.run_ok(tool("mkdir").args(["-p", "-m", "0700", "--", &jail]), "mkdir").await?;
        self.run_ok(tool("ln").args(["--", &format!("{dir}/rootfs.ext4"), &format!("{jail}/rootfs.ext4")]), "ln").await?;
        self.run_ok(tool("cp").args(["--", &format!("{LIB}/vmlinux"), &format!("{dir}/config.json"), &format!("{jail}/")]), "cp").await?;
        self.run_ok(tool("chown").arg(format!("{VMM_ID}:{VMM_ID}")).args(["--", &jail]), "chown").await.map(drop)
    }

    /// The jailer in a transient unit: it chroots, makes a PID namespace,
    /// joins the cell's network namespace, drops to [`VMM_ID`] and starts
    /// Firecracker, whose PID it writes for systemd.
    ///
    /// The unit holds the whole monitor to the cell's size: the guest's
    /// memory and some for Firecracker, no swap, and one CPU more than the
    /// guest has. The jailer makes no cgroup of its own unless it is asked
    /// to, so Firecracker stays in the unit's. Its built-in seccomp filter
    /// is on, since nothing here turns it off.
    fn launch(name: &CellName, bounds: Bounds) -> Command {
        let jail = jail(name);
        let limits = [
            "NoNewPrivileges=yes".to_owned(),
            format!("MemoryMax={}M", bounds.memory_mib.saturating_add(VMM_MEMORY_MIB)),
            "MemorySwapMax=0".to_owned(),
            format!("TasksMax={VMM_TASKS}"),
            format!("CPUQuota={}%", (u32::from(bounds.cpus) + 1) * 100),
        ];
        tool("systemd-run")
            .args(["--quiet", "--collect", "--unit"])
            .arg(unit(name))
            .args(["-p", "Type=forking", "-p"])
            .arg(format!("PIDFile={jail}/firecracker.pid"))
            .args(limits.iter().flat_map(|limit| ["-p", limit.as_str()]))
            .args(["-p", "StandardOutput=null", "--", &format!("{LIB}/jailer"), "--id", name.as_str(), "--exec-file", &format!("{LIB}/firecracker")])
            .args(["--uid", &VMM_ID.to_string(), "--gid", &VMM_ID.to_string(), "--chroot-base-dir", JAILS, "--netns", &format!("/var/run/netns/{name}"), "--new-pid-ns"])
            .args(["--", "--config-file", "/config.json", "--no-api"])
    }

    /// The Firecracker process of a running cell, whose PID systemd holds, as
    /// the Lima cell's root sees it.
    async fn monitor(&self, name: &CellName) -> Result<Monitor, Error> {
        let shown = self.run_ok(tool("systemctl").args(["show", "--property=MainPID", "--value"]).arg(unit(name)), "systemctl show").await?;
        let pid = shown.stdout_lossy().trim().parse::<u32>().ok().filter(|p| *p > 1);
        let pid = pid.ok_or_else(|| Error::Tool { what: "systemctl show".to_owned(), status: shown.status, stderr: "it named no process for the cell".to_owned() })?;
        let read = |cmd: Command| async move { Ok::<String, Error>(self.run_ok(cmd, "read Firecracker's process").await?.stdout_lossy()) };
        let status = read(tool("cat").arg(format!("/proc/{pid}/status"))).await?;
        let cgroup = read(tool("cat").arg(format!("/proc/{pid}/cgroup"))).await?;
        let spaces = read(tool("readlink").args([format!("/proc/{pid}/ns/mnt"), format!("/proc/{pid}/ns/net"), "/proc/1/ns/mnt".to_owned(), "/proc/1/ns/net".to_owned()])).await?;
        let root = read(tool("ls").arg("-A").arg(format!("/proc/{pid}/root/"))).await?;
        Ok(parse_monitor(name, &status, &cgroup, &spaces, &root))
    }

    /// Until the agent answers, or the unit ends, or the wait runs out.
    async fn wait_for_agent(&self, name: &CellName) -> Result<(), String> {
        let started = std::time::Instant::now();
        while started.elapsed() < BOOT_WAIT {
            let probe = Firecracker::relay(name, &strs(&["true"]), &[], CELL_USER).deadline(PROBE_DEADLINE);
            if self.runner.run(&probe).await.is_ok_and(|o| o.success()) {
                return Ok(());
            }
            if !self.is_running(name).await.unwrap_or(false) {
                return Err("Firecracker ended before the guest's agent answered.".to_owned());
            }
            tokio::time::sleep(POLL).await;
        }
        Err(format!("The guest's agent did not answer within {} seconds.", BOOT_WAIT.as_secs()))
    }

    async fn journal(&self, name: &CellName) -> String {
        let cmd = tool("journalctl").args(["--no-pager", "-o", "cat", "-n", "20", "-u"]).arg(unit(name)).deadline(QUICK_DEADLINE);
        self.runner.run(&cmd).await.map(|o| crate::exec::tail(&o.stdout_lossy())).unwrap_or_default()
    }

    async fn wait_stopped(&self, name: &CellName, wait: Duration) -> Result<bool, Error> {
        let started = std::time::Instant::now();
        while started.elapsed() < wait {
            if !self.is_running(name).await? {
                return Ok(true);
            }
            tokio::time::sleep(POLL).await;
        }
        Ok(false)
    }

    /// Stops the VM at once, as pulling its power would.
    async fn kill(&self, name: &CellName) -> Result<(), Error> {
        self.try_run(tool("systemctl").arg("stop").arg(unit(name))).await;
        if self.is_running(name).await? {
            self.run_ok(tool("systemctl").args(["kill", "--signal=KILL"]).arg(unit(name)), "systemctl kill").await?;
            self.wait_stopped(name, PROBE_DEADLINE).await?;
        }
        self.teardown(name).await
    }

    fn channel<'a>(&'a self, local: &'a SystemRunner, as_owner: &'a (dyn Fn(Vec<String>) -> Command + Sync)) -> Channel<'a> {
        Channel { local, remote: &*self.runner, as_owner, fail: &failure, quick: QUICK_DEADLINE, deadline: COPY_DEADLINE }
    }
}

#[async_trait]
impl Driver for Firecracker {
    async fn create(&self, spec: &CellSpec, id: &CellId) -> Result<(), Error> {
        check(spec)?;
        if spec.clone_from.is_some() {
            return refuse("a clone made as a create (clone the cell instead)");
        }
        self.make_folder(spec, id, BASE_ROOTFS).await
    }

    async fn start(&self, name: &CellName) -> Result<(), Error> {
        let record = self.record(name).await?;
        if self.is_running(name).await? {
            return Ok(());
        }
        let config = self.run_ok(tool("cat").arg("--").arg(format!("{}/config.json", dir(name))), "read a cell's sizes").await?;
        let bounds = parse_bounds(&config.stdout_lossy())
            .ok_or_else(|| Error::Unsupported { what: format!("starting {name}: its configuration does not say its CPUs and memory, so they could not be limited") })?;
        self.teardown(name).await?;
        let made = async {
            self.network_up(name, record.net).await?;
            self.make_jail(name).await?;
            self.run_ok(Firecracker::launch(name, bounds), "the jailer").await.map(drop)
        };
        let failed = match made.await {
            Ok(()) => match self.wait_for_agent(name).await {
                Ok(()) => return Ok(()),
                Err(why) => Error::Tool { what: "Firecracker".to_owned(), status: None, stderr: format!("{why} {}", self.journal(name).await).trim().to_owned() },
            },
            Err(e) => e,
        };
        let _ = self.kill(name).await;
        Err(failed)
    }

    async fn exec(&self, name: &CellName, argv: &[String], opts: ExecOpts) -> Result<Output, Error> {
        check_command(argv, &opts.env)?;
        self.require_running(name).await?;
        let mut cmd = Firecracker::relay(name, argv, &opts.env, Firecracker::user(None, opts.root));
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
        let mut cmd = Firecracker::relay(name, argv, &opts.env, Firecracker::user(None, opts.root));
        if let Some(deadline) = opts.deadline {
            cmd = cmd.deadline(deadline);
        }
        self.runner.duplex(&cmd).await
    }

    async fn copy_in(&self, name: &CellName, host: &Path, guest: &str, owner: Option<&GuestUser>) -> Result<(), Error> {
        check_guest_path(guest)?;
        self.require_running(name).await?;
        let user = Firecracker::user(owner, false);
        let as_owner = |argv: Vec<String>| Firecracker::relay(name, &argv, &[], user);
        let local = SystemRunner::new();
        copy::send(&self.channel(&local, &as_owner), host, guest).await
    }

    async fn copy_out(&self, name: &CellName, guest: &str, host: &Path) -> Result<(), Error> {
        check_guest_path(guest)?;
        self.require_running(name).await?;
        let as_owner = |argv: Vec<String>| Firecracker::relay(name, &argv, &[], CELL_USER);
        let local = SystemRunner::new();
        copy::fetch(&self.channel(&local, &as_owner), guest, host).await
    }

    /// The guest powers itself off, so its disk is clean; one that does not
    /// in time is stopped at once.
    async fn stop(&self, name: &CellName) -> Result<(), Error> {
        self.record(name).await?;
        if !self.is_running(name).await? {
            return self.teardown(name).await;
        }
        let poweroff = Firecracker::relay(name, &strs(&["systemctl", "poweroff"]), &[], "root").deadline(PROBE_DEADLINE);
        let _ = self.runner.run(&poweroff).await;
        if self.wait_stopped(name, POWEROFF_WAIT).await? {
            return self.teardown(name).await;
        }
        self.kill(name).await
    }

    /// Only the folder that carries `id`.
    async fn remove(&self, name: &CellName, id: &CellId) -> Result<(), Error> {
        let ours = self.records().await?.into_iter().any(|r| &r.name == name && r.id.as_ref() == Some(id));
        if !ours {
            return Err(Error::NotFound { name: name.to_string() });
        }
        self.kill(name).await?;
        self.run_ok(tool("rm").args(["-rf", "--", &dir(name)]), "rm").await.map(drop)
    }

    async fn outside(&self, name: &CellName) -> Result<Outside, Error> {
        Ok(Outside { monitor: Some(self.monitor(name).await?), ..Outside::default() })
    }

    async fn list(&self) -> Result<Vec<Listed>, Error> {
        let records = self.records().await?;
        let running = self.running().await?;
        Ok(records.into_iter().map(|r| Listed { state: if running.contains(&r.name) { CellState::Running } else { CellState::Stopped }, name: r.name, id: r.id }).collect())
    }

    /// A copy of a stopped cell's disk, with the settings `to` lists.
    async fn clone_cell(&self, from: &CellName, to: &CellSpec, id: &CellId) -> Result<(), Error> {
        check(to)?;
        self.record(from).await?;
        if self.is_running(from).await? {
            return refuse(&format!("cloning {from} while it runs (stop it first)"));
        }
        self.make_folder(to, id, &format!("{}/rootfs.ext4", dir(from))).await
    }
}
