# Adytum

Adytum makes sealed cells on one machine. A cell is a Lima VM, a microsandbox microVM, a Firecracker microVM, a container inside a Lima VM, a WSL distro on Windows, or a process cell: a folder whose commands each run in a bubblewrap sandbox, on Linux or in a Lima cell. Every cell is behind a wall: a label that keeps it apart from cells with other labels. Programs in a cell cannot reach the host, run as an unprivileged user, and get files only through a copy you start. Every cell says which backend runs it and what it does and does not isolate. Adytum is a Rust library and a command, `adytum`.

## Install

You need Rust, and [Lima](https://lima-vm.io) 2.1.2 for VM cells. bubblewrap cells need [bubblewrap](https://github.com/containers/bubblewrap) 0.8 or later on Linux, or a Lima cell made with `--bubblewrap`; microsandbox cells need [microsandbox](https://github.com/superradcompany/microsandbox) 0.8.4's `msb` on PATH (and KVM on Linux), or a Lima cell made with `--microsandbox --nested-virtualization`; Firecracker cells need a Lima cell made with `--firecracker --nested-virtualization`, which installs Firecracker itself. WSL cells need Windows with WSL 2 (`wsl --install --no-distribution`) on x86_64.

```text
sh scripts/install.sh
adytum doctor
```

`scripts/install.sh` builds with the Rust that `rust-toolchain.toml` pins, through rustup, whatever `cargo` comes first on PATH, and installs `adytum` in `~/.local/bin`. `adytum --version` names the commit it was built from. `adytum doctor` says which build it is and whether the `adytum` on PATH is the same one, what is missing, each problem with its fix, which kinds of cell this machine can make, and whether this Mac can run VMs inside cells. Adytum keeps its ledger and its own Lima folder under `~/.adytum`, or under `ADYTUM_HOME`, so it never sees the VMs in Lima's default folder.

## The command

```text
adytum create adytum-web --sealed --wall wall_work --port 18080:80 --disk 20
adytum start adytum-web
adytum exec adytum-web -- uname -a
adytum cp ./site adytum-web:/home/cell/site      # or adytum-web:site, under the cell's home
adytum cp adytum-web:/home/cell/out.log ./out.log
adytum cp --owner root ./unit adytum-web:/etc/systemd/system/web.service
adytum clone adytum-web adytum-web2      # the source must be stopped
adytum ls
adytum stop adytum-web && adytum rm adytum-web
```

A cell can run inside another. A Lima cell made with `--containers` runs containerd, and holds container cells:

```text
adytum create adytum-box --sealed --containers
adytum create adytum-job --kind container --parent adytum-box \
  --image docker.io/library/alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f
adytum start adytum-job                  # starts adytum-box first if it is stopped
adytum exec adytum-job -- id -u          # 1000, with no capabilities
adytum ls                                # adytum-job is indented under adytum-box
adytum rm adytum-box                     # removes adytum-job first
```

A container cell keeps its parent's wall, is sealed when its parent is, and gets its parent's CPUs and memory unless given less. Its image is pinned by digest. It runs under gVisor, which gives it a kernel of its own, as user 1000 with every capability dropped and no way to gain one, and a sealed one has no network. It publishes no ports and mounts nothing. `--runtime runc` runs an open container on its parent's kernel instead. Without `--parent` a container cell runs through `docker` on this machine, and must be sealed, since a network there reaches this machine.

`--network net-x` puts a cell on a LAN with the other cells behind its wall that name the same network: a Lima `user-v2` switch for Lima cells on this machine, and a bridge inside the parent for open containers in one Lima cell. Two names, or one name behind two walls, are two LANs that cannot reach each other. A Lima cell reaches its own containers on every network inside it, so a service it runs, such as a relay, answers all of them. Lima's switch carries no multicast, so mDNS works between containers in one Lima cell and not between Lima cells.

A microsandbox cell is a microVM from an image pinned by digest. An open one reaches the public internet and nothing on this machine or its LAN, closed by microsandbox's network stack outside the guest; a sealed one has no network:

```text
adytum create adytum-vm --kind microsandbox \
  --image docker.io/library/alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f
adytum start adytum-vm && adytum exec adytum-vm -- id -u      # 1000
```

A Firecracker cell is a microVM in a Lima cell made with `--firecracker --nested-virtualization`, from a kernel and root file system pinned by sha256, started by Firecracker's jailer as an unprivileged user in a chroot of its own. Commands run as `cell` (uid 1000), with no sudo and root's password locked, through an agent in the guest over vsock. An open one reaches the internet, and nothing on this machine, its LAN or the Lima cell, closed by nftables in a network namespace of its own outside the guest; a sealed one has no network card:

```text
adytum create adytum-fc --nested-virtualization --firecracker --cpus 4 --memory 4096 --disk 20
adytum create adytum-micro --kind firecracker --parent adytum-fc --cpus 1 --memory 512 --disk 4
adytum start adytum-micro && adytum exec adytum-micro -- id -un    # cell
```

On Windows, a WSL cell is a WSL 2 distro of its own, imported from an Ubuntu 24.04 root file system pinned by sha256, with the Windows drives, Windows programs and graphical apps turned off. Commands run as `cell`, with a uid of its own and no sudo, in a systemd sandbox with no capabilities. An open one reaches the internet, and nothing on this machine or its LAN, through an nftables guard in the distro that matches the cell's uid; a sealed one has no network. Every WSL distro shares one VM and one kernel, so root in any of them can lift the guard, and anyone who can run `wsl.exe` as you is root in the cell:

```text
adytum create adytum-win --kind wsl
adytum start adytum-win && adytum exec adytum-win -- id -un    # cell
```

A sealed container, microsandbox or Firecracker cell can be given a few places to reach, and nothing else, while `adytum egress` runs:

```text
adytum egress adytum-py --allow pypi.org:443 --allow files.pythonhosted.org:443
adytum exec adytum-py -- env HTTPS_PROXY=http://127.0.0.1:3128 pip download six
```

The cell still has no network. A program on its own loopback carries each connection to `adytum` on this machine, which connects only to the hosts and ports named, never to this machine, a private address or a cloud's metadata, and writes one line for each refusal in `~/.adytum/egress/<cell>.jsonl`, where the cell cannot reach it. A model provider's API is refused unless you pass `--allow-model-api`, since a call to one can fetch from and send to anywhere. The image needs `python3`. [The design](docs/design.md#egress) says what each kind of cell can reach and what an allowlist cannot stop.

A process cell is a folder and a sandbox around each command, with no network at all, so it is always sealed and starts at once:

```text
adytum exec adytum-tool -- pwd                     # its home, the one place it may write
adytum create adytum-box --sealed --bubblewrap     # a Lima cell that holds bubblewrap cells
adytum create adytum-build --kind bubblewrap --parent adytum-box
adytum exec adytum-build -- id -u                  # 1000, in a user namespace of its own
```

A bubblewrap cell runs as uid 1000 in namespaces of its own, sees `/usr` and `/etc` read-only and its own folder at `/home/cell`, and its processes end with its command. It shares the host's kernel, which a VM does not. A bubblewrap cell runs on Linux directly, or in a Lima cell made with `--bubblewrap`.

`adytum ls --json` says for every cell what isolates it: its backend, its boundary (`hypervisor`, `user_space_kernel` or `shared_kernel`), its user, its network, how its host's loopback and LAN are closed, what files it can touch, and its gaps. [Backends](docs/backends.md) ranks the open-source isolation tools on macOS and Linux and says why these.

`adytum verify <cell>` tests that wall on a running cell instead of saying what it should be, from inside the cell and from its host:

```text
adytum verify adytum-build
```

It prints a line for each check with `pass`, `fail` or `n/a` and what it saw: the cell's kernel, a file made on the host for the check, egress to public addresses, model providers' APIs and cloud metadata services, container runtime sockets, variables named as a provider's credential (names only), capabilities, `NoNewPrivs`, seccomp, Firecracker's jail, and host networking. `--json` gives `{"name", "ok", "checks": [{"code", "verdict", "checked", "evidence"}]}`. It exits 1 when a check failed or could not be made (`"checked": false`), and refuses a cell that is not running. Verify a cell before it runs anything you do not trust, since programs in it answer half the questions. A pass is a minimum, not proof that nothing gets out. [The design](docs/design.md#verifying-a-cell) lists what each check covers.

`--cpus`, `--memory` (MiB) and `--disk` (GiB) size a Lima or Firecracker cell; a container or microsandbox cell takes no `--disk`, since it writes to its parent's. A Firecracker cell's disk is a file in its parent, so it fits in the parent's. A cell is 2 CPUs, 2048 MiB and 10 GiB unless told otherwise, and a cell in a cell is its parent's size.

`--nested-virtualization` on a Lima cell lets programs in it run VMs of their own, on a Mac with an M3 or later chip and macOS 15 or later.

`--desktop` on a Lima cell gives its user a 1280x800 display at `DISPLAY=:99`, a window manager, and two folders: `~/Inbox` for files coming in and `~/Downloads` for files going out. `adytum view <cell>` shows it: it prints a `vnc://127.0.0.1:<port>` address and a password for that view alone, carries each connection through the cell's stream, and stops the screen share on Ctrl-C. Nothing listens beyond the loopback of either machine.

On a Mac, `adytum view <cell> --open` opens the screen signed in, with no password to type: it starts the cell if it is stopped, hands Screen Sharing the view's address and password, and ends when the window is closed. Command acts as Control in it, and Command-V pastes what was last copied on the Mac. `adytum app <cell> --label "Shop browser"` makes a Mac app in `~/Applications` that does the same with a double-click.

```text
adytum screen adytum-ff shot now.png         # the whole screen
adytum screen adytum-ff click 640 400        # --double, --button right
adytum screen adytum-ff key ctrl+l           # xdotool key names
printf %s 'example.com' | adytum screen adytum-ff type
adytum screen adytum-ff wait                 # until the screen stops changing
pbpaste | adytum clipboard adytum-ff set     # 3 pastes or 60 s, then empty
adytum cp ./report.pdf adytum-ff:            # lands in ~/Inbox
adytum cp adytum-ff:Downloads/invoice.pdf .  # a path under the cell's home
adytum browser adytum-ff snapshot            # the page, with a ref per element
adytum browser adytum-ff click '{"ref":"e12"}'  # at the screen, as a person
adytum mcp adytum-ff                         # all of it, as an MCP server on stdio
```

While a person is connected through `adytum view`, `adytum screen` input is refused with `screen_in_use`, unless `--shared` says the two are working together; `adytum screen <cell> status` says whether someone is viewing. Typed text and clipboard text go in on stdin, never as arguments. A desktop cell made before the window manager and screen tools were part of the desktop gets them from `adytum screen <cell> setup`. [The Firefox recipe](docs/recipes/firefox.md) puts Firefox in a desktop cell as a normal browser, driven through the Adytum hand (an extension the owner sees at work) and at the screen, with `adytum browser`, and [operating a cell](docs/operating.md) says how a person and an agent share one.

`adytum exec --root` runs a command as root, for provisioning. `adytum exec --detach` starts a command in a Lima cell as a systemd unit of its own and returns, for a program that keeps running, such as a browser: a plain `exec` waits until every process that holds its output has ended. `adytum exec --timeout 600` gives the command 600 seconds from its start; if it still runs then, Adytum stops the cell, with everything in it, and exits with 1.

`adytum exec` forwards its stdin to the command when stdin is not a terminal, and shows the command's output as it comes, so `tar -c -f - ./t | adytum exec adytum-web -- tar -x -f - -C /home/cell` unpacks in the cell without a file on the way.

Cell names are `adytum-` and lowercase letters, digits and dashes. Every command takes `--json` and then prints one JSON object; an error is `{"error": {"code", "message", "fix"}}`. The exit code is 0 when it worked, 1 when it was refused or failed, and 2 when the command line was wrong; `adytum exec` exits with the command's own code.

## The library

`Cells` is the one way to change a cell's life, so the ledger always knows what exists. It gets each cell's driver from `Drivers`: `SystemDrivers` runs Lima on this machine, containers in Lima cells, microsandbox cells here and in Lima cells, Firecracker cells in Lima cells, bubblewrap cells on Linux and in Lima cells, and WSL cells on Windows. The features are `lima`, `container`, `microsandbox`, `firecracker`, `bubblewrap` and `wsl` (all on by default), `openshell` for a driver for OpenShell sandboxes, `doctor` for the setup checks, and `testing` for a fake driver and a fake runner.

```rust,no_run
use std::sync::Arc;

use adytum::lima::{self, lima_home_in};
use adytum::{CellSpec, Cells, ContainerOptions, ExecOpts, Kind, LimaOptions, Resources, SystemDrivers};

#[tokio::main]
async fn main() -> adytum::Result<()> {
    let home = adytum::home().expect("HOME is set");
    let cells = Cells::open(&home, Arc::new(SystemDrivers::new(lima_home_in(&home))))?;
    cells.reconcile().await?;
    let image = lima::image(lima::DEFAULT_IMAGE).expect("the default image is pinned");
    let vm = CellSpec {
        name: "adytum-demo".parse()?,
        kind: Kind::Lima(LimaOptions { containers: true, ..LimaOptions::new(image) }),
        parent: None,
        wall: "wall_demo".parse()?,
        resources: Resources::default(),
        ports: vec![],
        mounts: vec![],
        sealed: true,
        network: None,
        clone_from: None,
    };
    cells.create(&vm).await?;
    let image = "docker.io/library/alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f".parse()?;
    let job = CellSpec { name: "adytum-demo-job".parse()?, kind: Kind::Container(ContainerOptions::new(image)), parent: Some(vm.name.clone()), ..vm.clone() };
    cells.create(&job).await?;
    cells.start(&job.name).await?;
    let out = cells.driver_of(&job.name)?.exec(&job.name, &["id".into(), "-u".into()], ExecOpts::default()).await?;
    print!("{}", out.stdout_lossy());
    cells.remove(&vm.name).await
}
```

## Limits

- Lima cells use the `vz` VM type, so the host is a Mac. A Lima cell cannot run inside another cell yet, and there is no Apple `container`, UTM, Windows Sandbox or Hyper-V driver; [backends](docs/backends.md#next) and [the design](docs/design.md#kinds-to-come) say what each would take.
- A process cell shares its host's kernel, has no network, and has no limit on CPU, memory or disk. It has no seccomp filter either, so `adytum verify` fails it on `seccomp`.
- A VM is a strong wall, not a perfect one: a flaw in the hypervisor reaches the host. A container is a weaker wall than a VM: a flaw in gVisor, or in the parent's kernel for a container under runc, gives root in the parent VM, and root there can lift the parent's firewall and reach the host's loopback.
- A wall is a label. Adytum keeps walls apart and never learns what one means, so who may use a wall is decided by whatever drives Adytum.
- Adytum acts for the person who runs it. Anyone who can run commands as you can run `adytum` as you.
- A cell has no IPv6 and reaches the internet, unless it is a sealed container, microsandbox, Firecracker or WSL cell, which has no network. A sealed Lima cell reaches the internet too. The firewall closes the host, private networks and cloud metadata, not the internet.
- A VM needs about 20 GiB free where `ADYTUM_HOME` lives.

[The design](docs/design.md) says what Adytum promises and why. To work on Adytum, see [CONTRIBUTING.md](CONTRIBUTING.md).
