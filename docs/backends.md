# Backends

Which open-source isolation tools Adytum can run cells on, on macOS, Linux and Windows, ranked by what they give a cell, and which ones Adytum supports. Versions and states are as of 30 November 2026; each claim links its source. [The design](design.md) says how the supported ones fit and what each promises.

## What a backend must give

Adytum's promise is the same for every kind of cell: a program in it runs as an unprivileged user, cannot reach this machine's loopback services or its LAN, and gets this machine's files only through a copy someone starts. A backend fits the `Driver` trait if it can make a cell, start and stop it, run an argument list in it with stdin and the exit code passed through, carry a live byte stream, list the cells it made with something that proves they are Adytum's, and remove them. Copies go through `exec` (`tar`, `dd`, `cat` as the cell's user), so a backend needs no copy command of its own.

Signal, in order of weight:

1. Isolation strength: a hypervisor (a kernel of the cell's own) above a kernel in user space (gVisor) above namespaces or a sandbox profile on the host's kernel.
2. How it closes the host: whether the default reaches the host's loopback or LAN, and whether there is a way to stop that which a program in the cell cannot undo.
3. Maintenance: releases in the last six months.
4. An OSI licence.
5. Adoption.
6. A command line or API that maps onto the driver without a daemon, root, or a password.

## Supported

| Backend | Kind | OS | Boundary | Network | Runs as |
|---|---|---|---|---|---|
| Lima 2.1.2 (`vz`) | `lima` | macOS | hypervisor | internet; host and LAN dropped by an nftables guard in the guest | `cell`, no sudo |
| OCI containers under gVisor, through nerdctl | `container` | in a Lima cell | gVisor in a VM | none, or the parent's network behind its guard | uid 1000, no capabilities |
| bubblewrap | `bubblewrap` | Linux, or in a Lima cell | shared kernel | none | uid 1000 in its own user namespace |
| microsandbox 0.8.4 | `microsandbox` | macOS, Linux, or in a Lima cell with nested virtualization | hypervisor (libkrun) | the public internet only, through microsandbox's stack outside the guest; none when sealed | uid 1000 |
| Firecracker 1.18.0, under its jailer | `firecracker` | in a Lima cell with nested virtualization | hypervisor (KVM) | the internet, through a TAP device in a namespace of its own whose nftables rules drop the host, the LAN and the Lima cell outside the guest; no network card when sealed | `cell` (uid 1000), no sudo, root locked |
| WSL 2, a distro per cell | `wsl` | Windows, x86_64 | hypervisor (one WSL VM shared by every distro) | the internet; the host, the LAN and the WSL VM's own addresses dropped by an nftables guard in the distro that matches the cell's uid, which root in any distro can lift; none when sealed | `cell` (a uid of its own), no sudo, no capabilities |

Lima, microsandbox and Firecracker are the VM tier; bubblewrap is the process tier: a cell is a folder, and every command runs in a sandbox of its own around it. They start in milliseconds and need no image, but share the host's kernel, so they hold work that needs no network, such as running a build or a tool on files copied in. A VM cell is for anything that needs a network or a stronger wall. A microsandbox cell is a microVM from a pinned OCI image, and its network is closed to the host and the LAN outside the guest, where root in the cell cannot reach the rules. A Firecracker cell is a microVM from a pinned kernel and root file system, started by Firecracker's jailer as an unprivileged user in a chroot, and reached through an agent of Adytum's over vsock. bubblewrap runs on Linux, and on a Mac inside a Lima cell made with `--bubblewrap`, which is a Mac's process tier. A WSL cell is Windows' VM tier, with a weaker wall than the others: its guard is inside the shared VM, not outside the cell.

## Next

- **Apple `container`** for a VM per container on macOS 26. Strong and well kept, but its only way to close the LAN is `--network none`, and it installs from a signed package that needs an administrator.
- **Lima 2.3**, whose `networkOpts.hostLoopback: false` closes the host's loopback outside the guest on `vz`. The LAN still needs the guest's guard.

## macOS

### VM tier

| Rank | Tool | Version | Licence | Why |
|---|---|---|---|---|
| 1 | microsandbox (`msb`) | 0.8.4, 2026-11-30 | Apache-2.0 | A libkrun microVM per sandbox on Hypervisor.framework. Default network: public internet only. Installs to a folder of the user's without sudo. Pre-1.0. |
| 2 | Apple `container` | 1.7.1, 2026-11-06 | Apache-2.0 | A lightweight VM per container. Reaches the LAN by default; `--network none` is the only closed mode. Signed `.pkg` needs an administrator. |
| 3 | Lima | 2.3.0, 2026-11-06 (Adytum pins 2.1.2) | Apache-2.0 | A full VM. Reaches the host's loopback and LAN by default; Adytum closes both with a guard in the guest. Mature, widely used. |
| 4 | Tart | 2.42.0, 2026-11-17 | FSL-1.1-ALv2, not OSI | Full macOS and Linux VMs. Its isolating network helper needs setuid or sudo. Excluded on licence. |
| 5 | vfkit, UTM, krunvm, krunkit | | Apache-2.0 | Building blocks: no exec (vfkit), AppleScript only (UTM), or networking that acts with the host's own network rights (libkrun's TSI). |

- microsandbox: [releases](https://github.com/superradcompany/microsandbox/releases/tag/v0.8.4), [network defaults](https://github.com/superradcompany/microsandbox/blob/v0.8.4/docs/security/network.mdx), [commands](https://github.com/superradcompany/microsandbox/blob/v0.8.4/docs/cli/sandbox-commands.mdx), [isolation](https://github.com/superradcompany/microsandbox/blob/main/docs/security/isolation.mdx), [version gates](https://github.com/superradcompany/microsandbox/blob/main/COMPATIBILITY.md).
- Apple `container`: [repository](https://github.com/apple/container), [technical overview](https://github.com/apple/container/blob/main/docs/technical-overview.md), [command reference](https://github.com/apple/container/blob/main/docs/command-reference.md), [`--network none`](https://github.com/apple/container/pull/739).
- Lima: [2.3.0](https://github.com/lima-vm/lima/releases/tag/v2.3.0), [user-mode network](https://lima-vm.io/docs/config/network/user/), [adopters](https://github.com/lima-vm/lima#adopters).
- Tart: [licence](https://github.com/openai/tart/blob/main/LICENSE), [relicensing](https://github.com/openai/tart/pull/1238), [Softnet](https://github.com/openai/softnet#readme).
- [vfkit](https://github.com/crc-org/vfkit), [UTM scripting](https://docs.getutm.app/scripting/scripting/), [libkrun](https://github.com/libkrun/libkrun), [krunkit](https://github.com/libkrun/krunkit/blob/main/docs/usage.md).

Excluded: OrbStack (closed source), Colima (Lima underneath, one shared VM), and Podman machine, which mounts the home folder and maps a host address to the host's loopback by default ([machine init](https://github.com/podman-container-tools/podman/blob/main/docs/source/markdown/podman-machine-init.1.md.in), [gvproxy](https://github.com/containers/gvisor-tap-vsock/blob/main/cmd/gvproxy/config.go)).

### Process tier

Adytum has none on macOS itself. A Mac runs process cells in a Lima cell made with `--bubblewrap`, behind the VM.

## Linux

### VM tier

| Rank | Tool | Version | Licence | Why |
|---|---|---|---|---|
| 1 | microsandbox | 0.8.4, 2026-11-30 | Apache-2.0 | KVM microVM per sandbox; needs `/dev/kvm` and nothing else. The same command and the same network defaults as on macOS. |
| 2 | Incus | 7.7.0, 2026-11-27 | Apache-2.0 | `exec --user`, `file push` and `pull`, JSON listing, network ACLs; but a root daemon. |
| 3 | Firecracker | 1.18.0, 2026-11-09 | Apache-2.0 | Runs AWS Lambda. No exec agent of its own, TAP networking that needs `CAP_NET_ADMIN`, and a jailer that needs root, so Adytum runs it in a Lima cell, where it has root, with an agent of its own over vsock. firectl and its SDK were retired on 2026-11-10; Adytum uses neither. |
| 4 | Cloud Hypervisor | 55.0, 2026-11-19 | Apache-2.0 and BSD-3-Clause | The same gaps as Firecracker, without a jailer. |
| 5 | Kata Containers | 4.4.0, 2026-11-17 | Apache-2.0 | A VM per container, behind a root containerd 2.3 or later. |
| 6 | Lima on QEMU | 2.3.0 | Apache-2.0 | Reuses Adytum's Lima driver, but `hostLoopback: false` is for `vz` only, so the host's loopback is open unless the guest's guard closes it. |

- [Incus](https://github.com/lxc/incus/releases/tag/v7.7.0), [Firecracker](https://github.com/firecracker-microvm/firecracker/releases/tag/v1.18.0) and [its getting-started guide](https://raw.githubusercontent.com/firecracker-microvm/firecracker/main/docs/getting-started.md), [Cloud Hypervisor](https://github.com/cloud-hypervisor/cloud-hypervisor/releases), [Kata](https://github.com/kata-containers/kata-containers/releases), [microsandbox on Linux](https://docs.microsandbox.dev/troubleshooting/linux.md).

### Process tier

| Rank | Tool | Version | Licence | Why |
|---|---|---|---|---|
| 1 | bubblewrap | 0.13.1, 2026-10-14 (Ubuntu 24.04 ships 0.9.0) | LGPL-2.1-or-later | Namespaces of its own per command, `--unshare-net` for a network with only its own loopback, `--disable-userns`, `--cap-drop`. Used by Flatpak, sandbox-runtime and Codex. Needs unprivileged user namespaces since 0.12. |
| 2 | gVisor (`runsc`) | release-20261123.2 | Apache-2.0 | A kernel in user space; but rootless use outside a container engine is `runsc do`, meant for testing, which falls back to the host's network unless told `--network=none`. Adytum uses it through nerdctl instead. |
| 3 | Podman, rootless | 6.2.1, 2026-11-24 | Apache-2.0 | pasta keeps the host's loopback closed by default, but the LAN and `host.containers.internal` stay open. |
| 4 | nsjail | 3.6 | Apache-2.0 | Strong, but one vendor and less used. |
| 5 | Landlock with seccomp (landrun) | 0.2.0 | | A hardening layer: Landlock's network rules match ports, never addresses, so it cannot close the LAN. |
| 6 | systemd-nspawn | 262 | LGPL-2.1-or-later | Unprivileged only from systemd 257; Ubuntu 24.04 has 255. |

- bubblewrap: [releases](https://github.com/containers/bubblewrap/releases), [README](https://github.com/containers/bubblewrap/blob/main/README.md), [Ubuntu packages](https://packages.ubuntu.com/search?keywords=bubblewrap&searchon=names&exact=1), [Codex's Linux sandbox](https://raw.githubusercontent.com/openai/codex/main/codex-rs/linux-sandbox/README.md).
- gVisor: [releases](https://github.com/google/gvisor/releases), [rootless](https://gvisor.dev/docs/user_guide/rootless/), [networking](https://gvisor.dev/docs/user_guide/networking/).
- [Podman's network options](https://raw.githubusercontent.com/containers/podman/main/docs/source/markdown/options/network.md), [nsjail](https://github.com/google/nsjail), [Landlock](https://docs.kernel.org/userspace-api/landlock.html), [landrun](https://github.com/Zouuup/landrun), [systemd](https://github.com/systemd/systemd/releases).

Ubuntu 23.10 and later let a program make a user namespace only where AppArmor allows it (`kernel.apparmor_restrict_unprivileged_userns`, on by default from 24.04), and bubblewrap fails without one ([the Ubuntu discussion](https://discourse.ubuntu.com/t/understanding-apparmor-user-namespace-restriction/58007)). A Lima cell made with `--bubblewrap` loads a profile that allows it for `/usr/bin/bwrap` alone; on a Linux machine, `adytum doctor` says when the restriction is on and what to do.

## Windows

### VM tier

| Rank | Tool | Licence | Why |
|---|---|---|---|
| 1 | WSL 2 | MIT | On every Windows 10 and 11 machine. Every distro runs in one Hyper-V VM on one kernel and one network namespace, and by default reaches the host's drives, programs, loopback and LAN, so the wall is a guard and a sandbox Adytum puts inside the distro. `wsl --import` and `--unregister` make and remove a distro without an administrator. |
| 2 | Hyper-V | closed | A VM of its own per cell, but managing VMs needs the Hyper-V Administrators group, and commands reach a guest through PowerShell Direct with a guest credential. |
| 3 | Windows Sandbox | closed | One sandbox at a time, files only through shared folders. |

- WSL: [repository](https://github.com/microsoft/WSL), [`wsl.conf`](https://learn.microsoft.com/windows/wsl/wsl-config), [basic commands](https://learn.microsoft.com/windows/wsl/basic-commands), [networking](https://learn.microsoft.com/windows/wsl/networking), [the Ubuntu 24.04 WSL image](https://releases.ubuntu.com/noble/).

### Process tier

Adytum has none on Windows.

## Why these

Each OS gets a VM tier and a process tier (on a Mac, inside a Lima cell), because they answer different needs: a VM cell can have a network and keeps a flaw in the guest's kernel away from the host, and a process cell costs nothing to make and suits work with no network. microsandbox is the second VM backend because it alone closes the host and the LAN by default without a daemon, root or a guard in the guest, and does it the same way on both systems; Lima stays for full VMs, desktops and containers. Firecracker is the third because it is the smallest and most used microVM monitor, with a jailer meant for running untrusted guests; it needs root, KVM and an exec path of Adytum's, so it runs in a Lima cell. bubblewrap is the best kept and most used on Linux, needs no daemon or root, and is what the two biggest coding tools already trust. WSL is Windows' only open-source VM tool that makes, runs and removes a Linux guest without an administrator, and the one Windows machines already have.

## The microsandbox driver

How it works, from the 0.8.4 reference ([commands](https://github.com/superradcompany/microsandbox/blob/v0.8.4/docs/cli/sandbox-commands.mdx), [list source](https://github.com/superradcompany/microsandbox/blob/v0.8.4/crates/cli/lib/commands/list.rs)):

- A home of Adytum's: `MSB_HOME=<ADYTUM_HOME>/microsandbox`, so its listing never shows another tool's sandboxes, as `LIMA_HOME` does for Lima. `MSB_LIBKRUNFW_PATH` names the libkrunfw found beside `msb` or in the `lib` folder above it.
- Create: `msb create --name <cell> --label adytum=1 --label adytum.wall=<wall> --label adytum.cell=<id> --user 1000:1000 --cpus N --memory <MiB>M <image@digest>` boots the sandbox, so the driver stops it after. A sealed cell adds `--no-net`; an open one `--net public --net-rule deny@168.63.129.16,deny@192.0.0.0/24`, the default less two metadata addresses it counts as public. Ports, mounts, named networks and clones are refused.
- Exec: `msb exec --no-tty --user 1000:1000 <cell> -- <argv>` (`0:0` for root), `--no-stdin` without input, `--stream` for a stream and for copies. `msb exec` would start a stopped sandbox for the command, so the driver refuses a command in a cell that is not running.
- List: `msb ls --format json --label adytum=1` gives name and status, with no labels, so the driver proves one cell's id with `msb ls --label adytum.cell=<id>` before `msb rm --force`.
- Clone: refused. `msb fork` needs a running source, and a stopped copy needs a snapshot (`msb snap`).
- In a Lima cell made with `--microsandbox` and `--nested-virtualization`, the boot script installs the pinned Linux release (`microsandbox-linux-<arch>.tar.gz`, checked by sha256 before it is unpacked) and the driver runs `msb` there as root, with its home in `/var/lib/adytum/microsandbox`.
- Live tests (`backends.rs`), passing on desk with msb 0.8.4, on macOS and on Linux 6.8 under KVM in a Lima cell: commands as uid 1000 that cannot write `/etc`, root only with `--root`, no host listener on the loopback or LAN address reached through `127.0.0.1`, `host.microsandbox.internal` or the gateway, the internet open unless sealed (a real answer from 1.1.1.1 and a name that resolves; a sealed cell gets neither), copies byte for byte, stdin and exit codes through, and nothing left in `MSB_HOME` after remove; on Linux, the same inside a Lima cell, with the VM's own service unreached too.

## The Firecracker driver

How it works, from the 1.18.0 [getting-started guide](https://raw.githubusercontent.com/firecracker-microvm/firecracker/v1.18.0/docs/getting-started.md), [jailer](https://github.com/firecracker-microvm/firecracker/blob/v1.18.0/docs/jailer.md), [vsock](https://github.com/firecracker-microvm/firecracker/blob/v1.18.0/docs/vsock.md) and [production host setup](https://github.com/firecracker-microvm/firecracker/blob/v1.18.0/docs/prod-host-setup.md) docs:

- Pins: the release archive `firecracker-v1.18.0-<arch>.tgz` (the sha256 GitHub publishes), and the kernel `vmlinux-6.1.188` and root file system `ubuntu-24.04.squashfs` from the CI artifacts `firecracker-ci/20261125-454a9e84e707-0`, the newest when this was written, as the getting-started guide picks them. All three are in `pins.json` for aarch64 and x86_64.
- Create: a folder in the Lima cell with the ledger's id, a copy of the built root file system grown to the cell's disk, and a configuration with the cell's CPUs and memory, a vsock device, and for an open cell a network card on `tap0`.
- Start: a network namespace, the jail with the disk linked in, then `systemd-run --unit adytum-firecracker-<name> -p Type=forking` around `jailer --uid 64000 --gid 64000 --netns ... --new-pid-ns -- --config-file /config.json --no-api`, and a wait until the agent answers.
- Exec: a relay in the Lima cell writes `CONNECT 52` to the jail's `v.sock`, as Firecracker's hybrid vsock asks, then carries one framed request and its streams.
- Stop: `systemctl poweroff` in the guest through the agent, which ends Firecracker; the unit is stopped if it lasts past 60 seconds.
- List: the folders' `id` files and the units that run.
- Live test (`backends.rs`), passing on desk in a Lima cell on macOS 26 with nested virtualization: see [the design](design.md#how-it-is-checked).

## The WSL driver

How it works, from WSL's [basic commands](https://learn.microsoft.com/windows/wsl/basic-commands) and [`wsl.conf`](https://learn.microsoft.com/windows/wsl/wsl-config) references:

- Pins: Ubuntu 24.04.5's `ubuntu-24.04.5-wsl-amd64.wsl` and three nftables `.deb` files from Ubuntu's archive, in `pins.json` for x86_64, downloaded with `curl.exe` over https only and checked by sha256.
- Create: `wsl --import <name> <folder> <rootfs> --version 2`, then as root: the packages, the `cell` user, `/etc/wsl.conf` and the way in, `/usr/local/lib/adytum/run`; then `wsl --terminate`, so `wsl.conf` applies at the first start.
- Start: a keeper, `wsl.exe --distribution <name> --user root --exec /bin/sleep infinity`, started through PowerShell's `Start-Process` so it holds no handle of Adytum's, then `run --check`, which loads the guard and waits for systemd.
- Exec: `wsl.exe --distribution <name> --user root --cd / --exec /usr/local/lib/adytum/run -e NAME=VALUE -t SECONDS -- <argv>`, which runs the command with `systemd-run` as the cell's uid; with `--root`, `/usr/bin/env -i` and the variables named.
- Stop: `wsl --terminate`. List: `wsl --list --verbose`, kept to the distros whose folder holds an id and a disk. Remove: `wsl --unregister` when the folder's id is the ledger's, then the folder.
- Live test (`wsl.rs`), passing on tower with WSL 2.0.14 (kernel 5.15.133.1) in NAT mode: see [the design](design.md#how-it-is-checked).
