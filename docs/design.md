# Adytum design

Adytum keeps cells on one machine apart from the host and from each other. This page lists what it promises, why each promise holds, and what is not built. The [README](../README.md) says how to use it.

## Shape

One library crate, `adytum`, and one binary crate, `adytum-cli`. In the library:

- A `CellSpec` says what a cell is (`Kind`, with that kind's options), where it runs (`parent`: a cell, or `None` for this machine), its wall and what it may have from the host.
- `Cells` pairs the ledger with `Drivers`, which gives the driver of each kind on each host. It is the only way to create, clone, start, stop, remove and reconcile a cell. `Cells::driver_of` gives a cell's driver for commands and copies.
- A `Driver` runs one kind of cell: `lima::Lima` (feature `lima`), `container::Oci` (feature `container`), `seatbelt::Seatbelt` (feature `seatbelt`), `bubblewrap::Bubblewrap` (feature `bubblewrap`) and `microsandbox::Microsandbox` (feature `microsandbox`), all on by default, and `openshell::OpenShell` (feature `openshell`). `SystemDrivers` is the `Drivers` the command uses.
- `CellSpec::isolation` says what a cell keeps out: its backend, what stands between it and this machine's kernel, its user, its network, and its gaps.
- `policy::check_create` holds every rule as a pure function over a spec and the recorded cells.
- `exec` is the only place a process starts.
- `doctor` reads the machine into a `Machine` and judges it with a pure `checks`.
- `Error` is the one error type. `code()` is stable for scripts, and `fix()` is a sentence for a person.

## Kinds and hosts

A kind is what a cell is: `Kind::Lima(LimaOptions)` is a VM, `Kind::Container(ContainerOptions)` is an OCI container, `Kind::Microsandbox(MicrosandboxOptions)` is a microVM, `Kind::Seatbelt` and `Kind::Bubblewrap` are process cells, and `Kind::OpenShell` is an OpenShell sandbox. `KindName` is a kind without its options, which is what picks a driver. [Backends](backends.md) ranks the tools these kinds could run on and says why these were picked.

A host is where a driver runs its programs. `Host::Machine` is this machine. `Host::Cell` is inside a cell: `Host::runner` gives an `exec::Runner` whose commands run there as root through that cell's own driver, `exec` for a command and `stream` for a byte stream, with nothing of this machine's environment. A driver takes a `Runner` either way, so the same driver serves both hosts, and a cell's driver is built from the cells it runs in, outward to this machine.

A kind says which kinds it can run inside it (`Kind::hosts`). A Lima cell made with `containers` on runs container cells, one made with `bubblewrap` on runs bubblewrap cells, one made with `microsandbox` (and `nested_virtualization`) on runs microsandbox cells, and nothing else runs cells. `SystemDrivers` gives Lima on this machine, `nerdctl` in a Lima cell, `docker` on this machine for a container with no parent, Seatbelt on a Mac, bubblewrap on Linux, microsandbox on a Mac or Linux with `msb` on PATH, and bubblewrap and microsandbox in a Lima cell.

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
- A nested cell publishes no ports (`nested_port`) and mounts nothing from this machine (`nested_mount`): its ports would open inside the parent, and its mounts would come from the parent, where no rule here can see them.
- At most three cells stand between this machine and a cell (`too_deep`).
- A clone is made where its source runs (`clone_host`), from a recorded cell (`clone_source_missing`) that holds no cells (`clone_has_cells`), so a copy never carries a VM's containers unrecorded.

Two rules hold for a container wherever it runs. A sealed container runs under gVisor (`runc_sealed`). A container on this machine is sealed (`open_container_here`): docker's bridge, and Docker Desktop's `host.docker.internal`, reach this machine's loopback and LAN, and no firewall of Adytum's stands in between. A process cell is always sealed (`process_cell_open`): it has no network, since neither Seatbelt nor bubblewrap can close the loopback and the LAN while letting the internet through.

Every rule runs again inside the ledger's write that records a create, against the parent's `CellId` as the caller saw it, so a parent removed and made again while it started cannot adopt the child.

`Cells` keeps the tree in order. Creating or starting a cell starts the cells it runs in first, outermost first. Stopping and removing first ask each host involved for its cells' states, so neither acts on a state the ledger kept from before. Stopping a cell stops the running cells inside it first, deepest first. Removing a cell inside a stopped one starts that one first, so the cell's own driver removes it. Removing a cell removes the cells inside it first, deepest first, each with its own intent and settlement in the ledger; one whose host is not running goes with the cell it runs in, because removing a VM removes its containers.

## The host is closed

Lima's user-mode network maps the guest address 192.168.5.2 (`host.lima.internal`, also the default gateway) to the host's 127.0.0.1. Left alone, a program in a cell reaches every loopback service on the host. The template carries a script that Lima runs as root at every boot, before `limactl start` returns, so before any command of Adytum's runs. It loads an nftables table and a systemd unit that loads it again before the network at later boots. The rules, in order:

1. Accept a TCP segment to the host that is not a new connection. Lima's ssh and published ports are connections the host opens, and the rule reads the SYN flag rather than conntrack, so a connection older than the rules keeps working.
2. Accept DNS over UDP to the resolvers, which Lima answers itself, and DHCP.
3. Drop everything else to 192.168.5.2 and to the default gateway.
4. Accept the subnets the cell is on, such as a named network's peers. The host's address was dropped in step 3, so this cannot reopen it.
   Container bridges are made after boot, so they are not among those subnets. The output hook instead accepts packets that leave on the cell's own bridges (`nerdctl0` and `br-*`) before the chain: the cell reaches its containers on every network, and a service in it answers them. A container going to another bridge is forwarded, not output, so it still meets the chain.
5. Drop the private ranges 10/8, 172.16/12, 192.168/16, 169.254/16 and 100.64/10, which hold the host's LAN address.

The chain hangs on both the output and the forward hook, so a container inside a cell meets it too. The forward hook first accepts packets of connections conntrack already knows, so the replies to a container's connections reach it; every new connection a container opens is forwarded new, and meets the rules above. The internet stays open, because a cell installs software after it is made.

## The boot script

Lima runs one script of Adytum's as root at every boot: the firewall above, then gVisor for a cell that holds containers, then the desktop for a cell that has one, then a ready file in `/run/adytum`. It stops at the first step that fails. Lima reports a start as done even when its boot script failed, so the Lima driver looks for the ready file after every start, and stops a cell without one again, with the end of its boot log as the error. Without `nft` in the image, so, the cell does not start.

## Containers

A Lima cell made with `containers` on runs rootful containerd and nerdctl from the archive Lima 2.1.2 pins by digest; the rootless one Lima starts by default stays off. Its boot script installs gVisor's `runsc` and containerd shim once, from the release archive pinned by version and sha256 in `pins.json`, checked before anything is unpacked. The container driver speaks docker's command line, so `nerdctl` in a Lima cell and `docker` on this machine both work. Its image is pinned by digest (`OciImage`), because a tag can move.

Every container runs `sleep infinity` under an init, under gVisor (`--runtime io.containerd.runsc.v1`, systrap, gVisor's default platform) unless its options say runc, as user 1000:1000, with `--cap-drop ALL`, `--security-opt no-new-privileges`, a pids limit and no log of nerdctl's. A sealed one gets `--network none`, so it reaches neither this machine nor its parent's network. An open one is on nerdctl's bridge inside its parent, behind the parent's firewall, or with a named network on a bridge of its own: `adytum-` and a hash of the wall and the network name, as a Lima network's switch is named, made by the first container on it and removed with the last one (`adytum.network` on each container names it). nerdctl isolates its bridges from each other, so two networks are two LANs; a sealed container or one on this machine cannot have a named network. No container publishes a port. `ExecOpts { root: true, .. }` runs as uid 0, still with no capabilities.

A container carries the ledger's `CellId` as the label `adytum.cell`, and its wall as `adytum.wall`. The driver lists only containers that carry an id, and removes a container only when it carries the id the ledger recorded: a container that took the name since is someone else's and is left alone. A name taken while the image was pulled is a `name_taken` refusal, never a cleanup. Whether a container exists is read from `ps` alone, never from what a command printed, and only the cell's own driver can count it removed: a host that cannot be reached is an error.

Copies never use `nerdctl cp`, which nerdctl documents as meant only for trusted containers: it runs as root in the parent and follows what the container's file system says. A copy in runs `mkdir`, `tar` or `dd` inside the container as the copy's owner, fed through `exec`, so it lands only where that user may write, under the container's umask. A copy out runs `tar` or `cat` inside as user 1000, so it gets only what that user may read, and this machine's tar unpacks it, refusing entries that climb out of the destination. A file copy out that fails leaves no file behind. An image needs `sleep`, and for copies `tar`, `dd`, `chmod`, `cat` and `test`, which busybox and the common base images have.

A container is a weaker wall than a VM. Under gVisor a program's system calls meet gVisor's own kernel in user space, so a flaw in the parent's kernel is not one step away; a flaw in gVisor, or in the parent's kernel under runc, gives root in the parent VM, and root there can lift the parent's firewall. The VM's own wall, the hypervisor, still stands between it and the host's memory and files.

## Process cells

A Seatbelt or bubblewrap cell is a folder on its host and a sandbox around each command run in it. It has no image, no size and no network: it starts in milliseconds and suits work on files copied in. The driver makes, reads and removes the folder only through its host's runner (`mkdir`, `dd`, `find`, `rm`, `cp`, found on a fixed system `PATH`), so one driver serves this machine and a Lima cell, and the fake-runner tests see every command. The folder holds `id` (the ledger's id, written first, so a create cut short leaves a folder a reconcile can prove is its own), `running` while the cell is started, and `home` and `tmp`, mode 0700, the only places its programs may write. A listing reads only `id` and `running` one level down, so nothing a cell writes is read; a folder is removed only when its `id` is the one recorded. A clone is `cp -R -P -p` of a stopped cell, which copies a link as a link, then a new `id`. A copy runs `mkdir`, `dd`, `tar`, `cat` and `chmod` inside the sandbox, so it lands only where the cell may write, and a guest path outside `home` and `tmp` is refused before anything runs.

### Seatbelt

`/usr/bin/sandbox-exec -p <profile> -D HOME=<home> -D TMP=<tmp> -D CELL=<folder> <argv>`, in the cell's home, with `HOME`, `TMPDIR`, a system `PATH`, `LANG`, `COPYFILE_DISABLE` and the caller's variables, nothing else of this process's environment. The profile is `(deny default)`, then allows:

- running and forking programs, signals and process information within the sandbox, and reading sysctls;
- one system service, `com.apple.system.opendirectoryd.libinfo`, which answers user lookups; every other Mach service stays closed, since a service can act for its caller;
- reading the system's folders (`/usr`, `/bin`, `/sbin`, `/System`, `/Library/Apple`, the command line tools, dyld's cache, the time zones), the root folder's own entry, which dyld reads at every start, and the metadata of the folders on the way to the cell;
- `/dev/null`, `/dev/zero`, the random devices and `/dev/fd`;
- reading and writing the cell's `home` and `tmp`.

It denies every network operation. Seatbelt matches resolved paths, so the cells' folder is resolved (`/tmp` is `/private/tmp`) before it goes in the profile, and a folder with a quote, a backslash or a control character is refused. `ExecOpts::root` and a copy owner are refused: a command runs as the person who runs Adytum. Stopping or removing a cell first ends every process whose working folder is in the cell's folder, which is where its commands start; `lsof` finds them.

What it cannot promise: it runs as your user id, so a flaw in Seatbelt or the kernel acts as you; it shares this Mac's kernel; it can read the system's folders; nothing limits its CPU, memory or disk; and a program that moves out of the cell's folder and detaches outlives stop and remove, still confined. Apple calls `sandbox-exec` deprecated, though it works on macOS 26 and other tools rely on it.

### bubblewrap

`bwrap` with user, IPC, process, network, host-name and (where there is one) cgroup namespaces of its own, `--disable-userns` so the command cannot make more, `--die-with-parent`, `--new-session`, `--cap-drop ALL`, and `--clearenv` with `HOME`, `TMPDIR`, a system `PATH`, `LANG` and the caller's variables. The command sees `/usr`, `/etc` and the usual links read-only, a `/proc` and `/dev` of its own, its `home` at `/home/cell` and its `tmp` at `/tmp`, and nothing else of the host's files. Its network namespace holds only its own loopback. It runs as uid 1000 inside the namespace; `ExecOpts::root` makes that uid 0, with no capabilities. When the command ends, its process namespace ends, and every process in it.

On Linux `bwrap` runs as the person who runs Adytum, and a create by root is refused, since a cell's processes would then be root outside their namespace. In a Lima cell, the driver runs as root through the cell's runner and starts `bwrap` as the cell's unprivileged `cell` user through `setpriv --reuid=cell --regid=cell --init-groups --inh-caps=-all`; the folders are under `/var/lib/adytum/bubblewrap`, with `home` and `tmp` owned by `cell`. A Lima cell made with `bubblewrap` on installs the image's own `bubblewrap` package at boot, after the firewall, and where Ubuntu restricts user namespaces (`kernel.apparmor_restrict_unprivileged_userns`) loads an AppArmor profile that lets `/usr/bin/bwrap` alone make one.

What it cannot promise: it shares its host's kernel (this machine's, or the Lima VM's), so a kernel flaw is a way out; it filters no system calls beyond what an unprivileged user namespace allows; it reads its host's `/usr` and `/etc`; and nothing limits its CPU, memory or disk.

## microsandbox cells

A microsandbox cell is a libkrun microVM through `msb`, from an OCI image pinned by digest. The driver speaks one version, 0.8.4, and gives `msb` a home of Adytum's (`MSB_HOME`), so it never lists or touches another tool's sandboxes. Each sandbox carries `adytum=1`, its wall and the ledger's id as labels; the driver removes one only when `msb ls --label adytum.cell=<id>` shows it under that name. A sealed cell has no network (`--no-net`): it keeps an interface, and microsandbox's stack refuses all its traffic on the host (a TCP connection is answered there and goes nowhere; plain HTTP gets a bare 403 from it). An open one keeps microsandbox's default policy: the public internet and DNS through its gateway, with this machine, the loopback, the private and carrier ranges, link-local and metadata addresses denied. That policy runs in microsandbox's network stack on the host, outside the guest, so root in the cell cannot lift it, which a Lima cell's guard inside the guest cannot say. Commands run as uid 1000, or 0 when the caller asks; a command in a stopped cell is refused, since `msb exec` would start it. Copies go through `exec` with `--stream`, as a container's do. Ports, mounts, named networks and clones are refused.

What it cannot promise: a flaw in libkrun or the hypervisor reaches its host; its network policy is microsandbox's process on the host, running as the user who runs Adytum; and microsandbox is before 1.0, so Adytum pins the version it was written against, and `adytum doctor` warns about another.

On Linux it needs `/dev/kvm`. A Lima cell made with `microsandbox` on, which needs `nested_virtualization`, installs the pinned release at boot, after the firewall, checked by sha256 before it is unpacked, and the driver runs `msb` there as root with its home in `/var/lib/adytum/microsandbox`.

## What a cell says it isolates

`CellSpec::isolation` answers for each kind, its seal and where it runs: the backend, the boundary (`hypervisor`, `user_space_kernel`, `shared_kernel`, or `external` for OpenShell, whose policy Adytum does not write), its user, its network, whether and why it reaches this machine's loopback and LAN, what of this machine's files it can touch, and its gaps. `adytum ls --json` and `adytum create --json` carry it for every cell, and `adytum ls` shows the boundary. `adytum doctor` says which backends this machine can run (`backends`, `backend-seatbelt`, `backend-bubblewrap`, `backend-microsandbox`): Lima's version, whether `sandbox-exec` is there, `bwrap`'s version and whether user namespaces are restricted, and `msb`'s version and, on Linux, whether `/dev/kvm` is there.

## Desktops and views

A Lima cell made with `desktop` on runs Xvfb as the cell's user at `DISPLAY=:99`, listening on no TCP port, and has an x11vnc unit that listens on the guest's loopback at port 5900. `lima::View` (the command's `adytum view`) writes a new eight-character password through stdin as the cell's user, starts the screen share, and listens on this machine's 127.0.0.1 on a port of its own. It carries each connection through the cell's stream (`socat` to the guest's loopback), so no port is forwarded. Closing the view stops the screen share and removes the password. VNC's own authentication is weak, so both ends are loopback only and the password lives for one view.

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

Writes are `BEGIN IMMEDIATE` transactions with `synchronous = FULL`, so a record said to be written survives a power cut. `PRAGMA user_version` is a hash of the schema text, and a file with another hash is refused and left as it is; the refusal's fix says how to start over.

## Lima quirks the driver works around

- `limactl start` on an unknown name makes a default VM with the home folder mounted, so `start` and `stop` list first and refuse a missing cell.
- Under load, Lima's host agent can miss its 5-second start-up window. The driver force-stops the instance and starts it once more; a second miss is a tool failure.
- Lima keeps unix sockets in each instance's folder, and a socket path on macOS holds 104 bytes, so a long `ADYTUM_HOME` is refused and `adytum doctor` warns about it. A named network's socket (`_networks/<name>/<name>_qemu.sock`) is the longest, so `--network` needs a Lima folder of 27 bytes or less, such as `/Users/<name>/.adytum/lima` for a short user name; a longer one refuses `--network` before anything is made.
- Lima does not refuse two networks with one gateway, so the driver picks a gateway no other network holds.
- nerdctl exits 1 for any failed `exec` and ends its stderr with a line that holds the command's own code; the container driver takes the line off and passes the code on, for a stream too.
- gVisor's shim cannot write nerdctl's own log, so containers run with `--log-driver none`.

## How it is checked

The rules each have a refusal test. The drivers are tested against a fake runner that checks what `limactl`, `nerdctl`, `openshell`, `msb`, `sandbox-exec`, `bwrap` and the process cells' file tools are asked. The ledger and the tree are tested with `testing::FakeDriver`, which is also a `Drivers` whose drivers inside a cell fail while that cell is not running, by cutting each operation where a crash could cut it and reconciling after. With `ADYTUM_LIVE=1`:

- `crates/adytum-cli/tests/live.rs` runs real VMs from create to remove, including a `kill -9` during a create.
- `crates/adytum-cli/tests/firewall.rs` proves the host is closed: listeners on the host's loopback and LAN address are unreachable, `sudo` fails, the rules hold after a restart, and DNS still works.
- `crates/adytum-cli/tests/nest.rs` runs containers in a Lima cell: both run under gVisor, a sealed one has no network and reaches neither the host's loopback nor `host.lima.internal`, an open one reaches the internet and not the host, copies keep their bytes and owners, `adytum exec` forwards stdin and passes the exit code through, removing the VM removes its containers first, a create killed during the image pull leaves no container after a reconcile, and containers on two named networks reach their own network and the Lima cell and not each other, with each bridge gone with its last container.
- `crates/adytum-cli/tests/backends.rs` runs a Seatbelt cell on this Mac and bubblewrap cells in a Lima cell made with `--bubblewrap`: commands run unprivileged (not root, no sudo, no user namespaces, no capabilities as root, and as the VM's `cell` user outside the namespace), write nowhere but the cell's folder, reach neither the host's loopback nor its LAN address nor the internet (and for bubblewrap neither the VM's loopback nor `host.lima.internal`), copies of a 3 MiB file and a folder come back byte for byte, `adytum exec` forwards stdin and passes exit codes through, a clone carries the bytes, and removing a cell leaves no folder and no process. The same file runs microsandbox cells on this Mac and in a Lima cell made with `--microsandbox --nested-virtualization`: commands run as uid 1000 and cannot write `/etc`, no listener on the host's loopback or LAN address (nor, in a Lima cell, the VM's own service) is reached through `127.0.0.1`, `host.microsandbox.internal`, Lima's host address or the cell's gateway, an open cell gets a real answer from the internet by address and by name and a sealed one does not, copies come back byte for byte, and removing a cell leaves nothing in microsandbox's folder.
- `crates/adytum-cli/tests/desktop.rs` runs [the Firefox recipe](recipes/firefox.md), views the desktop through the stream, and has the MCP server in the cell navigate to a page served in the cell and take a snapshot, over `adytum exec`.

`crates/adytum/tests/boundaries.rs` holds the checks a review of the boundaries asked for: a command's output is never read as a cell gone, a container is removed only when it is provably the one made, and a parent swapped while it starts adopts nothing.

## Kinds to come

What other kinds would need from the design, so the design keeps room for them. None is built.

- A Lima cell inside a Lima cell. The parent needs `nested_virtualization` (vz on an M3 or later, written as `nestedVirtualization: true`), and inside it `limactl` and QEMU, pinned by version and digest, with QEMU's `-cpu host`. `Kind::hosts` would allow it, and the host fits as it is. What is missing is in the Lima driver: it writes its template, reads `lima.yaml` and looks at its folder through this machine's file system. Those would go through the host's runner too, as `tee`, `cat` and `test` in the parent.
- UTM, for Windows and macOS guests on a Mac. `utmctl` offers list, status, start, suspend, stop, exec, file push and pull, ip-address, clone and delete through the guest agent, so a driver on `Host::Machine` fits: create is a clone of a prepared template VM, which becomes the kind's option in place of an image pin, and start, stop, remove and list map one to one. Three things do not map. The guest agent runs commands as the system account, so an unprivileged `exec` needs a way in the guest to drop to a user, or the driver refuses one. `utmctl exec --input` forwards stdin but is not a live byte stream, so `stream` is refused and a UTM cell cannot be a host until a guest program carries one. `utmctl file push` and `pull` move one file through stdin and stdout, so a folder goes as one archive and is unpacked by `exec`, which needs an archive tool in the guest. The firewall of a Lima cell does not apply; a sealed UTM cell would come from a template with no network, and an open one would need the guest's own firewall rules, provisioned through `exec`.
- Windows Sandbox (`wsb`) and Hyper-V on a Windows host, the tower. Both are drivers on `Host::Machine` with `exec::SystemRunner`, which already starts Windows programs. `wsb` starts, execs in, lists and stops sandboxes, but runs one sandbox at a time and moves files only through shared folders, which a sealed cell may not have; a copy would share a scratch folder only for its length, and that rule would need care. Hyper-V does it through PowerShell: `New-VM` from a pinned disk, `Copy-VMFile` in, and `Invoke-Command -VMName` for commands and copies out, which needs a guest credential that must not travel as an argument. Hyper-V's `ExposeVirtualizationExtensions` would be its `nested_virtualization`. Neither gives a Windows guest a firewall Adytum writes today.

## Not built

- Lima 2.3's `networkOpts.hostLoopback: false`, which closes the host's loopback outside the guest on `vz`, and `--sync`. They need an upgrade from Lima 2.1.2, and the LAN still needs the guest's guard.
- An egress proxy on the host, so a cell has no network card and reaches only what the host lets through.
- Rootless containerd in a Lima cell, which would keep a gVisor escape from root in the VM.
- Container images built rather than pulled.
- An Apple `container` driver, whose only closed network is `--network none` and which installs with an administrator's password.
- Limits on a process cell's CPU, memory and disk, and a seccomp filter for bubblewrap.
- Containers under kata.
