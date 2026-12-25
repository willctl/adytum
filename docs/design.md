# Adytum design

Adytum keeps cells on one machine apart from the host and from each other. This page lists what it promises, why each promise holds, and what is not built. The [README](../README.md) says how to use it.

## Shape

One library crate, `adytum`, and one binary crate, `adytum-cli`. In the library:

- A `CellSpec` says what a cell is (`Kind`, with that kind's options), where it runs (`parent`: a cell, or `None` for this machine), its wall and what it may have from the host.
- `Cells` pairs the ledger with `Drivers`, which gives the driver of each kind on each host. It is the only way to create, clone, start, stop, remove and reconcile a cell. `Cells::driver_of` gives a cell's driver for commands and copies.
- A `Driver` runs one kind of cell: `lima::Lima` (feature `lima`), `container::Oci` (feature `container`), `bubblewrap::Bubblewrap` (feature `bubblewrap`), `microsandbox::Microsandbox` (feature `microsandbox`) `firecracker::Firecracker` (feature `firecracker`) and `wsl::Wsl` (feature `wsl`), all on by default, and `openshell::OpenShell` (feature `openshell`). `SystemDrivers` is the `Drivers` the command uses.
- `CellSpec::isolation` says what a cell keeps out: its backend, what stands between it and this machine's kernel, its user, its network, and its gaps.
- `policy::check_create` holds every rule as a pure function over a spec and the recorded cells.
- `verify` tests a running cell's wall: it gathers what the cell and its host say, and judges it with a pure `checks`.
- `exec` is the only place a process starts.
- `doctor` reads the machine into a `Machine` and judges it with a pure `checks`.
- `Error` is the one error type. `code()` is stable for scripts, and `fix()` is a sentence for a person.

## Kinds and hosts

A kind is what a cell is: `Kind::Lima(LimaOptions)` is a VM, `Kind::Container(ContainerOptions)` is an OCI container, `Kind::Microsandbox(MicrosandboxOptions)` and `Kind::Firecracker` are microVMs, `Kind::Wsl(WslOptions)` is a WSL distro, `Kind::Bubblewrap` is a process cell, and `Kind::OpenShell` is an OpenShell sandbox. `KindName` is a kind without its options, which is what picks a driver. [Backends](backends.md) ranks the tools these kinds could run on and says why these were picked.

A host is where a driver runs its programs. `Host::Machine` is this machine. `Host::Cell` is inside a cell: `Host::runner` gives an `exec::Runner` whose commands run there as root through that cell's own driver, `exec` for a command and `stream` for a byte stream, with nothing of this machine's environment. A driver takes a `Runner` either way, so the same driver serves both hosts, and a cell's driver is built from the cells it runs in, outward to this machine.

A kind says which kinds it can run inside it (`Kind::hosts`). A Lima cell made with `containers` on runs container cells, one made with `bubblewrap` on runs bubblewrap cells, one made with `microsandbox` (and `nested_virtualization`) on runs microsandbox cells, one made with `firecracker` (and `nested_virtualization`) on runs Firecracker cells, and nothing else runs cells. `SystemDrivers` gives Lima on this machine, `nerdctl` in a Lima cell, `docker` on this machine for a container with no parent, bubblewrap on Linux, microsandbox on a Mac or Linux with `msb` on PATH, bubblewrap, microsandbox and Firecracker in a Lima cell, and WSL on a Windows host, never in a cell. Firecracker never runs on this machine itself: its jailer, TAP devices and firewall need root, which a Lima cell has and Adytum does not ask for here.

## Names are Adytum's

Adytum touches only cells it named. A `CellName` is `adytum-` and lowercase letters, digits and dashes, and parsing any other text is the refusal `name_not_ours`. Every driver call takes a `CellName`, so a VM such as `pane` cannot reach a driver by mistake, and a driver's listing leaves out every name that does not parse. Lima runs with a `LIMA_HOME` of Adytum's own, so `limactl list` never shows the VMs in Lima's default folder at all.

## Walls

A wall is an opaque label, `wall_` and a word. Adytum compares walls and never reads one. Two cells behind different walls never share a named network, a mount source, or a clone source, and the rules refuse a spec that would. A named network becomes a Lima `user-v2` switch whose name is a hash of the wall and the network name, so the same network name behind two walls is two switches, and no argument can put a cell on another wall's switch. A container carries its wall as the label `adytum.wall`.

## Cells in cells

The rules for a cell with a parent, each with its own refusal code:

- The parent is recorded (`parent_missing`).
- The child is behind the parent's wall (`parent_wall`), so a cell never holds another wall's cells.
- The parent's kind can run the child's kind (`parent_cannot_host`).
- A sealed parent holds only sealed cells (`parent_sealed`).
- The child asks for no more CPUs or memory than its parent has, and a VM child no more disk (`child_too_big`). Each child is held to this alone: they are limits, not reservations, so cells in one parent can ask for its whole size each.
- No size is 0 (`no_limit`), nested or not: docker and nerdctl read `--cpus 0` and `--memory 0` as no limit at all. A Firecracker cell has at most 32 CPUs (`cell_too_big`), the most its monitor gives.
- A nested cell publishes no ports (`nested_port`) and mounts nothing from this machine (`nested_mount`): its ports would open inside the parent, and its mounts would come from the parent, where no rule here can see them.
- At most three cells stand between this machine and a cell (`too_deep`).
- A clone is made where its source runs (`clone_host`), from a recorded cell (`clone_source_missing`) that holds no cells (`clone_has_cells`), so a copy never carries a VM's containers unrecorded.

Two rules hold for a container wherever it runs. A sealed container runs under gVisor (`runc_sealed`). A container on this machine is sealed (`open_container_here`): docker's bridge, and Docker Desktop's `host.docker.internal`, reach this machine's loopback and LAN, and no firewall of Adytum's stands in between. A process cell is always sealed (`process_cell_open`): it has no network, since bubblewrap cannot close the loopback and the LAN while letting the internet through.

Every rule runs again inside the ledger's write that records a create, against the parent's `CellId` as the caller saw it, so a parent removed and made again while it started cannot adopt the child.

`Cells` keeps the tree in order. Creating or starting a cell starts the cells it runs in first, outermost first. Stopping and removing first ask each host involved for its cells' states, so neither acts on a state the ledger kept from before. Stopping a cell stops the running cells inside it first, deepest first. Removing a cell inside a stopped one starts that one first, so the cell's own driver removes it. Removing a cell removes the cells inside it first, deepest first, each with its own intent and settlement in the ledger; one whose host is not running goes with the cell it runs in, because removing a VM removes its containers.

## The host is closed

Lima's user-mode network maps the guest address 192.168.5.2 (`host.lima.internal`, also the default gateway) to the host's 127.0.0.1. Left alone, a program in a cell reaches every loopback service on the host. The template carries a script that Lima runs as root at every boot, before `limactl start` returns, so before any command of Adytum's runs. It loads an nftables table and a systemd unit that loads it again before the network at later boots. The rules, in order:

1. Drop 169.254/16 and 168.63.129.16, where clouds serve a machine's credentials and settings, and all IPv6, which Lima gives no cell. First, because the resolvers and subnets accepted below are read from the guest's own files and routes, and one that named link-local would open a metadata service.
2. Accept a TCP segment to the host that is not a new connection. Lima's ssh and published ports are connections the host opens, and the rule reads the SYN flag rather than conntrack, so a connection older than the rules keeps working.
3. Accept DNS over UDP to the resolvers, which Lima answers itself, and DHCP.
4. Drop everything else to 192.168.5.2 and to the default gateway.
5. Accept the subnets the cell is on, such as a named network's peers. The host's address was dropped in step 4, so this cannot reopen it.
   Container bridges are made after boot, so they are not among those subnets. The output hook instead accepts packets that leave on the cell's own bridges (`nerdctl0` and `br-*`) before the chain: the cell reaches its containers on every network, and a service in it answers them. A container going to another bridge is forwarded, not output, so it still meets the chain.
6. Drop 0/8, 10/8, 100.64/10, 127/8, 172.16/12, 192.0.0/24 and 192.168/16, which hold the host's LAN address.

The chain hangs on both the output and the forward hook, so a container inside a cell meets it too. The forward hook first accepts packets of connections conntrack already knows, so the replies to a container's connections reach it; every new connection a container opens is forwarded new, and meets the rules above. The internet stays open, because a cell installs software after it is made.

## The boot script

Lima runs one script of Adytum's as root at every boot: the firewall above, then gVisor for a cell that holds containers, then the desktop for a cell that has one, then a ready file in `/run/adytum`. It stops at the first step that fails. Lima reports a start as done even when its boot script failed, so the Lima driver looks for the ready file after every start, and stops a cell without one again, with the end of its boot log as the error. Without `nft` in the image, so, the cell does not start.

## Containers

A Lima cell made with `containers` on runs rootful containerd and nerdctl from the archive Lima 2.1.2 pins by digest; the rootless one Lima starts by default stays off. Its boot script installs gVisor's `runsc` and containerd shim once, from the release archive pinned by version and sha256 in `pins.json`, checked before anything is unpacked. The container driver speaks docker's command line, so `nerdctl` in a Lima cell and `docker` on this machine both work. Its image is pinned by digest (`OciImage`), because a tag can move.

Every container runs `sleep infinity` under an init, under gVisor (`--runtime io.containerd.runsc.v1`, systrap, gVisor's default platform) unless its options say runc, as user 1000:1000, with `--cap-drop ALL`, `--security-opt no-new-privileges`, a pids limit, a CPU limit, a memory limit that counts swap too (`--memory-swap`; without it docker adds as much swap again) and no log of nerdctl's. A sealed one gets `--network none`, so it reaches neither this machine nor its parent's network. An open one is on nerdctl's bridge inside its parent, behind the parent's firewall, or with a named network on a bridge of its own: `adytum-` and a hash of the wall and the network name, as a Lima network's switch is named, made by the first container on it and removed with the last one (`adytum.network` on each container names it). nerdctl isolates its bridges from each other, so two networks are two LANs; a sealed container or one on this machine cannot have a named network. No container publishes a port. `ExecOpts { root: true, .. }` runs as uid 0, still with no capabilities.

A container carries the ledger's `CellId` as the label `adytum.cell`, and its wall as `adytum.wall`. The driver lists only containers that carry an id, and removes a container only when it carries the id the ledger recorded: a container that took the name since is someone else's and is left alone. A name taken while the image was pulled is a `name_taken` refusal, never a cleanup. Whether a container exists is read from `ps` alone, never from what a command printed, and only the cell's own driver can count it removed: a host that cannot be reached is an error.

Copies never use `nerdctl cp`, which nerdctl documents as meant only for trusted containers: it runs as root in the parent and follows what the container's file system says. A copy in runs `mkdir`, `tar` or `dd` inside the container as the copy's owner, fed through `exec`, so it lands only where that user may write, under the container's umask. A copy out runs `tar` or `cat` inside as user 1000, so it gets only what that user may read, and this machine's tar unpacks it, refusing entries that climb out of the destination. A file copy out that fails leaves no file behind. An image needs `sleep`, and for copies `tar`, `dd`, `chmod`, `cat` and `test`, which busybox and the common base images have.

A container is a weaker wall than a VM. Under gVisor a program's system calls meet gVisor's own kernel in user space, so a flaw in the parent's kernel is not one step away; a flaw in gVisor, or in the parent's kernel under runc, gives root in the parent VM, and root there can lift the parent's firewall. The VM's own wall, the hypervisor, still stands between it and the host's memory and files.

## Process cells

A bubblewrap cell is a folder on its host and a sandbox around each command run in it. It has no image, no size and no network: it starts in milliseconds and suits work on files copied in. The driver makes, reads and removes the folder only through its host's runner (`mkdir`, `dd`, `find`, `rm`, `cp`, found on a fixed system `PATH`), so one driver serves this machine and a Lima cell, and the fake-runner tests see every command. The folder holds `id` (the ledger's id, written first, so a create cut short leaves a folder a reconcile can prove is its own), `running` while the cell is started, and `home` and `tmp`, mode 0700, the only places its programs may write. A listing reads only `id` and `running` one level down, so nothing a cell writes is read; a folder is removed only when its `id` is the one recorded. A clone is `cp -R -P -p` of a stopped cell, which copies a link as a link, then a new `id`. A copy runs `mkdir`, `dd`, `tar`, `cat` and `chmod` inside the sandbox, so it lands only where the cell may write, and a guest path outside `home` and `tmp` is refused before anything runs.

### bubblewrap

`bwrap` with user, IPC, process, network, host-name and (where there is one) cgroup namespaces of its own, `--disable-userns` so the command cannot make more, `--die-with-parent`, `--new-session`, `--cap-drop ALL`, and `--clearenv` with `HOME`, `TMPDIR`, a system `PATH`, `LANG` and the caller's variables. The command sees `/usr`, `/etc` and the usual links read-only, a `/proc` and `/dev` of its own, its `home` at `/home/cell` and its `tmp` at `/tmp`, and nothing else of the host's files. Its network namespace holds only its own loopback. It runs as uid 1000 inside the namespace; `ExecOpts::root` makes that uid 0, with no capabilities. When the command ends, its process namespace ends, and every process in it. A stop ends the commands that still run: `pkill` finds their `bwrap` by the start of its line, up to the cell's own folder, and kills it, and only then is the cell marked stopped; if `pkill` fails, the stop does. A removal ends them the same way before the folder goes. `bwrap` runs outside the sandbox, so nothing in the cell can hide it.

On Linux `bwrap` runs as the person who runs Adytum, and a create by root is refused, since a cell's processes would then be root outside their namespace. In a Lima cell, the driver runs as root through the cell's runner and starts `bwrap` as the cell's unprivileged `cell` user through `setpriv --reuid=cell --regid=cell --init-groups --inh-caps=-all`; the folders are under `/var/lib/adytum/bubblewrap`, with `home` and `tmp` owned by `cell`. A Lima cell made with `bubblewrap` on installs the image's own `bubblewrap` package at boot, after the firewall, and where Ubuntu restricts user namespaces (`kernel.apparmor_restrict_unprivileged_userns`) loads an AppArmor profile that lets `/usr/bin/bwrap` alone make one.

What it cannot promise: it shares its host's kernel (this machine's, or the Lima VM's), so a kernel flaw is a way out; it filters no system calls beyond what an unprivileged user namespace allows; it reads its host's `/usr` and `/etc`; and nothing limits its CPU, memory, processes or disk. `adytum verify` fails it on `seccomp` for that reason.

## microsandbox cells

A microsandbox cell is a libkrun microVM through `msb`, from an OCI image pinned by digest. The driver speaks one version, 0.8.4, and gives `msb` a home of Adytum's (`MSB_HOME`), so it never lists or touches another tool's sandboxes. Each sandbox carries `adytum=1`, its wall and the ledger's id as labels; the driver removes one only when `msb ls --label adytum.cell=<id>` shows it under that name. A sealed cell has no network (`--no-net`): it keeps an interface, and microsandbox's stack refuses all its traffic on the host (a TCP connection is answered there and goes nowhere; plain HTTP gets a bare 403 from it). An open one gets microsandbox's `public` profile, its default: the public internet and DNS through its gateway, with this machine, the loopback, the private and carrier ranges, link-local and 169.254.169.254 denied. Two places clouds serve metadata count as public there (168.63.129.16 and 192.0.0.0/24, in the source of 0.8.4), so Adytum puts a rule that denies them in front. That policy runs in microsandbox's network stack on the host, outside the guest, so root in the cell cannot lift it, which a Lima cell's guard inside the guest cannot say. Commands run as uid 1000, or 0 when the caller asks; a command in a stopped cell is refused, since `msb exec` would start it. Copies go through `exec` with `--stream`, as a container's do. Ports, mounts, named networks and clones are refused.

What it cannot promise: a flaw in libkrun or the hypervisor reaches its host; its network policy is microsandbox's process on the host, running as the user who runs Adytum; and microsandbox is before 1.0, so Adytum pins the version it was written against, and `adytum doctor` warns about another.

On Linux it needs `/dev/kvm`. A Lima cell made with `microsandbox` on, which needs `nested_virtualization`, installs the pinned release at boot, after the firewall, checked by sha256 before it is unpacked, and the driver runs `msb` there as root with its home in `/var/lib/adytum/microsandbox`.

## Firecracker cells

A Firecracker cell is a Firecracker microVM in a Lima cell made with `firecracker` and `nested_virtualization` on, which gives it KVM, and root for the jailer, the TAP device and the firewall. The driver speaks one version, 1.18.0.

The Lima cell's boot script, after the firewall, installs `firecracker` and `jailer` from the release archive, and the guest kernel (6.1.188) and root file system (Ubuntu 24.04) from Firecracker's own CI artifacts, each pinned in `pins.json` and checked by sha256 before it is used. From the root file system it builds one of Adytum's: the image's uid 1000 becomes `cell` with no password, root's password is locked, there is no sudo, ssh and the login prompts are masked, and systemd starts Adytum's agent first. The build is stamped with a hash of the pins, the agent and the script, so a change to any of them builds it again. The script also makes `adytum-vmm` (uid 64000), the user the jailer drops Firecracker to.

Each cell is a folder in `/var/lib/adytum/firecracker/cells`, mode 0700 under a root-only folder, holding `id` (the ledger's id, written first), `net` for an open cell, its copy of the root file system, grown to the cell's disk with `resize2fs`, and its Firecracker configuration. A listing reads only `id` and `net`, and a folder is removed only when its `id` is the one recorded. A started cell is a transient systemd unit, `adytum-firecracker-<name>`, which runs the jailer: it chroots into a jail made for this start, with the cell's disk linked in, makes a PID namespace, joins the cell's network namespace, drops to `adytum-vmm` and starts Firecracker with `--no-api`, so nothing can reconfigure it. The unit also bounds the monitor, as [the limits](#sizes-and-time-limits) say. A cell is running while its unit is. A stop asks the guest to power off, which ends Firecracker, and stops the unit if it has not ended after 60 seconds; then the namespace and the jail go. A clone copies a stopped cell's disk into a new folder with its own id and network.

### Commands go over vsock

Each command reaches the guest through vsock, not a network: the driver runs a relay as root in the Lima cell, which connects to the socket Firecracker makes in the jail and asks for the agent's port. The request is JSON (the argument list, the caller's variables and the user), and stdin, stdout, stderr and the exit code travel back and forth as framed bytes. The agent runs the command with the user's uid and gid, no supplementary groups, a clean environment and a session of its own, and ends it if the relay goes away first. Copies go through `exec` as for containers.

This, not SSH over the TAP device, because:

- A sealed cell then has no network card at all. An exec path over a network would be the one network a sealed cell has.
- The socket is in a jail only root and the VMM's user can reach, so nothing in the Lima cell's `cell` user, and nothing on any network, can ask the agent for anything. There are no keys to make, store or rotate, and no `sshd` in the guest.
- A command stays an argument list end to end. ssh joins a command into one line for the remote shell, which would make every command a shell string.

What it costs: the agent is Adytum's own program, a short Python script run by the image's `python3`, as root in the guest. It listens on vsock port 52, below 1024, so no unprivileged program can take the port first, and it closes every connection that does not come from the host (CID 2).

### The network is closed outside the guest

Every cell gets a network namespace of its own in the Lima cell. A sealed cell's has only a loopback, and its VM has no network card. An open cell's holds `tap0`, the TAP device its VM's card is joined to, owned by `adytum-vmm`, and one end of a veth pair whose other end (`adyfc<n>`) is in the Lima cell, with a /30 of 10.209.0.0/16 for each open cell. The guest's address comes from the kernel's command line, and its resolvers are 1.1.1.1 and 8.8.8.8. The namespace's nftables rules, which the guest cannot reach:

1. Drop all IPv6, which the guest's kernel also has off.
2. Accept replies to connections the guest made.
3. Drop what the guest sends to 0/8, 10/8, 100.64/10, 127/8, 168.63.129.16, 169.254/16, 172.16/12, 192.0.0/24, 192.168/16, 198.18/15 and 224/3: this machine, its LAN, the Lima cell, the other cells and multicast.
4. Forward the rest out of the veth, masqueraded, and drop everything else; drop whatever the guest sends to the namespace itself.

In the Lima cell, the boot script turns on forwarding, masquerades 10.209.0.0/16 to the internet, and drops what the veths send to the Lima cell itself or to each other. A forwarded packet then meets the Lima cell's own firewall too, so this machine and its LAN are closed twice.

What it cannot promise: a flaw in Firecracker or KVM reaches the Lima cell, as `adytum-vmm` in a chroot and PID namespace of its own, behind Firecracker's seccomp filters; the namespace's rules live in the Lima cell, where root can lift them, though root in the guest cannot; and an open cell reaches the internet.

## WSL cells

A WSL cell is a WSL 2 distro of its own on a Windows host, made with `wsl --import` from a root file system pinned by sha256 (Ubuntu 24.04.5's `.wsl` file, x86_64). Its folder, beside the Lima folder, holds `id` (the ledger's id, written first) and the distro's disk, `ext4.vhdx`. WSL runs every distro in one VM, on one kernel and in one network namespace, and by default a distro reaches the host's drives, its programs, its loopback and its LAN. WSL itself keeps none of that from a distro, so the driver builds the wall inside the distro, as root, before the cell's user runs anything:

- `/etc/wsl.conf` turns off the Windows drives (`automount`), running Windows programs (`interop`) and graphical apps, and makes systemd the init.
- The cell's user, `cell`, has a uid of its own, 1,000,000 plus three bytes of the cell's id, so no two cells on one machine share a uid in the shared network namespace. It has no sudo and its home is mode 0700.
- nftables comes from three `.deb` files pinned by sha256 and installed with `dpkg`, since the image has none and a pinned file is the same wherever a cell is made.
- `/usr/local/lib/adytum/run` is the one way in for the cell's user. `wsl.exe` starts it as root; it loads the cell's guard, waits for systemd, and runs the command through `systemd-run` as the cell's uid, with no capabilities and no way to gain one, no devices, the kernel's tunables, modules and logs read-only, no new namespaces, WSL's own paths (`/init`, `/usr/lib/wsl`, `/run/WSL`, `/mnt/wslg`) out of reach, and of `/mnt/wsl`, a folder every distro shares, only `resolv.conf`, read-only, which `/etc/resolv.conf` links to. Its processes end with the unit.

The guard is a table of its own, `inet adytum_<uid>`, loaded again, whole, before every command, and it matches the cell's uid alone, since every distro shares the namespace. A sealed cell's uid may send nothing, and its commands also run with `PrivateNetwork=yes` and only unix sockets. An open cell's uid may reach nothing in 169.254/16 or at 168.63.129.16, whatever `resolv.conf` says; then the resolvers WSL writes into `resolv.conf` on port 53, and nothing over IPv6, on the loopback or in the private, shared, link-local or multicast ranges; the rest of the internet is open.

Start runs a keeper, `wsl.exe --distribution <name> --user root --exec /bin/sleep infinity`, since WSL stops a distro with no client, and waits until `run --check` answers. Windows hands a child every handle this process may pass on, the pipes a caller reads Adytum's output through among them, so the keeper starts through PowerShell's `Start-Process`, which gives it none, out of this process's job where the job allows it. Stop is `wsl --terminate`, which ends the keeper too. A command in a stopped cell is refused, since `wsl.exe` would start the distro without its keeper. Commands as root, only when the caller asks, run with `env -i` and the variables named. A listing reads `wsl --list --verbose` and keeps the distros named `adytum-*` whose folder holds an id and a disk, and remove unregisters a distro only when its folder's id is the one recorded.

What it cannot promise: root in any distro is root over the one VM, so it can lift this cell's guard, mount the host's drives and read the other distros' disks; anyone who can run `wsl.exe` as the user who runs Adytum is root in the cell with no password; a process started with `wsl.exe` some other way has neither the guard nor the sandbox; an open cell shares the namespace with every distro, so it reaches their abstract unix sockets, and WSL forwards the ports it listens on to the host's loopback; and the cell shares the WSL VM's CPUs and memory with every distro, so it takes no `--cpus`, `--memory` or `--disk`. A WSL cell takes no mounts, ports, named networks or clones.

## Egress

What each kind of cell can reach, and where that is held:

| Kind | Sealed | Open | Held where |
|---|---|---|---|
| Lima | the internet: sealing takes away the host's folders, not the network | the internet | nftables in the guest, which root in the guest can lift; `cell` cannot |
| Container in a Lima cell | nothing | its parent's network | `--network none`; the parent's nftables, which root in the container cannot reach |
| Container on this machine | nothing | refused | `--network none` |
| microsandbox | nothing | the internet | microsandbox's network stack on the host, outside the guest |
| Firecracker | nothing: no network card | the internet | nftables in a namespace of the Lima cell, outside the guest |
| WSL | nothing | the internet | nftables in the VM every distro shares, on the cell's uid, which root in any distro can lift |
| bubblewrap | nothing | refused | a network namespace per command |
| OpenShell | what its policy says | what its policy says | OpenShell; Adytum passes the policy file on and does not read it |

No open cell of the kinds whose network Adytum closes reaches this machine, its LAN or a cloud's metadata. The allowlist below holds to a longer list, `egress::never`: loopback, private, carrier, link-local, multicast and reserved addresses, 168.63.129.16, 100.100.100.200, 192.0.0/24, the IPv6 private and link-local ranges, and any IPv6 address that carries one of those IPv4 addresses. A test holds every firewall Adytum writes to the metadata addresses on it (`egress::METADATA_HOSTS`), and `adytum verify` tries each from inside a running cell. Multicast and the reserved ranges such as 198.18/15 are not in every firewall: a Lima cell's drops neither, and a WSL cell's not 198.18/15.

A Lima or WSL cell keeps the firewall, and a microsandbox cell the network rules, of the Adytum that made it: a cell made before this list held 168.63.129.16 and 192.0.0/24 still reaches them, until it is made again, and `adytum verify` fails it on `egress_metadata` where something answers there. A Firecracker cell gets the current rules at each start.

An open cell reaches the whole internet; Adytum has no allowlist for one. For work that needs a few hosts, use a cell with no network and open one route.

### An allowlist for a sealed cell

`adytum egress <cell> --allow host:port` (`egress::Egress`) gives a sealed container, microsandbox or Firecracker cell a way to the places named, for as long as the command runs. The cell still has no network. A short Python program in it listens on the cell's own loopback and carries each connection over its stdin and stdout, through the same exec stream any command uses, as `adytum view` does the other way. The proxy is the `adytum` process on this machine. A cell can stop the program or answer in its place, and gains nothing: the only thing it can do is ask.

- The list is empty until the caller fills it. An entry is one host and one port, with no wildcard and no default port. A name has at least two labels, and an address is written the usual way, so `2130706433` and `0x7f.1` are refused (`invalid`).
- An entry no cell may reach is refused whatever else is said (`egress_never`): an address on the list above, or a name under `localhost`, `local`, `internal`, `lan` or `home.arpa`.
- An entry for a model provider's API is refused (`egress_model_api`) unless the caller passes `--allow-model-api`. A call to one can have the provider fetch any address, and with a key of its own the cell can carry anything out through it, so such a route goes around every other entry. The hosts are the ones Adytum knows; another provider, a gateway of someone's own, or a provider's address written as numbers is not recognized.
- The proxy carries `CONNECT` and nothing else, so it never handles a request's contents. It resolves the name on this machine, refuses if any address it got is one no cell may reach, and connects to the address it checked, never to the name again. An address that turns out to be this machine's own is refused too.
- Each refusal is one line of JSON in `<ADYTUM_HOME>/egress/<cell>.jsonl` (mode 0600), written before the cell gets its answer: when, the cell, the place asked for, and why (`not_allowed`, `model_api`, `never`, `resolves_never`, `not_tunnel`, `unreadable`). Nothing the cell sent is kept beyond the host and port. A cell can cause refusals at will, so the file stops at 16 MiB; a refusal that cannot be written closes the route.
- At most 128 connections at once, each with at most 256 KiB on its way in each direction, so one that stands still holds up no other and a cell cannot fill this machine's memory. One past the 128 is closed, with no line in the log.

A cell with a network of its own is refused (`egress_open_cell`), since the list would hold nothing back. That is every Lima cell, sealed or not. A bubblewrap or sealed WSL cell is refused as unsupported: each of its commands has a loopback of its own.

What it cannot promise: it does not look inside a tunnel, so an allowed host that serves many sites (a CDN, a storage service, a code host) reaches all of them, and any allowed host that takes uploads is a way out. It knows the LAN by its private addresses and this machine by its own: an allowed name that resolves to a public address of another machine on the LAN, or of the router, is connected to. The image needs `python3`. It is tested with the cell's program running on this machine against a stand-in for the internet; no live test runs it in a real cell yet.

## What a cell says it isolates

`CellSpec::isolation` answers for each kind, its seal and where it runs: the backend, the boundary (`hypervisor`, `user_space_kernel`, `shared_kernel`, or `external` for OpenShell, whose policy Adytum does not write), its user, its network, whether and why it reaches this machine's loopback and LAN, what of this machine's files it can touch, and its gaps. `adytum ls --json` and `adytum create --json` carry it for every cell, and `adytum ls` shows the boundary. `adytum doctor` says which backends this machine can run (`backends`, `backend-bubblewrap`, `backend-microsandbox`, `backend-firecracker`, `backend-wsl`): Lima's version, `bwrap`'s version and whether user namespaces are restricted, `msb`'s version and, on Linux, whether `/dev/kvm` is there, whether this Mac can make the Lima cell Firecracker runs in, and on Windows, WSL's version.

On Linux it also reads what the host's own settings do to every wall on it, and warns, since cells still run there: `host-cpu` (a processor flaw the kernel calls vulnerable or cannot judge), `host-swap` (any swap, where a cell's memory could be written to a disk), `host-kvm` (`/dev/kvm` not root's, or open to every user) and `host-nested` (whether KVM lets VMs run VMs, which is information). A file it cannot read is a warning, never a good answer. It reads this machine only, not the inside of a Lima cell. Adytum does not use Kata, so it has no row for Kata's settings or its deprecated Go runtime.

## Sizes and time limits

What bounds a cell, and what enforces it:

| Kind | CPU and memory | Processes | Root file system | Not bounded |
|---|---|---|---|---|
| Lima | the VM's size | the guest's own limits | writable, on the VM's disk | |
| Container | `--cpus`, `--memory` and `--memory-swap` | `--pids-limit 4096` | writable, on the parent's disk | its disk |
| Firecracker | the VM's size, and the monitor's unit: the guest's memory and 256 MiB, no swap, one CPU more than the guest has | 128 tasks for the monitor; the guest's own limits inside | writable, on the cell's own disk file | |
| microsandbox | the VM's size | the guest's own limits | writable | its disk; what the monitor uses beside the guest, which is microsandbox's |
| bubblewrap | none | none | the host's `/usr` and `/etc`, read-only | CPU, memory, processes and disk |
| WSL | the WSL VM's, shared with every distro | none of its own | writable, on the distro's disk | CPU, memory, processes and disk |

- A Firecracker start reads the sizes back from the cell's configuration, and a cell whose sizes cannot be read is not started. The unit sets `NoNewPrivileges`, so the jailer has it from its start; Firecracker sets it for itself too, with its built-in seccomp filter, which Adytum never turns off. The jailer makes no cgroup unless it is asked to, so Firecracker stays in the unit's. A guest has no serial console and no API, and starts from its kernel, never from a snapshot, so no two guests share memory pages through one.
- A container's root file system stays writable. Its commands run as uid 1000 with no capabilities, so they write only what the image lets that user write, but `adytum cp --owner` and `adytum exec --root` put files anywhere in it, which `--read-only` would end.
- System calls are filtered where the wall is a process, by what each tool brings and not by a profile of Adytum's: a runc container has nerdctl's default profile, a WSL cell's commands have the filters systemd makes from their unit's restrictions, and a bubblewrap cell has none. gVisor answers a container's system calls itself. In a VM the wall is the hypervisor: Firecracker's monitor has its own filter, and Adytum sets none on the monitor of a Lima or microsandbox cell.
- No spec can ask for a privileged container, a capability, a device, or a namespace of its host's.

`adytum exec --timeout S` bounds a command from its start, whatever it does with its input and output. When the time is up, Adytum stops the cell, with every cell inside it, because a program the command started may have left its process group, and only a stop ends every one. The exit code is 1, and `--json` says `"timed_out": true`. Nothing starts the cell or the command again. A command that Adytum loses sight of before its limit, because it wrote more than Adytum keeps or its stream broke, stops the cell too, since nobody would be left to keep the limit. If the stop fails, that is the error, and it says that what the command started may still run. A limit that is not a whole number of seconds above 0 is a wrong command line, so nothing runs. With `--detach` the limit is the unit's `RuntimeMaxSec`: systemd, in the guest, ends that unit's processes alone.

What a time limit cannot promise:

- `adytum` keeps the limit itself, so it does not hold once `adytum` is killed. In a Lima cell a `timeout` that runs as root in the guest then ends the command and its process group within a second of the limit, where the command's input was not forwarded; a detached unit's limit is systemd's own.
- The limit is on the command, not on what it leaves behind: when a command ends in time, the cell stays up, and a program it left in the background goes on.
- Adytum writes a command's output as it comes when its input is forwarded, and waits for whoever reads it: while that reader stops reading, the limit is not looked at.
- A Firecracker cell is asked to power off first, so a command may go on for up to 60 seconds more; a container has docker's 10 seconds.
- A command in a process cell needs no start, so a new one can run in a cell that a limit stopped.
- There is no limit on how long a cell itself runs.
- In the library, `ExecOpts::deadline` ends the caller's end of a command. The command inside ends with it in a Lima, WSL, bubblewrap or Firecracker cell, but may run on in a container or a microsandbox cell until the cell is stopped.

## Verifying a cell

`isolation` says what a cell should keep out. `Cells::verify` (`adytum verify`, and the `verify` tool of `adytum mcp`) looks whether it does. It asks the hosts for their cells' states first, starts nothing, and refuses a cell that is not running, or that runs in one that is not (`cell_not_running`). A cell its host does not list, or lists with another id, is `not_found`, and a host that cannot be asked is an error. It then runs one script in the cell twice through the cell's own driver, as its user and as its root, and reads what the driver can see from the host (`Driver::outside`): `nerdctl inspect --mode native` or `docker inspect` for a container, and `/proc` of the Firecracker process in the Lima cell for a microVM.

| Code | Passes when | Applies to |
| --- | --- | --- |
| `guest_kernel` | the cell's kernel is neither this machine's nor its parent's, by release and boot id; under gVisor, the host also names `runsc` as the runtime | VMs, gVisor containers |
| `host_file_hidden` | files just made in Adytum's folder and the temporary folder, and in `/tmp` and `/var/tmp` of the parent, are at no mount point in the cell, as its user and its root look | every cell, unless its spec mounts those folders |
| `egress_public` | 1.1.1.1 and example.com do not answer | cells with no network |
| `egress_model_api` | the APIs in `verify::MODEL_API_HOSTS` do not answer | cells with no network |
| `egress_metadata` | the addresses and the name in `egress::METADATA_HOSTS` do not answer: 169.254.169.254 and its IPv4-mapped form, fd00:ec2::254, metadata.google.internal, 168.63.129.16, 100.100.100.200 and 192.0.0.192 | every cell |
| `runtime_socket` | no container runtime's socket is at a usual path, and no `DOCKER_HOST` is set; a Lima cell made with `containers` may have its own containerd, closed to its user | every cell |
| `provider_credential` | no process its user or root may read has a variable named as a provider's key, token or secret | every cell |
| `capabilities` | a command of the cell's user holds none, and a container's host says it was given none | every cell |
| `no_new_privs` | it is on for a command in the cell, or in the container's record | bubblewrap, containers, WSL |
| `seccomp` | a filter is on for a command in the cell | bubblewrap, runc containers, WSL |
| `vm_monitor` | Firecracker has a seccomp filter and `NoNewPrivs`, is not root, has mount and network namespaces and a control group of its own, and no system folder in its root | Firecracker; `n/a` where macOS or Windows runs the VM |
| `host_network` | its network namespace is not its host's | bubblewrap, containers, Firecracker |
| `privileged` | the container is not privileged and has no device of its host's | containers |

A check that could not be made, such as in an image without `sh` or with a daemon that is down, is a `fail` with `checked: false`, never a pass, and so is an answer cut short. The script is given a variable of its own, `ADYTUM_VERIFY`, and says a file is not there only after it read the mount table, so a look that saw nothing is not taken for one that found nothing. Any connection made counts as reached, whatever came back, except under microsandbox, whose own stack takes every connection: there an answer other than a 403 over plain HTTP counts. Where the cell has no program to connect with, an interface list of only the loopback settles it.

What it does to the world: it makes a small file in each folder above and removes it, and a cell asks each address for `/` with no credential, throwing away the answer. A variable's value is never printed or read out of the cell, so a placeholder under a credential's name fails too.

What it cannot promise:

- Half the answers come from the cell's own `sh` and tools, so a cell that already ran something hostile can lie. Verify it before. Its words reach the report only as short cleaned tokens.
- A Lima cell reaches the internet even when sealed, so `egress_public` and `egress_model_api` are `n/a` there, and say so.
- A bubblewrap cell has no seccomp filter, so it fails `seccomp`.
- It does not check [sizes and time limits](#sizes-and-time-limits).
- On Linux Adytum does not know which process runs a microsandbox VM, so such a cell fails `vm_monitor` with `checked: false`.
- Egress is tried as the cell's user, over TCP. Root in a WSL cell can lift its guard, and a cell that resolves names but connects nowhere passes, though a name asked for can carry data out.
- Credential files in the cell are not looked for, and neither is what a proxy the caller gave it carries, such as a route `adytum egress` has open: every address is tried directly.
- In a WSL cell the script goes through `wsl.exe` as one argument of many lines, which has not been run on Windows; if it does not arrive whole, the checks fail unmade.
- The checks are tested against fakes of `docker`, `nerdctl` and Firecracker's `/proc`; no live test runs `adytum verify` yet.

## Desktops and views

A Lima cell made with `desktop` on runs Xvfb as the cell's user at `DISPLAY=:99`, listening on no TCP port, and has an x11vnc unit that listens on the guest's loopback at port 5900. `lima::View` (the command's `adytum view`) writes a new eight-character password through stdin as the cell's user, starts the screen share, and listens on this machine's 127.0.0.1 on a port of its own. It carries each connection through the cell's stream (`socat` to the guest's loopback), so no port is forwarded. Closing the view stops the screen share and removes the password. VNC's own authentication is weak, so both ends are loopback only and the password lives for one view. A view is refused while another is open (`screen_in_use`), since its new password would cut the first off.

`View::show` (`adytum view --open`) opens the Mac's Screen Sharing signed in. It hands over the address with the password in it from a script on `osascript`'s stdin, so the password is in no argument, file, output or clipboard. `View::watch` ends when the window is closed, a drop of under three seconds left out.

A shown view also reads what the viewer sends (`lima::view::rfb`), as it carries it, to make a Mac's keyboard and clipboard work:

- Command and Option go on as Control, whichever of Super, Meta and Alt the viewer sends them as.
- At Control-V, Shift-Insert or a right click, the view asks whether the Mac's clipboard changed since the cell last got it. If so, it puts the text on the cell's clipboard first, and only then passes the key on, so a paste is never early and never old. A copy made in the cell after the last one on the Mac wins.
- So the Mac's clipboard goes to the cell only when its owner pastes there, and nothing in the cell can reach the Mac's. The cell's clipboard is emptied when the view closes.
- A message it does not know turns the reading off for that connection, which then carries on without pastes.

The desktop also runs openbox as the cell's user, so a click gives a window the keyboard and a popup comes to the front, and has `xdotool`, `scrot` and `xclip`, and `~/Inbox` and `~/Downloads` (mode 0700). A cell made before these were part of the desktop gets them from `Desktop::setup` (`adytum screen <cell> setup`), which runs the same part of the boot script as root.

`lima::desktop::Desktop` is what a person or an agent does on the screen, each action one command as the cell's user with `DISPLAY=:99`, through the cell's own driver, so nothing listens:

- Screenshots are `scrot` into the user's home, printed and removed by scrot's own `--exec`, since scrot refuses a stdout it cannot `access` under sudo.
- Clicks, moves, drags, scrolls and keys are `xdotool`. Key names are checked against xdotool's alphabet (letters, digits, `_`, joined by `+`), so no argument can be an option.
- Typed text goes to `xdotool type --file -` on stdin, 25 ms between keys, so it is in no argument and a page's scripts see every key.
- Before any input, `ss` in the guest counts the connections to the screen share: one is a person viewing through `adytum view`. Input is then refused (`screen_in_use`) unless the caller passes `shared`, so a person and an agent never type into one screen at once by accident.
- The clipboard is `timeout <s> xclip -quiet -loops <n>` with the text on stdin: xclip holds it in memory for that many pastes or seconds and exits, which empties it. A new clipboard first stops the old one. A paste in a view has no such limit: `xclip` holds it until the next one, or until the view closes.
- Ubuntu's updates restart services whose libraries they replace. `/etc/needrestart/conf.d/adytum.conf` leaves the desktop's own (`adytum-*`) running, so an update never closes a person's window or browser.
- Files come in through `copy_in` to `~/Inbox/<name>` and go out through `copy_out` from `~/Downloads/<name>`; a name with a `/`, `.` or `..` is refused.

Firefox in a desktop cell runs as a normal browser: no Marionette, no remote debugging port. `lima::desktop::hand` installs the Adytum hand, an extension force-installed by Firefox's `ExtensionSettings` policy in Firefox Developer Edition, which loads an extension Mozilla has not signed. Its native host serves a Unix socket in a folder only the cell's user can open, and `Desktop::hand` reaches it through `host.py call` over the cell's own exec, so nothing listens. `Desktop::browser` sends tabs, navigation, snapshots, fills, scripts and tab screenshots to the hand, and does clicks, hovers and typing at the screen: the hand says where the element is, and `xdotool` acts there. Anything but a read takes the screen, so it is refused while a person views it, as screen input is. A browser that does not answer is `no_browser`. The owner sees the work in Firefox itself: the hand's button shows SI while an agent acts, and its popup lists each action without typed values or script text.

`adytum mcp <cell>` serves these as MCP tools on its own stdin and stdout, each screen action answered with a screenshot taken half a second after it, and the browser actions as `browser_*` tools. Its `handoff` tool opens the view with `show`, waits for the person to connect and then to close it, and closes the view, so the password never reaches the agent.

## Limits on what is carried

`Runner::run` keeps at most 64 MiB of each output stream and stops a command that writes more. A copy out of a cell stops past 8 GiB; the Lima driver also refuses a FIFO, socket or device before copying, since `cat` and `tar` would wait on one or read it to the end. Streams, such as `adytum exec` with stdin that is not a terminal, carry what comes without holding it.

## The guest guard

Lima logs in as an admin user with passwordless sudo. Every command runs as `cell` instead: `sudo -n -u cell -H -- <command>`. The `cell` user has no password and no sudo rule, so a program in the cell cannot flush the rules. `ExecOpts { root: true, .. }` runs a command as root, for provisioning and for the drivers of the cells inside; only the caller's code sets it. A copy into a cell is written by `cell` too, so the files belong to it and land only where `cell` could write anyway. The caller can name another guest user as the copy's owner, such as `root` for provisioning; that user then writes it, so it lands only where that user may write. Either way nothing lands writable by group or others: tar unpacks a folder's files under sudo's umask of at least 022, so they keep their modes less those bits, and a single file gets its source's mode less those bits and setuid, setgid and sticky, by `chmod` after `dd`. A copy out runs `tar` or `cat` as `cell`, as a container's does, so it gets what `cell` may read, its home included, and nothing only root may read.

## No mounts in a sealed cell

Lima mounts the host's home folder unless the template lists mounts. A sealed cell's template always says `mounts: []`, and the rules refuse a sealed spec with a mount before anything is written. The template also turns off what Lima would copy from the host: the user's name, the ssh agent, the ssh keys and the proxy variables. Ports are published on loopback only. A container driver takes no mounts at all.

## No shell

A `Command` is a program and an argument list, never a shell string. The child starts with an empty environment plus the variables the caller names, in a process group of its own, and the whole group is stopped when the deadline passes. In a cell, `limactl shell` hands each argument to the guest as one argument, and `nerdctl exec` hands them on to the container the same way.

## The ledger

`<ADYTUM_HOME>/adytum.sqlite` records each create, start, stop and remove before the driver runs and settles it after. A crash at any point leaves an open operation. Each cell's row names its parent's row, and goes when that row goes (`ON DELETE CASCADE`), so the records of the cells inside a removed cell go in the same transaction.

`Cells::reconcile` walks the hosts from this machine down. On each host it finishes or undoes the open operations of the cells there, then makes the ledger agree with what the host's drivers list, then goes on into each running cell that holds recorded cells. The cells inside a cell that is not running are left as they are recorded, open operations included, until their host runs again or goes. An open operation whose cell went with its parent is settled. A cell a host has and the ledger never recorded is reported and never touched, so Adytum deletes only what it wrote down. A host whose cells of a kind cannot be listed, such as a cell whose container daemon is down, is reported in `Report::unlisted`; its cells of that kind are left as recorded and not visited, and the rest of the walk goes on.

Writes are `BEGIN IMMEDIATE` transactions with `synchronous = FULL`, so a record said to be written survives a power cut. `PRAGMA user_version` is a hash of the schema text, and a file with another hash is refused and left as it is. A cell recorded with a field or kind this build does not know was written by a newer Adytum: reading it is `ledger_newer`, whose fix is to install the current build. No fix for a ledger Adytum cannot read says to delete anything; starting over is the owner's call, and [operating a cell](operating.md#starting-over) says how.

Several `adytum` commands can run at once on one ledger. The process that records an operation takes an exclusive lock on `ops/<id>.lock` beside the ledger, inside the write that records it, and holds it until it settles the operation. A reconcile settles an open operation only after taking its lock, and checks again that it is still open, so an operation another process is running is left alone, with its cell, while one a crash cut short (its lock let go with its process) is finished or undone.

## Lima quirks the driver works around

- `limactl start` on an unknown name makes a default VM with the home folder mounted, so `start` and `stop` list first and refuse a missing cell.
- Under load, Lima's host agent can miss its 5-second start-up window. The driver force-stops the instance and starts it once more; a second miss is a tool failure.
- Lima keeps unix sockets in each instance's folder, and a socket path on macOS holds 104 bytes, so a long `ADYTUM_HOME` is refused and `adytum doctor` warns about it. A named network's socket (`_networks/<name>/<name>_qemu.sock`) is the longest, so `--network` needs a Lima folder of 27 bytes or less, such as `/Users/<name>/.adytum/lima` for a short user name; a longer one refuses `--network` before anything is made.
- Lima does not refuse two networks with one gateway, so the driver picks a gateway no other network holds.
- nerdctl exits 1 for any failed `exec` and ends its stderr with a line that holds the command's own code; the container driver takes the line off and passes the code on, for a stream too.
- gVisor's shim cannot write nerdctl's own log, so containers run with `--log-driver none`.

## How it is checked

The rules each have a refusal test. The drivers are tested against a fake runner that checks what `limactl`, `nerdctl`, `openshell`, `msb`, `bwrap`, the process cells' file tools, the Firecracker driver's `ip`, `nft`, `systemd-run` and relay, and `wsl.exe` and `curl.exe` for WSL cells are asked. The ledger and the tree are tested with `testing::FakeDriver`, which is also a `Drivers` whose drivers inside a cell fail while that cell is not running, by cutting each operation where a crash could cut it and reconciling after. With `ADYTUM_LIVE=1`:

- `crates/adytum-cli/tests/live.rs` runs real VMs from create to remove, including a `kill -9` during a create.
- `crates/adytum-cli/tests/firewall.rs` proves the host is closed: listeners on the host's loopback and LAN address are unreachable, `sudo` fails, the rules hold after a restart, and DNS still works.
- `crates/adytum-cli/tests/nest.rs` runs containers in a Lima cell: both run under gVisor, a sealed one has no network and reaches neither the host's loopback nor `host.lima.internal`, an open one reaches the internet and not the host, copies keep their bytes and owners, `adytum exec` forwards stdin and passes the exit code through, removing the VM removes its containers first, a create killed during the image pull leaves no container after a reconcile, and containers on two named networks reach their own network and the Lima cell and not each other, with each bridge gone with its last container.
- `crates/adytum-cli/tests/backends.rs` runs bubblewrap cells in a Lima cell made with `--bubblewrap`: commands run unprivileged (not root, no sudo, no user namespaces, no capabilities as root, and as the VM's `cell` user outside the namespace), write nowhere but the cell's folder, reach neither the host's loopback nor its LAN address nor the internet, nor the VM's loopback or `host.lima.internal`, copies of a 3 MiB file and a folder come back byte for byte, `adytum exec` forwards stdin and passes exit codes through, a clone carries the bytes, and removing a cell leaves no folder and no process. The same file runs microsandbox cells on this Mac and in a Lima cell made with `--microsandbox --nested-virtualization`: commands run as uid 1000 and cannot write `/etc`, no listener on the host's loopback or LAN address (nor, in a Lima cell, the VM's own service) is reached through `127.0.0.1`, `host.microsandbox.internal`, Lima's host address or the cell's gateway, an open cell gets a real answer from the internet by address and by name and a sealed one does not, copies come back byte for byte, and removing a cell leaves nothing in microsandbox's folder. It also runs Firecracker cells in a Lima cell made with `--firecracker --nested-virtualization`: Firecracker runs as `adytum-vmm`, commands run as `cell` (uid 1000), which cannot write `/etc`, `su` to root or `sudo`, a sealed cell has no network card, no listener on this machine's loopback or LAN address or in the Lima cell (on its own address, its veth or the namespace's gateway) takes a connection from the cell's user or from root in the guest, an open cell gets a real answer from the internet by address and by name and a sealed one does not, copies come back byte for byte, `adytum exec` forwards stdin and passes exit codes through, what a cell wrote survives a stop and a start, a folder whose id is not the ledger's is left alone, and removing a cell leaves no folder, jail, namespace, unit or veth.
- `crates/adytum-cli/tests/wsl.rs` runs on Windows with WSL 2, with an open and a sealed cell made through the command: commands run as `cell` with a uid of its own, cannot `sudo` or write `/etc`, see no Windows drive or interop (nor does root) and of `/mnt/wsl` only `resolv.conf`, and cannot open a vsock socket, which root can; neither cell reaches this machine's loopback, its LAN address or the WSL VM's gateway, nor a listener root starts in the distro on its loopback and its own address, which root reaches; the open cell gets a real answer from the internet by address and by name and the sealed one does not; copies of a 3 MiB file and a folder come back byte for byte; `adytum exec` forwards stdin and passes exit codes through; a command in a stopped cell is refused; the guard and the cell's files hold after a stop and a start; the other distros keep their state; and removing a cell leaves no distro and no folder.
- Not run live yet: the limits on a Firecracker cell's unit, a container's `--memory-swap`, the `timeout` in a Lima guest, `adytum exec --timeout`, a bubblewrap cell's stop, `adytum egress`, `adytum verify`, and the rules that close 168.63.129.16 and 192.0.0.0/24. The tests check what each asks for against fake runners or programs on the machine that runs the tests; a bubblewrap stop also runs the real `pkill` on stand-in processes, and leaves a neighbour's alone.
- `crates/adytum-cli/tests/desktop.rs` runs [the Firefox recipe](recipes/firefox.md), checks that Firefox runs with no Marionette or remote debugging flag, nothing listening on their ports, and the hand force-installed, and views the desktop through the stream. Through the hand it opens pages served in the cell, takes snapshots with refs, types at the screen and fills and chooses from inside the page so each reaches the page's server, runs scripts in the extension's world (which does not see the page's globals) and the page's own (which does), waits for text, saves a tab's screenshot, and reads the owner's log, which holds no typed value. It then drives the same Firefox at the screen alone: a screenshot, a click into a field, typed text and a pasted clipboard, input refused while a viewer is connected, a file through `~/Inbox` and a download out of `~/Downloads`, and `adytum mcp`'s screen and `browser_*` tools. A viewer that signs in as Screen Sharing does then pastes at the screen from a clipboard in memory, with each way a Mac's Command key is sent, and Firefox comes back after it is quit and after the cell restarts. Last, it runs the recipe again, checks the browser is still normal, and that any `MODE` but `plain` is refused.

`crates/adytum/tests/egress_guards.rs` holds each firewall to the metadata addresses, and `crates/adytum/tests/egress.rs` runs the allowlist's proxy end to end but for the cell: every refusal and its line in the log, names that resolve to metadata or loopback, more bytes than a window over many connections while one stands still, and the route closing when the log cannot be written.

`verify` is tested as a pure judge over made-up answers for each kind, its script by running it with this machine's `sh` on Linux, and the whole of it with `FakeDriver`.

`crates/adytum/tests/boundaries.rs` holds the checks a review of the boundaries asked for: a command's output is never read as a cell gone, a container is removed only when it is provably the one made, and a parent swapped while it starts adopts nothing.

## Kinds to come

What other kinds would need from the design, so the design keeps room for them. None is built.

- A Lima cell inside a Lima cell. The parent needs `nested_virtualization` (vz on an M3 or later, written as `nestedVirtualization: true`), and inside it `limactl` and QEMU, pinned by version and digest, with QEMU's `-cpu host`. `Kind::hosts` would allow it, and the host fits as it is. What is missing is in the Lima driver: it writes its template, reads `lima.yaml` and looks at its folder through this machine's file system. Those would go through the host's runner too, as `tee`, `cat` and `test` in the parent.
- UTM, for Windows and macOS guests on a Mac. `utmctl` offers list, status, start, suspend, stop, exec, file push and pull, ip-address, clone and delete through the guest agent, so a driver on `Host::Machine` fits: create is a clone of a prepared template VM, which becomes the kind's option in place of an image pin, and start, stop, remove and list map one to one. Three things do not map. The guest agent runs commands as the system account, so an unprivileged `exec` needs a way in the guest to drop to a user, or the driver refuses one. `utmctl exec --input` forwards stdin but is not a live byte stream, so `stream` is refused and a UTM cell cannot be a host until a guest program carries one. `utmctl file push` and `pull` move one file through stdin and stdout, so a folder goes as one archive and is unpacked by `exec`, which needs an archive tool in the guest. The firewall of a Lima cell does not apply; a sealed UTM cell would come from a template with no network, and an open one would need the guest's own firewall rules, provisioned through `exec`.
- Windows Sandbox (`wsb`) and Hyper-V on a Windows host. Both are drivers on `Host::Machine` with `exec::SystemRunner`, which already starts Windows programs. `wsb` starts, execs in, lists and stops sandboxes, but runs one sandbox at a time and moves files only through shared folders, which a sealed cell may not have; a copy would share a scratch folder only for its length, and that rule would need care. Hyper-V does it through PowerShell: `New-VM` from a pinned disk, `Copy-VMFile` in, and `Invoke-Command -VMName` for commands and copies out, which needs a guest credential that must not travel as an argument. Hyper-V's `ExposeVirtualizationExtensions` would be its `nested_virtualization`. Neither gives a Windows guest a firewall Adytum writes today.

## Not built

- Lima 2.3's `networkOpts.hostLoopback: false`, which closes the host's loopback outside the guest on `vz`, and `--sync`. They need an upgrade from Lima 2.1.2, and the LAN still needs the guest's guard.
- An allowlist for a Lima cell, which has a network card and the internet, sealed or not. Its boot script installs what it holds from the internet, so closing it needs those files brought in another way first.
- Rootless containerd in a Lima cell, which would keep a gVisor escape from root in the VM.
- Container images built rather than pulled.
- An Apple `container` driver, whose only closed network is `--network none` and which installs with an administrator's password.
- Limits on a process cell's CPU, memory, processes and disk, and a seccomp filter for bubblewrap.
- A limit on how long a cell runs, kept outside the cell.
- Containers under kata.
