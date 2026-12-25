use std::time::Duration;

/// No sudo and no password, so a program in the cell cannot lift the
/// guest's firewall. Lima's admin user, which has sudo, is only the way in.
pub(crate) const EXEC_USER: &str = "cell";

/// Lima's user-mode network sends this address to the host's 127.0.0.1.
const HOST_ADDRESS: &str = "192.168.5.2";

pub(crate) fn as_user(user: &str, argv: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = ["sudo", "-n", "-u", user, "-H", "--"].iter().map(|a| (*a).to_owned()).collect();
    out.extend(argv);
    out
}

pub(crate) fn as_root(argv: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = ["sudo", "-n", "--"].iter().map(|a| (*a).to_owned()).collect();
    out.extend(argv);
    out
}

/// `argv`, killed with its process group `limit` after it starts, by a
/// `timeout` that runs as root, so the cell's user can neither stop nor
/// pause it. Killing `limactl shell` alone leaves the command running in the
/// guest. It comes up to a second after the caller's own deadline, so the
/// caller is the one that says the command ran out of time.
pub(crate) fn within(limit: Duration, argv: Vec<String>) -> Vec<String> {
    let seconds = limit.as_secs().saturating_add(1).to_string();
    let mut out = vec!["timeout".to_owned(), "--signal=KILL".to_owned(), seconds];
    out.extend(argv);
    as_root(out)
}

/// Runs as root at every boot, before `limactl start` returns: it makes the
/// exec user and loads the firewall. docs/design.md says why each rule is
/// there.
pub(crate) fn provision_script() -> String {
    SCRIPT.replace("@USER@", EXEC_USER).replace("@HOST@", HOST_ADDRESS).replace("@METADATA@", crate::egress::METADATA)
}

const SCRIPT: &str = r#"#!/bin/sh
# Written by adytum. Runs as root at every boot.
set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
user=@USER@
host=@HOST@

# The user every command runs as: no password, no sudo.
if ! id -u "$user" >/dev/null 2>&1; then
  useradd --create-home --shell /bin/bash --user-group "$user"
fi
passwd -l "$user" >/dev/null 2>&1 || true

# The firewall. Without nft there is no wall, so the cell does not start.
command -v nft >/dev/null 2>&1 || { echo "adytum: nft is missing, so the cell has no firewall" >&2; exit 1; }
install -d -m 0755 /etc/adytum

gateways=$(ip -4 route show default | awk '{ for (i = 1; i < NF; i++) if ($i == "via") print $(i + 1) }')
hosts=$(printf '%s\n' "$host" $gateways | sort -u | paste -sd, -)
resolvers=$(printf '%s\n%s\n' "$host" 192.168.5.3; awk '$1 == "nameserver" && $2 ~ /^[0-9]+[.][0-9]+[.][0-9]+[.][0-9]+$/ { print $2 }' /run/systemd/resolve/resolv.conf /etc/resolv.conf 2>/dev/null)
resolvers=$(printf '%s\n' $resolvers | grep -v '^127[.]' | sort -u | paste -sd, -)
# The subnets the cell is on: its named network and its peers, container
# bridges. The host's own address and gateway were dropped above, so a subnet
# that holds them stays closed to them.
own=$(ip -4 -o route show scope link | awk '$1 ~ /^[0-9.]+\/[0-9]+$/ { print $1 }' | sort -u | paste -sd, -)

{
  echo "table inet adytum"
  echo "delete table inet adytum"
  echo "table inet adytum {"
  echo "  chain guard {"
  # Before anything is accepted: a resolver or a route of the cell's own that
  # named link-local would open a cloud's metadata service. And no IPv6: Lima
  # gives the cell none, and the rules below read IPv4 alone.
  echo "    ip daddr { @METADATA@ } drop"
  echo "    meta nfproto ipv6 drop"
  echo "    ip daddr { $hosts } tcp flags & (syn | ack) != syn accept"
  echo "    ip daddr { $resolvers } udp dport 53 accept"
  echo "    ip daddr $host udp sport 68 udp dport 67 accept"
  echo "    ip daddr { $hosts } drop"
  [ -n "$own" ] && echo "    ip daddr { $own } accept"
  echo "    ip daddr { 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 172.16.0.0/12, 192.0.0.0/24, 192.168.0.0/16 } drop"
  echo "  }"
  echo "  chain output {"
  echo "    type filter hook output priority 0; policy accept;"
  echo "    oifname \"lo\" accept"
  # The cell's own container bridges, made after boot, so not among the
  # subnets read above: the cell reaches (and answers) its containers.
  echo "    oifname { \"nerdctl0\", \"br-*\" } accept"
  echo "    jump guard"
  echo "  }"
  echo "  chain forward {"
  echo "    type filter hook forward priority 0; policy accept;"
  echo "    ct state established,related accept"
  echo "    jump guard"
  echo "  }"
  echo "}"
} > /etc/adytum/firewall.nft.new
mv /etc/adytum/firewall.nft.new /etc/adytum/firewall.nft
nft -f /etc/adytum/firewall.nft

cat > /etc/systemd/system/adytum-firewall.service <<'UNIT'
[Unit]
Description=Adytum cell firewall
DefaultDependencies=no
Before=network-pre.target
Wants=network-pre.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/sbin/nft -f /etc/adytum/firewall.nft

[Install]
WantedBy=sysinit.target
UNIT
systemctl daemon-reload
systemctl enable adytum-firewall.service >/dev/null 2>&1
"#;

/// Lima starts a cell even when its boot script fails, so the script's
/// last step leaves this file and the driver looks for it after a start.
pub(crate) const READY: &str = "/run/adytum/ready";

/// What a cell runs as root at every boot: the firewall, then for a cell
/// that holds containers gVisor's runsc and containerd shim, installed once
/// from the pinned archive and checked against its sha256 before anything
/// is unpacked, then the ready file. A failed step ends the script before
/// the ready file.
pub(crate) fn boot_script(
    gvisor: Option<&crate::lima::GvisorPin>,
    desktop: bool,
    bubblewrap: bool,
    microsandbox: Option<&crate::lima::ReleasePin>,
    firecracker: Option<&crate::lima::FirecrackerPins>,
) -> String {
    let mut script = provision_script();
    if let Some(pin) = gvisor {
        let hex = pin.digest.strip_prefix("sha256:").unwrap_or(&pin.digest);
        script.push_str(&GVISOR.replace("@VERSION@", &pin.version).replace("@URL@", &pin.location).replace("@SHA256@", hex));
    }
    if bubblewrap {
        script.push_str(BUBBLEWRAP);
    }
    if let Some(pin) = microsandbox {
        let hex = pin.digest.strip_prefix("sha256:").unwrap_or(&pin.digest);
        script.push_str(&MICROSANDBOX.replace("@VERSION@", &pin.version).replace("@URL@", &pin.location).replace("@SHA256@", hex));
    }
    #[cfg(feature = "firecracker")]
    if let Some(pins) = firecracker {
        script.push_str(&firecracker_script(pins));
    }
    #[cfg(not(feature = "firecracker"))]
    let _ = firecracker;
    if desktop {
        script.push_str(&DESKTOP.replace("@USER@", EXEC_USER).replace("@DISPLAY@", DISPLAY).replace("@VNC@", &VNC_PORT.to_string()).replace("@PASS@", VNC_PASSWORD));
        script.push_str(&desktop_tools_script());
    }
    script.push_str("\n# The cell is ready only if every step above held.\ninstall -d -m 0755 /run/adytum\ntouch ");
    script.push_str(READY);
    script.push('\n');
    script
}

/// bubblewrap from the image's own signed packages, and an AppArmor profile
/// that lets it make user namespaces where Ubuntu restricts them. The
/// namespaces' programs still cannot make more (`--disable-userns`).
const BUBBLEWRAP: &str = r#"
# bubblewrap, for the cell's bubblewrap cells.
if ! command -v bwrap >/dev/null 2>&1; then
  DEBIAN_FRONTEND=noninteractive apt-get update -q
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends bubblewrap
fi
command -v setpriv >/dev/null 2>&1 || { echo "adytum: setpriv is missing" >&2; exit 1; }
if [ "$(sysctl -n kernel.apparmor_restrict_unprivileged_userns 2>/dev/null || echo 0)" = 1 ]; then
  cat > /etc/apparmor.d/adytum-bwrap <<'PROFILE'
abi <abi/4.0>,
include <tunables/global>

profile adytum-bwrap /usr/bin/bwrap flags=(unconfined) {
  userns,
}
PROFILE
  apparmor_parser -r /etc/apparmor.d/adytum-bwrap
fi
install -d -m 0755 /var/lib/adytum
"#;

/// microsandbox from its release archive, checked against its sha256 before
/// it is unpacked, as its installer lays it out: `msb` in `bin`, libkrunfw
/// in `lib`. It needs KVM, which the cell's nested virtualization gives.
const MICROSANDBOX: &str = r#"
# microsandbox, for the cell's microsandbox cells.
[ -e /dev/kvm ] || { echo "adytum: /dev/kvm is missing, so microsandbox cannot run" >&2; exit 1; }
root=/usr/local/lib/adytum/microsandbox-@VERSION@
if [ ! -e "$root/bin/msb" ]; then
  dir=$(mktemp -d)
  curl -fsSL --retry 3 -o "$dir/msb.tar.gz" "@URL@"
  echo "@SHA256@  $dir/msb.tar.gz" | sha256sum -c --quiet -
  tar -x -z --no-same-owner -f "$dir/msb.tar.gz" -C "$dir"
  install -d -m 0755 "$root/bin" "$root/lib"
  install -m 0755 "$dir/msb" "$root/bin/msb"
  for lib in "$dir"/libkrunfw.so.*; do install -m 0644 "$lib" "$root/lib/"; done
  rm -r "$dir"
fi
ln -sfn "$root/bin/msb" /usr/local/bin/msb
install -d -m 0700 /var/lib/adytum/microsandbox
"#;

fn hex(digest: &str) -> &str {
    digest.strip_prefix("sha256:").unwrap_or(digest)
}

/// The Firecracker part with its pins, Adytum's agent, and a stamp of all
/// of them, so a cell rebuilds its root file system when any changes.
#[cfg(feature = "firecracker")]
fn firecracker_script(pins: &crate::lima::FirecrackerPins) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let digest = Sha256::digest(format!("{FIRECRACKER}{}{}", crate::firecracker::AGENT, pins.rootfs.digest).as_bytes());
    let stamp = digest.iter().take(8).fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    });
    let arch = pins.release.location.rsplit('-').next().and_then(|tail| tail.strip_suffix(".tgz")).unwrap_or("aarch64");
    FIRECRACKER
        .replace("@VERSION@", &pins.release.version)
        .replace("@ARCH@", arch)
        .replace("@URL@", &pins.release.location)
        .replace("@SHA256@", hex(&pins.release.digest))
        .replace("@KERNEL@", &pins.kernel.version)
        .replace("@KERNEL_URL@", &pins.kernel.location)
        .replace("@KERNEL_SHA256@", hex(&pins.kernel.digest))
        .replace("@ROOTFS_URL@", &pins.rootfs.location)
        .replace("@ROOTFS_SHA256@", hex(&pins.rootfs.digest))
        .replace("@STAMP@", &stamp)
        .replace("@VMM@", &crate::firecracker::VMM_ID.to_string())
        .replace("@AGENT@", crate::firecracker::AGENT.trim_end())
}

/// Firecracker and its jailer from the release archive, and the guest kernel
/// and root file system from Firecracker's CI artifacts, each checked
/// against its sha256 before it is used. The root file system gets the
/// cell's user, root's password locked, no ssh or login prompts, and
/// Adytum's agent, which systemd starts first. The Lima cell forwards and
/// masquerades the cells' networks, and drops what they send to it or to
/// each other. It needs KVM, which the cell's nested virtualization gives.
#[cfg(feature = "firecracker")]
const FIRECRACKER: &str = r#"
# Firecracker, for the cell's Firecracker cells.
[ -e /dev/kvm ] || { echo "adytum: /dev/kvm is missing, so Firecracker cannot run" >&2; exit 1; }
lib=/usr/local/lib/adytum/firecracker
if [ "$(cat "$lib/release" 2>/dev/null || true)" != "@VERSION@ @KERNEL@" ]; then
  dir=$(mktemp -d)
  curl -fsSL --retry 3 -o "$dir/firecracker.tgz" "@URL@"
  echo "@SHA256@  $dir/firecracker.tgz" | sha256sum -c --quiet -
  curl -fsSL --retry 3 -o "$dir/vmlinux" "@KERNEL_URL@"
  echo "@KERNEL_SHA256@  $dir/vmlinux" | sha256sum -c --quiet -
  tar -x -z --no-same-owner -f "$dir/firecracker.tgz" -C "$dir"
  install -d -m 0755 "$lib"
  install -m 0755 "$dir/release-v@VERSION@-@ARCH@/firecracker-v@VERSION@-@ARCH@" "$lib/firecracker"
  install -m 0755 "$dir/release-v@VERSION@-@ARCH@/jailer-v@VERSION@-@ARCH@" "$lib/jailer"
  install -m 0644 "$dir/vmlinux" "$lib/vmlinux"
  echo "@VERSION@ @KERNEL@" > "$lib/release"
  rm -r "$dir"
fi
# The user the jailer drops Firecracker to.
getent group adytum-vmm >/dev/null || groupadd --system --gid @VMM@ adytum-vmm
id -u adytum-vmm >/dev/null 2>&1 || useradd --system --uid @VMM@ --gid @VMM@ --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin adytum-vmm
[ "$(id -u adytum-vmm)" = @VMM@ ] || { echo "adytum: the user adytum-vmm is not uid @VMM@" >&2; exit 1; }
state=/var/lib/adytum/firecracker
install -d -m 0700 "$state" "$state/cells" "$state/jail"
if [ ! -e "$state/rootfs.@STAMP@" ] || [ ! -e "$state/rootfs.ext4" ]; then
  dir=$(mktemp -d)
  curl -fsSL --retry 3 -o "$dir/rootfs.squashfs" "@ROOTFS_URL@"
  echo "@ROOTFS_SHA256@  $dir/rootfs.squashfs" | sha256sum -c --quiet -
  r="$dir/root"
  unsquashfs -q -d "$r" "$dir/rootfs.squashfs" >/dev/null
  # uid 1000 is the cell's user, with no password and no sudo; root's
  # password is locked.
  usermod --prefix "$r" -l cell -d /home/cell ubuntu
  groupmod --prefix "$r" -n cell ubuntu
  if [ -d "$r/home/ubuntu" ]; then mv "$r/home/ubuntu" "$r/home/cell"; else install -d "$r/home/cell"; fi
  chown 1000:1000 "$r/home/cell"
  chmod 0700 "$r/home/cell"
  usermod --prefix "$r" -L root
  [ ! -e "$r/usr/bin/sudo" ] || { echo "adytum: the guest has sudo" >&2; exit 1; }
  # Nothing listens but the agent: no ssh, no login prompts, and no address
  # from the MAC.
  for unit in ssh.service ssh.socket serial-getty@ttyS0.service getty@tty1.service fcnet.service; do
    ln -sf /dev/null "$r/etc/systemd/system/$unit"
  done
  rm -f "$r/etc/systemd/system/sockets.target.wants/ssh.socket" "$r/etc/systemd/system/getty.target.wants/getty@tty1.service"
  rm -f "$r/etc/resolv.conf"
  printf 'nameserver 1.1.1.1
nameserver 8.8.8.8
' > "$r/etc/resolv.conf"
  install -d -m 0755 "$r/usr/local/lib/adytum"
  cat > "$r/usr/local/lib/adytum/agent.py" <<'ADYTUM_AGENT'
@AGENT@
ADYTUM_AGENT
  cat > "$r/etc/systemd/system/adytum-agent.service" <<'UNIT'
[Unit]
Description=Adytum's agent
DefaultDependencies=no
After=local-fs.target

[Service]
ExecStart=/usr/bin/python3 -I /usr/local/lib/adytum/agent.py
Restart=always

[Install]
WantedBy=sysinit.target
UNIT
  ln -sf ../adytum-agent.service "$r/etc/systemd/system/sysinit.target.wants/adytum-agent.service"
  truncate -s 2G "$dir/rootfs.ext4"
  mkfs.ext4 -q -F -d "$r" "$dir/rootfs.ext4"
  mv "$dir/rootfs.ext4" "$state/rootfs.ext4"
  find "$state" -maxdepth 1 -name 'rootfs.*' ! -name rootfs.ext4 -delete
  touch "$state/rootfs.@STAMP@"
  rm -rf "$dir"
fi
# The cells' networks reach the internet through this cell, and never this
# cell or each other.
sysctl -q -w net.ipv4.ip_forward=1
nft -f - <<'RULES'
table ip adytum_firecracker
delete table ip adytum_firecracker
table ip adytum_firecracker {
  chain input {
    type filter hook input priority 0; policy accept;
    iifname "adyfc*" drop
  }
  chain forward {
    type filter hook forward priority 0; policy accept;
    iifname "adyfc*" oifname "adyfc*" drop
  }
  chain postrouting {
    type nat hook postrouting priority srcnat; policy accept;
    ip saddr 10.209.0.0/16 oifname != "adyfc*" masquerade
  }
}
RULES
"#;

/// The display a desktop cell's programs draw on: give them `DISPLAY=:99`.
pub const DISPLAY: &str = ":99";
/// Where the desktop's screen share listens, on the guest's loopback only.
pub const VNC_PORT: u16 = 5900;
pub(crate) const VNC_PASSWORD: &str = "/run/adytum/vnc/pass";
pub(crate) const VNC_UNIT: &str = "adytum-vnc.service";

/// A display for the cell's user, always on, and a screen share started
/// only while someone views it, with a password made for that one view.
/// Neither listens beyond the guest's loopback.
const DESKTOP: &str = r#"
# A desktop: a virtual display, and a screen share on the guest's loopback.
marker=/usr/local/lib/adytum/desktop
if [ ! -e "$marker" ]; then
  DEBIAN_FRONTEND=noninteractive apt-get update -q
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends xvfb x11vnc socat
  install -d -m 0755 /usr/local/lib/adytum
  touch "$marker"
fi
cat > /etc/systemd/system/adytum-display.service <<'UNIT'
[Unit]
Description=Adytum desktop, the display

[Service]
User=@USER@
Group=@USER@
ExecStart=/usr/bin/Xvfb @DISPLAY@ -screen 0 1280x800x24 -nolisten tcp
Restart=on-failure

[Install]
WantedBy=multi-user.target
UNIT
cat > /etc/systemd/system/adytum-vnc.service <<'UNIT'
[Unit]
Description=Adytum desktop, the screen share on 127.0.0.1
Requires=adytum-display.service
After=adytum-display.service

[Service]
User=@USER@
Group=@USER@
ExecStart=/usr/bin/x11vnc -display @DISPLAY@ -localhost -rfbport @VNC@ -passwdfile @PASS@ -forever -shared -noxdamage -quiet
Restart=on-failure
UNIT
systemctl daemon-reload
systemctl enable --now adytum-display.service >/dev/null 2>&1
"#;

/// A desktop's window manager, the programs `adytum screen` and `adytum
/// clipboard` run, and the folders files come in and go out through. A
/// cell made before these were part of the desktop gets them from
/// `adytum screen <name> setup`, which runs this as root.
pub(crate) fn desktop_tools_script() -> String {
    DESKTOP_TOOLS.replace("@USER@", EXEC_USER).replace("@DISPLAY@", DISPLAY).replace("@HOME@", CELL_HOME)
}

/// The cell's user's home in a Lima cell.
pub const CELL_HOME: &str = "/home/cell";
/// Where `adytum cp <file> <name>:` puts a file, and where a person or an
/// agent picks it from in a file dialog.
pub const INBOX: &str = "/home/cell/Inbox";
/// Where the cell's browser saves downloads, for `adytum cp <name>:Downloads/<file> .`.
pub const DOWNLOADS: &str = "/home/cell/Downloads";

const DESKTOP_TOOLS: &str = r#"
# The desktop's tools: a window manager, so a click gives a window the
# keyboard and a popup comes to the front, and the programs adytum screen
# and adytum clipboard run. Then the folders files come in and go out through.
marker=/usr/local/lib/adytum/desktop-tools-1
if [ ! -e "$marker" ]; then
  DEBIAN_FRONTEND=noninteractive apt-get update -q
  DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends openbox xdotool scrot xclip
  install -d -m 0755 /usr/local/lib/adytum
  touch "$marker"
fi
cat > /etc/systemd/system/adytum-wm.service <<'UNIT'
[Unit]
Description=Adytum desktop, the window manager
Requires=adytum-display.service
After=adytum-display.service

[Service]
User=@USER@
Group=@USER@
Environment=DISPLAY=@DISPLAY@
ExecStart=/usr/bin/openbox
Restart=on-failure

[Install]
WantedBy=multi-user.target
UNIT
install -d -o @USER@ -g @USER@ -m 0700 @HOME@/Inbox @HOME@/Downloads
# Ubuntu's nightly updates restart the services whose libraries they replace.
# The desktop's are left running: a restart would close the person's window
# and their browser. They get the new libraries when the cell next starts.
install -d -m 0755 /etc/needrestart/conf.d
echo '$nrconf{override_rc}{qr(^adytum-)} = 0;' > /etc/needrestart/conf.d/adytum.conf
systemctl daemon-reload
systemctl enable --now adytum-wm.service >/dev/null 2>&1
"#;

const GVISOR: &str = r#"
# gVisor, so a container gets a kernel of its own.
marker=/usr/local/lib/adytum/gvisor-@VERSION@
if [ ! -e "$marker" ]; then
  dir=$(mktemp -d)
  curl -fsSL --retry 3 -o "$dir/gvisor.tar.zstd" "@URL@"
  echo "@SHA256@  $dir/gvisor.tar.zstd" | sha256sum -c --quiet -
  tar -x --zstd --no-same-owner -f "$dir/gvisor.tar.zstd" -C "$dir" runsc containerd-shim-runsc-v1 gvisor-bin
  install -m 0755 "$dir/runsc" "$dir/containerd-shim-runsc-v1" /usr/local/bin/
  # runsc starts its sentry and helpers from here.
  rm -rf /usr/local/bin/gvisor-bin
  mv "$dir/gvisor-bin" /usr/local/bin/gvisor-bin
  chmod -R go-w /usr/local/bin/gvisor-bin
  rm -r "$dir"
  install -d -m 0755 /usr/local/lib/adytum
  touch "$marker"
fi
/usr/local/bin/runsc --version >/dev/null
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> String {
        provision_script()
    }

    /// Where `needle` first appears, failing with the script in view.
    fn at(script: &str, needle: &str) -> usize {
        script.find(needle).unwrap_or_else(|| panic!("{needle:?} is not in the script:\n{script}"))
    }

    #[test]
    fn the_scripts_are_valid_shell() {
        let pin = crate::lima::gvisor(crate::Arch::Aarch64).unwrap();
        for script in [
            boot_script(None, false, false, None, None),
            boot_script(Some(&pin), true, true, crate::lima::microsandbox(crate::Arch::Aarch64).as_ref(), crate::lima::firecracker(crate::Arch::Aarch64).as_ref()),
        ] {
            let mut sh = std::process::Command::new("sh").arg("-n").stdin(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
            std::io::Write::write_all(&mut sh.stdin.take().unwrap(), script.as_bytes()).unwrap();
            let out = sh.wait_with_output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
    }

    #[test]
    fn gvisor_is_checked_against_its_pin_before_it_is_unpacked_and_installed_once() {
        let pin = crate::lima::gvisor(crate::Arch::Aarch64).unwrap();
        let script = boot_script(Some(&pin), false, false, None, None);
        let hex = pin.digest.strip_prefix("sha256:").unwrap();
        assert!(script.contains(&format!("echo \"{hex}  $dir/gvisor.tar.zstd\" | sha256sum -c --quiet -")), "{script}");
        assert!(script.contains(&pin.location) && script.contains(&format!("gvisor-{}", pin.version)));
        assert!(at(&script, "sha256sum -c") < at(&script, "tar -x"), "nothing is unpacked before the check");
        assert!(at(&script, "if [ ! -e \"$marker\" ]") < at(&script, "curl"));
        assert!(at(&script, "nft -f /etc/adytum/firewall.nft") < at(&script, "curl"), "the firewall comes first");
        assert!(!boot_script(None, false, false, None, None).contains("gvisor"));
    }

    #[test]
    fn a_desktop_listens_on_the_guests_loopback_only_and_shares_its_screen_only_when_asked() {
        let script = boot_script(None, true, false, None, None);
        assert!(script.contains("Xvfb :99 -screen 0 1280x800x24 -nolisten tcp"), "{script}");
        assert!(script.contains("x11vnc -display :99 -localhost -rfbport 5900 -passwdfile /run/adytum/vnc/pass"), "{script}");
        assert!(script.contains("User=cell"), "the cell's user draws on it, not root");
        assert!(script.contains("systemctl enable --now adytum-display.service"));
        assert!(!script.contains("enable --now adytum-vnc"), "the screen share starts only for a view");
        assert!(at(&script, "table inet adytum") < at(&script, "apt-get"), "the firewall comes first");
        assert!(!boot_script(None, false, false, None, None).contains("Xvfb"));
    }

    #[test]
    fn a_desktop_has_a_window_manager_its_screen_tools_and_an_inbox_and_downloads() {
        let script = boot_script(None, true, false, None, None);
        assert!(script.contains("--no-install-recommends openbox xdotool scrot xclip"), "{script}");
        assert!(script.contains("Environment=DISPLAY=:99\nExecStart=/usr/bin/openbox"), "{script}");
        assert!(script.contains("install -d -o cell -g cell -m 0700 /home/cell/Inbox /home/cell/Downloads"), "{script}");
        assert!(script.contains("echo '$nrconf{override_rc}{qr(^adytum-)} = 0;' > /etc/needrestart/conf.d/adytum.conf"), "an update never closes the person's window: {script}");
        assert!(at(&script, "adytum-display.service >/dev/null") < at(&script, "enable --now adytum-wm.service"), "the display comes before its window manager");
        assert!(at(&script, "adytum-wm.service >/dev/null") < at(&script, READY), "the cell is ready only with its tools");
        assert!(!boot_script(None, false, false, None, None).contains("openbox"));
    }

    #[test]
    fn a_cell_that_holds_bubblewrap_cells_installs_it_after_the_firewall_and_lets_only_bwrap_make_namespaces() {
        let script = boot_script(None, false, true, None, None);
        assert!(at(&script, "table inet adytum") < at(&script, "apt-get install -y -q --no-install-recommends bubblewrap"));
        assert!(script.contains("profile adytum-bwrap /usr/bin/bwrap flags=(unconfined) {\n  userns,\n}"), "{script}");
        assert!(script.contains("command -v setpriv"));
        assert!(!boot_script(None, false, false, None, None).contains("bwrap"));
    }

    #[test]
    fn the_ready_file_is_the_last_step_of_a_script_that_stops_at_the_first_failure() {
        let pin = crate::lima::gvisor(crate::Arch::Aarch64).unwrap();
        for script in [
            boot_script(None, false, false, None, None),
            boot_script(Some(&pin), true, true, crate::lima::microsandbox(crate::Arch::Aarch64).as_ref(), crate::lima::firecracker(crate::Arch::Aarch64).as_ref()),
        ] {
            assert!(script.starts_with("#!/bin/sh\n# Written by adytum. Runs as root at every boot.\nset -eu\n"), "{script}");
            assert!(script.trim_end().ends_with(&format!("touch {READY}")), "{script}");
            assert_eq!(script.matches("#!/bin/sh").count(), 1);
        }
    }

    #[test]
    fn the_shell_escapes_reach_the_guest_as_written() {
        // A `\n` that became a real newline in the source would still run, and hide the mistake.
        let script = open();
        assert!(script.contains(r"printf '%s\n' "), "{script}");
        assert!(script.contains(r#"echo "    oifname \"lo\" accept""#), "{script}");
    }

    #[test]
    fn the_hosts_address_is_dropped_after_the_replies_and_dns_it_must_keep() {
        let script = open();
        assert!(script.contains("host=192.168.5.2\n"));
        let replies = at(&script, "ip daddr { $hosts } tcp flags & (syn | ack) != syn accept");
        let dns = at(&script, "ip daddr { $resolvers } udp dport 53 accept");
        let drop = at(&script, "ip daddr { $hosts } drop");
        assert!(replies < drop && dns < drop, "an accept after the drop never matches");
        // The gateway is the host too, whatever the address.
        assert!(script.contains("ip -4 route show default"));
        // Lima's own resolver is the host's address: UDP only, never TCP.
        assert!(!script.contains("tcp dport 53"));
    }

    #[test]
    fn replies_to_the_hosts_connections_are_told_apart_by_the_syn_flag_not_by_conntrack() {
        // A connection the host opened (Lima's ssh) may be older than the rules.
        let script = open();
        let output = &script[at(&script, "chain output {")..at(&script, "chain forward {")];
        assert!(!output.contains("ct state"), "{output}");
    }

    #[test]
    fn the_cell_reaches_its_own_container_bridges_but_its_containers_still_meet_the_guard() {
        // A service in the cell, such as a relay, answers its containers on
        // their bridges; a container going to another bridge is forwarded,
        // not output, so the guard still sees it.
        let script = open();
        let output = &script[at(&script, "chain output {")..at(&script, "chain forward {")];
        assert!(at(output, r#"oifname { \"nerdctl0\", \"br-*\" } accept"#) < at(output, "jump guard"), "{output}");
        let forward = &script[at(&script, "chain forward {")..];
        assert!(!forward.contains("oifname"), "{forward}");
    }

    #[test]
    fn a_container_gets_its_replies_and_its_new_connections_meet_the_guard() {
        // A container's connection out is new when it is forwarded, so the
        // guard sees it; only what comes back is let through by state.
        let script = open();
        let forward = &script[at(&script, "chain forward {")..];
        assert!(at(forward, "ct state established,related accept") < at(forward, "jump guard"), "{forward}");
        assert!(!forward.contains("ct state new"), "{forward}");
    }

    #[test]
    fn the_rest_of_the_hosts_network_is_closed_except_the_subnets_the_cell_is_on() {
        let script = open();
        let own = at(&script, "ip daddr { $own } accept");
        let private = at(&script, "ip daddr { 0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 172.16.0.0/12, 192.0.0.0/24, 192.168.0.0/16 } drop");
        assert!(own < private);
        assert!(at(&script, "ip daddr { $hosts } drop") < own, "the host's address must not be rescued by the own-subnet rule");
    }

    #[test]
    fn the_rules_hook_output_and_forward_so_a_container_cannot_go_around() {
        let script = open();
        assert!(script.contains("type filter hook output priority 0; policy accept;"));
        assert!(script.contains("type filter hook forward priority 0; policy accept;"));
        assert_eq!(script.matches("jump guard").count(), 2);
    }

    #[test]
    fn the_rules_are_loaded_now_and_at_every_boot_before_the_network() {
        let script = open();
        assert!(script.contains("nft -f /etc/adytum/firewall.nft\n"));
        assert!(script.contains("Before=network-pre.target"));
        assert!(script.contains("systemctl enable adytum-firewall.service"));
        // No nft, no wall: the cell must not come up without one.
        assert!(script.contains("nft is missing") && script.contains("exit 1"));
        // The table is replaced whole, so a second boot leaves no duplicates.
        assert!(at(&script, "delete table inet adytum") < at(&script, "echo \"table inet adytum {\""));
    }

    #[test]
    fn the_exec_user_has_no_password_and_no_sudo_rule() {
        let script = open();
        assert!(script.contains("user=cell\n"));
        assert!(script.contains("useradd --create-home --shell /bin/bash --user-group \"$user\""));
        assert!(script.contains("passwd -l \"$user\""));
        for power in ["sudoers", "usermod", "adduser", "gpasswd", "NOPASSWD"] {
            assert!(!script.contains(power), "{power}");
        }
    }

    #[test]
    fn commands_run_as_the_exec_user_or_as_root_never_as_the_admin_user() {
        let argv = vec!["id".to_owned(), "-un".to_owned()];
        assert_eq!(as_user(EXEC_USER, argv.clone()), ["sudo", "-n", "-u", "cell", "-H", "--", "id", "-un"]);
        assert_eq!(as_root(argv), ["sudo", "-n", "--", "id", "-un"]);
        // A command that starts with a dash is not read as an option of sudo.
        assert_eq!(as_user(EXEC_USER, vec!["-u".to_owned()])[6], "-u");
    }
}
