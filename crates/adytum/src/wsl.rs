//! WSL cells: a WSL 2 distro of its own per cell on a Windows host,
//! imported with `wsl --import` from a root file system pinned by sha256.
//!
//! Every distro on a Windows host runs in one VM, on one kernel, in one
//! network namespace, so WSL itself keeps nothing of one distro from
//! another, and by default a distro reaches the host, the LAN and the
//! host's files. The driver builds the wall inside the distro instead, as
//! root, before the cell's user runs anything:
//!
//! - `/etc/wsl.conf` turns off the Windows drives, running Windows programs
//!   and graphical apps, and makes systemd the distro's init.
//! - Each cell has a user `cell` with a uid of its own ([`cell_uid`]) and no
//!   sudo.
//! - Every command for that user goes through [`RUN`], started as root: it
//!   loads an nftables guard that matches the cell's uid in the shared
//!   network namespace (a sealed cell's uid may send nothing; an open one's
//!   may not reach the private ranges, the loopback, or anything over
//!   IPv6), then runs the command through `systemd-run` as the cell's user,
//!   with no capabilities and no way to gain one, no vsock (the channel WSL
//!   serves the host's files over), and for a sealed cell a network
//!   namespace of its own.
//!
//! Root in any WSL distro can undo all of that, and anyone who can run
//! `wsl.exe` as the user who runs Adytum is root in every distro, so
//! commands run as root only when the caller asks. docs/design.md says what
//! holds and what does not.

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use sha2::{Digest, Sha256};

use crate::copy::{self, Channel};
use crate::exec::{tail, Command, Duplex, Output, Runner, SystemRunner};
use crate::{
    check_command, check_guest_path, Arch, CellId, CellName, CellSpec, CellState, Driver, Error, ExecOpts, GuestUser, ImagePin, Kind, Listed, Refusal, RefusalCode, Resources,
};

/// The cell's unprivileged user.
pub const CELL_USER: &str = "cell";
pub const CELL_HOME: &str = "/home/cell";
/// The way in for every command the cell's user runs.
pub const RUN: &str = "/usr/local/lib/adytum/run";
/// The lowest uid a cell's user gets; the highest is this plus 2^24 - 1.
pub const FIRST_UID: u32 = 1_000_000;
/// Where the pinned packages land before `dpkg` installs them.
const PACKAGES: &str = "/var/lib/adytum/packages";
/// The file in a cell's folder on the host that holds the ledger's id.
pub const ID_FILE: &str = "id";
/// The disk `wsl --import` makes in a cell's folder.
pub const DISK_FILE: &str = "ext4.vhdx";
/// The root file system [`rootfs`] gives when none is named.
pub const DEFAULT_ROOTFS: &str = "ubuntu-24.04";

const PINS: &str = include_str!("../pins.json");
const DOWNLOAD_DEADLINE: Duration = Duration::from_secs(30 * 60);
const IMPORT_DEADLINE: Duration = Duration::from_secs(30 * 60);
const START_DEADLINE: Duration = Duration::from_secs(5 * 60);
const COPY_DEADLINE: Duration = Duration::from_secs(10 * 60);
const QUICK_DEADLINE: Duration = Duration::from_secs(2 * 60);

/// What `wsl.exe` and `curl.exe` need of this machine's environment on
/// Windows; none of it reaches the distro, since `WSLENV` is empty.
const WINDOWS_ENV: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "windir",
    "PATH",
    "PATHEXT",
    "ComSpec",
    "USERPROFILE",
    "USERNAME",
    "USERDOMAIN",
    "LOCALAPPDATA",
    "APPDATA",
    "ProgramData",
    "ProgramFiles",
    "TEMP",
    "TMP",
    "HOME",
];

/// A cell's uid, from its ledger id: the same for the cell's life, and
/// above any uid a distro gives its own users, so the guard in the shared
/// network namespace matches this cell alone.
pub fn cell_uid(id: &CellId) -> u32 {
    let b = id.as_bytes();
    FIRST_UID + u32::from_be_bytes([0, b[0], b[1], b[2]])
}

fn pins() -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(PINS).ok()?.get("wsl").cloned()
}

/// A pinned root file system for a WSL cell.
pub fn rootfs(name: &str) -> Option<ImagePin> {
    serde_json::from_value(pins()?.get("rootfs")?.get(name)?.clone()).ok()
}

pub fn rootfs_names() -> Vec<String> {
    pins().and_then(|p| p.get("rootfs")?.as_object().map(|o| o.keys().cloned().collect())).unwrap_or_default()
}

/// The pinned packages a WSL cell installs before its user exists: the
/// nftables its guard needs, which the pinned root file system lacks, in
/// the order `dpkg` takes them.
pub fn packages(arch: Arch) -> Vec<ImagePin> {
    let key = match arch {
        Arch::Aarch64 => "aarch64",
        Arch::X86_64 => "x86_64",
    };
    let Some(list) = pins().and_then(|p| p.get("packages")?.get(key)?.as_array().cloned()) else { return Vec::new() };
    let text = |v: &serde_json::Value, k: &str| v.get(k).and_then(serde_json::Value::as_str).map(str::to_owned);
    list.iter().filter_map(|p| ImagePin::new(text(p, "location")?, text(p, "digest")?, arch).ok()).collect()
}

/// The architecture Adytum was built for, which is the WSL VM's.
pub fn host_arch() -> Option<Arch> {
    match std::env::consts::ARCH {
        "x86_64" => Some(Arch::X86_64),
        "aarch64" => Some(Arch::Aarch64),
        _ => None,
    }
}

/// `/etc/wsl.conf`, which WSL reads as root each time the cell starts.
pub fn wsl_conf() -> String {
    "# Written by Adytum. WSL reads this as root each time the cell starts.\n\
     [boot]\nsystemd=true\n\
     [automount]\nenabled=false\nmountFsTab=false\n\
     [interop]\nenabled=false\nappendWindowsPath=false\n\
     [general]\nguiApplications=false\n\
     [user]\ndefault=cell\n\
     [network]\ngenerateResolvConf=true\n"
        .to_owned()
}

/// [`RUN`], for the cell whose user has `uid`. As root it loads the guard
/// and waits for systemd; `--check` stops there. Otherwise it takes
/// `-e NAME=VALUE` and `-t SECONDS` up to `--`, and runs the rest as the
/// cell's user in a systemd unit of its own, whose processes end with it.
/// It exits 125 when it cannot do that.
pub fn run_script(uid: u32, sealed: bool) -> String {
    const SCRIPT: &str = r#"#!/bin/sh
# Written by Adytum. Every command for the cell's user comes through here,
# started as root: it loads the cell's network guard, then runs the command
# as the cell's user in a systemd unit of its own.
set -eu
uid=@UID@
sealed=@SEALED@
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
fail() { echo "adytum: $*" >&2; exit 125; }

# Every WSL distro shares one network namespace, so the guard matches this
# cell's uid alone, and is loaded again, whole, before every command.
resolvers=$(awk '$1 == "nameserver" && $2 ~ /^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$/ { printf "%s%s", sep, $2; sep = ", " }' /etc/resolv.conf 2>/dev/null) || resolvers=""
{
  echo "table inet adytum_$uid"
  echo "delete table inet adytum_$uid"
  echo "table inet adytum_$uid {"
  echo "  chain out {"
  echo "    type filter hook output priority 0; policy accept;"
  echo "    meta skuid != $uid return"
  if [ "$sealed" = 1 ]; then
    echo "    drop"
  else
    # First, so a resolver at a link-local address opens nothing there.
    echo "    ip daddr { @METADATA@ } drop"
    if [ -n "$resolvers" ]; then
      echo "    ip daddr { $resolvers } meta l4proto { tcp, udp } th dport 53 accept"
    fi
    echo "    meta nfproto ipv6 drop"
    echo "    ip daddr { 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 172.16.0.0/12, 192.0.0.0/24, 192.168.0.0/16, 224.0.0.0/4, 240.0.0.0/4 } drop"
  fi
  echo "  }"
  echo "}"
} | nft -f - || fail "the network guard did not load"

i=0
until [ -d /run/systemd/system ]; do
  i=$((i + 1))
  [ "$i" -le 240 ] || fail "systemd did not start in this cell"
  sleep 0.5
done
timeout 120 systemctl is-system-running --wait >/dev/null 2>&1 || true

if [ "${1-}" = --check ]; then
  exit 0
fi

# The options come first and the command after --; each option becomes an
# argument of systemd-run, put in front of the command.
left=$#
done_options=0
while [ "$left" -gt 0 ]; do
  a=$1
  shift
  left=$((left - 1))
  if [ "$done_options" = 1 ]; then
    set -- "$@" "$a"
    continue
  fi
  case $a in
    -e)
      [ "$left" -gt 0 ] || fail "-e needs NAME=VALUE"
      set -- "$@" "--setenv=$1"
      shift
      left=$((left - 1))
      ;;
    -t)
      [ "$left" -gt 0 ] || fail "-t needs a number of seconds"
      case $1 in '' | *[!0-9]*) fail "-t needs a number of seconds" ;; esac
      set -- "$@" "--property=RuntimeMaxSec=$1"
      shift
      left=$((left - 1))
      ;;
    --)
      done_options=1
      set -- "$@" --
      ;;
    *) fail "unknown option $a" ;;
  esac
done
[ "$done_options" = 1 ] || fail "no command after --"

if [ "$sealed" = 1 ]; then
  net=--property=PrivateNetwork=yes
  families=--property=RestrictAddressFamilies=AF_UNIX
else
  net=--property=PrivateNetwork=no
  families="--property=RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6"
fi
exec systemd-run --quiet --pipe --wait --collect --service-type=exec \
  --uid="$uid" --gid="$uid" --working-directory=/home/cell \
  --setenv=HOME=/home/cell --setenv=USER=cell --setenv=LOGNAME=cell --setenv=SHELL=/bin/sh \
  --setenv=PATH=/usr/local/bin:/usr/bin:/bin --setenv=LANG=C.UTF-8 \
  --property=NoNewPrivileges=yes --property=CapabilityBoundingSet= --property=AmbientCapabilities= \
  "$net" "$families" --property=SystemCallArchitectures=native \
  "--property=InaccessiblePaths=-/mnt/wslg -/tmp/.X11-unix -/run/WSL -/init -/usr/lib/wsl" \
  --property=TemporaryFileSystem=/mnt/wsl:ro --property=BindReadOnlyPaths=-/mnt/wsl/resolv.conf \
  --property=PrivateDevices=yes --property=ProtectKernelTunables=yes --property=ProtectKernelModules=yes \
  --property=ProtectKernelLogs=yes --property=ProtectControlGroups=yes --property=ProtectClock=yes \
  --property=RestrictNamespaces=yes --property=RestrictSUIDSGID=yes --property=LockPersonality=yes \
  --property=RestrictRealtime=yes --property=UMask=0022 \
  "$@"
"#;
    SCRIPT.replace("@UID@", &uid.to_string()).replace("@SEALED@", if sealed { "1" } else { "0" }).replace("@METADATA@", crate::egress::METADATA)
}

/// `wsl --list --verbose` with `WSL_UTF8=1`: a header, then one distro a
/// line, the default one marked `*`. Names that are not Adytum's are left
/// out, and so is the header, whatever its language.
pub fn parse_list(text: &str) -> Vec<(CellName, CellState)> {
    let text: String = text.chars().filter(|&c| c != '\0' && c != '\u{feff}').collect();
    let mut out = Vec::new();
    for line in text.lines() {
        let mut words = line.trim().trim_start_matches('*').split_whitespace();
        let (Some(name), Some(state)) = (words.next(), words.next()) else { continue };
        let Ok(name) = name.parse::<CellName>() else { continue };
        let state = match state {
            "Running" => CellState::Running,
            "Stopped" => CellState::Stopped,
            _ => CellState::Broken,
        };
        out.push((name, state));
    }
    out
}

fn failure(what: &str, out: &Output) -> Error {
    let stderr = if out.timed_out { "It did not finish before its deadline and was stopped.".to_owned() } else { tail(&out.stderr_lossy()) };
    Error::Tool { what: what.to_owned(), status: out.status, stderr }
}

fn unsupported(what: &str) -> Error {
    Error::Unsupported { what: what.to_owned() }
}

fn io(what: &'static str) -> impl FnOnce(std::io::Error) -> Error {
    move |source| Error::Io { what, source }
}

fn sha256_file(path: &Path) -> Result<String, Error> {
    let mut file = std::fs::File::open(path).map_err(io("read a download"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(io("read a download"))?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or_default());
    }
    Ok(hasher.finalize().iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    }))
}

/// Who a command runs as in the cell. Both start as root through `wsl
/// --user root`; the cell's user is reached through [`RUN`].
#[derive(Clone, Copy)]
enum As {
    Root,
    Cell,
}

pub struct Wsl {
    runner: Arc<dyn Runner>,
    program: PathBuf,
    root: PathBuf,
    arch: Arch,
    packages: Vec<ImagePin>,
}

impl Wsl {
    /// `wsl` through `runner`, with the cells' folders and the downloads
    /// under `root` on this machine, for a WSL VM of `arch`, installing
    /// `packages` in each cell.
    pub fn new(runner: Arc<dyn Runner>, wsl: PathBuf, root: PathBuf, arch: Arch, packages: Vec<ImagePin>) -> Wsl {
        Wsl { runner, program: wsl, root, arch, packages }
    }

    /// Windows' own `wsl.exe`, with the cells under `root`, such as
    /// `<ADYTUM_HOME>\wsl`.
    pub fn system(root: PathBuf) -> Wsl {
        let wsl = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from("wsl.exe"), |r| PathBuf::from(r).join("System32").join("wsl.exe"));
        let arch = host_arch().unwrap_or(Arch::X86_64);
        Wsl::new(Arc::new(SystemRunner::new()), wsl, root, arch, packages(arch))
    }

    fn cli(&self) -> Command {
        Command::new(&self.program).pass_env(WINDOWS_ENV).env("WSL_UTF8", "1").env("WSLENV", "")
    }

    fn dir(&self, name: &CellName) -> PathBuf {
        self.root.join(name.as_str())
    }

    async fn run_ok(&self, cmd: Command, what: &str) -> Result<Output, Error> {
        let out = self.runner.run(&cmd).await?;
        if out.success() {
            return Ok(out);
        }
        Err(failure(what, &out))
    }

    /// Every distro WSL has, Adytum's or not. With none, `wsl --list`
    /// fails, so a failure is an empty list when `wsl --version` works.
    async fn distros(&self) -> Result<Vec<(CellName, CellState)>, Error> {
        let out = self.runner.run(&self.cli().args(["--list", "--verbose"]).deadline(QUICK_DEADLINE)).await?;
        if out.success() {
            return Ok(parse_list(&out.stdout_lossy()));
        }
        if self.runner.run(&self.cli().arg("--version").deadline(QUICK_DEADLINE)).await?.success() {
            return Ok(Vec::new());
        }
        Err(failure("wsl --list", &out))
    }

    async fn state(&self, name: &CellName) -> Result<CellState, Error> {
        self.distros().await?.into_iter().find(|(n, _)| n == name).map(|(_, s)| s).ok_or_else(|| Error::NotFound { name: name.to_string() })
    }

    /// A command in a stopped cell would start it without its keeper.
    async fn require_running(&self, name: &CellName) -> Result<(), Error> {
        match self.state(name).await? {
            CellState::Running => Ok(()),
            _ => Err(unsupported(&format!("a command in {name} while it is stopped (start it first)"))),
        }
    }

    /// The id in the cell's folder here, when the folder holds the disk
    /// `wsl --import` made, which `wsl --unregister` deletes.
    fn recorded_id(&self, name: &CellName) -> Option<CellId> {
        let dir = self.dir(name);
        let id = std::fs::read_to_string(dir.join(ID_FILE)).ok()?.trim().parse().ok()?;
        dir.join(DISK_FILE).is_file().then_some(id)
    }

    /// `wsl.exe` running a program in the cell as root, from `/`, with no
    /// shell in between.
    fn in_cell(&self, name: &CellName) -> Command {
        self.cli().args(["--distribution", name.as_str(), "--user", "root", "--cd", "/", "--exec"])
    }

    /// `argv` as root, with only the variables named, or as the cell's user
    /// through [`RUN`].
    fn command(&self, name: &CellName, argv: &[String], env: &[(String, String)], deadline: Option<Duration>, user: As) -> Result<Command, Error> {
        let program = check_command(argv, env)?;
        let cmd = self.in_cell(name);
        Ok(match user {
            As::Root => {
                if program.contains('=') {
                    return Err(unsupported("a program name with = in it, run as root"));
                }
                cmd.args(["/usr/bin/env", "-i", "PATH=/usr/sbin:/usr/bin:/sbin:/bin", "HOME=/root", "LANG=C.UTF-8"]).args(env.iter().map(|(k, v)| format!("{k}={v}"))).args(argv)
            }
            As::Cell => {
                let mut cmd = cmd.arg(RUN);
                for (k, v) in env {
                    cmd = cmd.arg("-e").arg(format!("{k}={v}"));
                }
                if let Some(limit) = deadline {
                    cmd = cmd.arg("-t").arg(limit.as_secs().max(1).to_string());
                }
                cmd.arg("--").args(argv)
            }
        })
    }

    fn owner(owner: Option<&GuestUser>) -> Result<As, Error> {
        match owner.map(GuestUser::as_str) {
            None | Some(CELL_USER) => Ok(As::Cell),
            Some("root") => Ok(As::Root),
            Some(other) => Err(unsupported(&format!("a copy owned by {other} in a WSL cell (its users are root and cell)"))),
        }
    }

    async fn as_root(&self, name: &CellName, argv: &[&str], stdin: Option<Vec<u8>>, what: &str) -> Result<(), Error> {
        let argv: Vec<String> = argv.iter().map(|a| (*a).to_owned()).collect();
        let mut cmd = self.command(name, &argv, &[], None, As::Root)?.deadline(IMPORT_DEADLINE);
        if let Some(bytes) = stdin {
            cmd = cmd.stdin_bytes(bytes);
        }
        self.run_ok(cmd, what).await.map(drop)
    }

    /// The pinned file, downloaded once into `<root>/images` and checked by
    /// sha256 each time it is used, so a changed file is never imported.
    async fn fetch(&self, pin: &ImagePin) -> Result<PathBuf, Error> {
        let hex = pin.digest.trim_start_matches("sha256:");
        let base = pin.location.rsplit('/').next().unwrap_or_default();
        if base.is_empty() || !base.chars().all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c)) {
            return Err(Error::Invalid { what: "a pinned download's file name", rule: "letters, digits, . _ + and - only" });
        }
        let images = self.root.join("images");
        std::fs::create_dir_all(&images).map_err(io("make the downloads folder"))?;
        let file = images.join(format!("{hex}-{base}"));
        if file.is_file() {
            if sha256_file(&file)? == hex {
                return Ok(file);
            }
            std::fs::remove_file(&file).map_err(io("remove a download that does not match its pin"))?;
        }
        let part = images.join(format!("{hex}.part"));
        let _ = std::fs::remove_file(&part);
        let curl = Command::new("curl")
            .args(["--fail", "--silent", "--show-error", "--location", "--proto", "=https", "--proto-redir", "=https", "--output"])
            .arg(&part)
            .arg(&pin.location)
            .pass_env(WINDOWS_ENV)
            .deadline(DOWNLOAD_DEADLINE);
        self.run_ok(curl, "curl").await?;
        let got = if part.is_file() { sha256_file(&part)? } else { String::new() };
        if got != hex {
            let _ = std::fs::remove_file(&part);
            return Err(Error::Tool {
                what: "the download of a pinned file".to_owned(),
                status: Some(0),
                stderr: format!("{} did not match its pin (sha256 {hex}, got {got:?}).", pin.location),
            });
        }
        std::fs::rename(&part, &file).map_err(io("keep a download"))?;
        Ok(file)
    }

    /// Everything a cell needs, as root, before its user runs anything.
    async fn provision(&self, name: &CellName, uid: u32, sealed: bool, packages: &[PathBuf]) -> Result<(), Error> {
        self.as_root(name, &["mkdir", "-p", PACKAGES, "/usr/local/lib/adytum"], None, "mkdir in the cell").await?;
        let mut debs = Vec::new();
        for (i, file) in packages.iter().enumerate() {
            let bytes = std::fs::read(file).map_err(io("read a pinned package"))?;
            let guest = format!("{PACKAGES}/{i}.deb");
            self.as_root(name, &["dd", &format!("of={guest}"), "status=none"], Some(bytes), "copy a package into the cell").await?;
            debs.push(guest);
        }
        let mut dpkg = vec!["dpkg", "--install"];
        dpkg.extend(debs.iter().map(String::as_str));
        self.as_root(name, &dpkg, None, "dpkg in the cell").await?;
        let id = uid.to_string();
        self.as_root(name, &["groupadd", "--gid", &id, CELL_USER], None, "groupadd in the cell").await?;
        self.as_root(name, &["useradd", "--uid", &id, "--gid", &id, "--create-home", "--home-dir", CELL_HOME, "--shell", "/bin/sh", CELL_USER], None, "useradd in the cell")
            .await?;
        self.as_root(name, &["chmod", "0700", CELL_HOME], None, "chmod in the cell").await?;
        self.as_root(name, &["dd", "of=/etc/wsl.conf", "status=none"], Some(wsl_conf().into_bytes()), "write wsl.conf").await?;
        self.as_root(name, &["chmod", "0644", "/etc/wsl.conf"], None, "chmod in the cell").await?;
        self.as_root(name, &["dd", &format!("of={RUN}"), "status=none"], Some(run_script(uid, sealed).into_bytes()), "write the way in").await?;
        self.as_root(name, &["chmod", "0755", RUN], None, "chmod in the cell").await
    }

    async fn terminate(&self, name: &CellName) -> Result<(), Error> {
        self.run_ok(self.cli().args(["--terminate", name.as_str()]).deadline(QUICK_DEADLINE), "wsl --terminate").await.map(drop)
    }

    fn channel_copy<'a>(&'a self, local: &'a SystemRunner, as_owner: &'a (dyn Fn(Vec<String>) -> Command + Sync)) -> Channel<'a> {
        Channel { local, remote: &*self.runner, as_owner, fail: &failure, quick: QUICK_DEADLINE, deadline: COPY_DEADLINE }
    }
}

#[async_trait]
impl Driver for Wsl {
    async fn create(&self, spec: &CellSpec, id: &CellId) -> Result<(), Error> {
        crate::policy::check_spec(spec)?;
        let Kind::Wsl(options) = &spec.kind else { return Err(unsupported("a cell of another kind")) };
        if spec.parent.is_some() {
            return Err(unsupported("a WSL cell inside another cell (WSL runs on a Windows host only)"));
        }
        if !spec.mounts.is_empty() {
            return Err(unsupported("host folders in a WSL cell (copy them in instead)"));
        }
        if !spec.ports.is_empty() {
            return Err(unsupported("published ports on a WSL cell (WSL forwards an open cell's listeners to this machine's loopback itself)"));
        }
        if spec.network.is_some() {
            return Err(unsupported("a named network for a WSL cell"));
        }
        if spec.clone_from.is_some() {
            return Err(unsupported("cloning a WSL cell"));
        }
        if spec.resources != Resources::default() {
            return Err(unsupported("CPUs, memory or a disk size for a WSL cell (every WSL distro shares the WSL VM's, set in .wslconfig)"));
        }
        if options.rootfs.arch != self.arch {
            return Err(unsupported(&format!("a {:?} root file system on a {:?} WSL VM", options.rootfs.arch, self.arch)));
        }
        if self.packages.is_empty() {
            return Err(unsupported(&format!("WSL cells on a {:?} host (Adytum pins nftables for x86_64 only)", self.arch)));
        }
        if self.distros().await?.iter().any(|(n, _)| n == &spec.name) || self.dir(&spec.name).join(DISK_FILE).exists() {
            return Err(Error::Refused(Refusal::new(
                RefusalCode::NameTaken,
                format!("WSL already has a distro named {}, or its disk.", spec.name),
                "Pick another name, or remove that distro with `wsl --unregister` if it is yours to remove.",
            )));
        }
        let rootfs = self.fetch(&options.rootfs).await?;
        let mut packages = Vec::new();
        for pin in &self.packages {
            packages.push(self.fetch(pin).await?);
        }
        let dir = self.dir(&spec.name);
        std::fs::create_dir_all(&dir).map_err(io("make the cell's folder"))?;
        std::fs::write(dir.join(ID_FILE), format!("{id}\n")).map_err(io("write the cell's id"))?;
        let import = self.cli().args(["--import", spec.name.as_str()]).arg(&dir).arg(&rootfs).args(["--version", "2"]).deadline(IMPORT_DEADLINE);
        self.run_ok(import, "wsl --import").await?;
        self.provision(&spec.name, cell_uid(id), spec.sealed, &packages).await?;
        // wsl.conf is read at start, so the cell stays stopped until it is started.
        self.terminate(&spec.name).await
    }

    /// Starts the distro with a client that keeps it running until
    /// [`stop`](Driver::stop), since WSL stops a distro with no client, then
    /// waits for its guard and systemd.
    async fn start(&self, name: &CellName) -> Result<(), Error> {
        if self.state(name).await? != CellState::Running {
            let keeper = self.in_cell(name).args(["/bin/sleep", "infinity"]);
            self.runner.spawn_detached(&keeper).await?;
        }
        let check = self.in_cell(name).args([RUN, "--check"]).deadline(START_DEADLINE);
        if let Err(e) = self.run_ok(check, "starting the WSL cell").await {
            let _ = self.terminate(name).await;
            return Err(e);
        }
        Ok(())
    }

    async fn exec(&self, name: &CellName, argv: &[String], opts: ExecOpts) -> Result<Output, Error> {
        let user = if opts.root { As::Root } else { As::Cell };
        let mut cmd = self.command(name, argv, &opts.env, opts.deadline, user)?;
        self.require_running(name).await?;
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
            return Err(unsupported("stdin bytes for a stream (write them to the stream)"));
        }
        let user = if opts.root { As::Root } else { As::Cell };
        let mut cmd = self.command(name, argv, &opts.env, opts.deadline, user)?;
        self.require_running(name).await?;
        if let Some(deadline) = opts.deadline {
            cmd = cmd.deadline(deadline);
        }
        self.runner.duplex(&cmd).await
    }

    async fn copy_in(&self, name: &CellName, host: &Path, guest: &str, owner: Option<&GuestUser>) -> Result<(), Error> {
        check_guest_path(guest)?;
        let user = Wsl::owner(owner)?;
        self.require_running(name).await?;
        // `copy` builds argument lists of its own with a program in front,
        // which `command` takes.
        let as_owner = |argv: Vec<String>| self.command(name, &argv, &[], None, user).unwrap_or_else(|_| Command::new("false"));
        let local = SystemRunner::new();
        copy::send(&self.channel_copy(&local, &as_owner), host, guest).await
    }

    async fn copy_out(&self, name: &CellName, guest: &str, host: &Path) -> Result<(), Error> {
        check_guest_path(guest)?;
        self.require_running(name).await?;
        let as_owner = |argv: Vec<String>| self.command(name, &argv, &[], None, As::Cell).unwrap_or_else(|_| Command::new("false"));
        let local = SystemRunner::new();
        copy::fetch(&self.channel_copy(&local, &as_owner), guest, host).await
    }

    /// Ends every process in the distro, its keeper included.
    async fn stop(&self, name: &CellName) -> Result<(), Error> {
        if self.state(name).await? != CellState::Running {
            return Ok(());
        }
        self.terminate(name).await
    }

    /// Only the distro whose folder here carries `id`: a distro that took
    /// the name since is someone else's, and is left alone.
    async fn remove(&self, name: &CellName, id: &CellId) -> Result<(), Error> {
        let dir = self.dir(name);
        let recorded = std::fs::read_to_string(dir.join(ID_FILE)).ok().and_then(|t| t.trim().parse::<CellId>().ok());
        if recorded.as_ref() != Some(id) {
            return Err(Error::NotFound { name: name.to_string() });
        }
        if dir.join(DISK_FILE).is_file() && self.distros().await?.iter().any(|(n, _)| n == name) {
            self.run_ok(self.cli().args(["--unregister", name.as_str()]).deadline(QUICK_DEADLINE + QUICK_DEADLINE), "wsl --unregister").await?;
        }
        std::fs::remove_dir_all(&dir).map_err(io("remove the cell's folder"))
    }

    /// The distros named `adytum-*` whose folder here holds their disk and
    /// an id; any other is not Adytum's.
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        let distros = self.distros().await?;
        Ok(distros.into_iter().filter_map(|(name, state)| self.recorded_id(&name).map(|id| Listed { name, state, id: Some(id) })).collect())
    }
}
