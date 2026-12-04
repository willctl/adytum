//! What a cell keeps out, said plainly, so `adytum ls --json` and the
//! library tell a caller which backend a cell uses, what it isolates and
//! what it does not. docs/design.md says why each answer holds.

use serde::Serialize;

use crate::{CellSpec, Kind, Runtime};

/// What stands between a program in the cell and this machine's kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Boundary {
    /// A VM: the program runs on a kernel of its own, behind a hypervisor.
    Hypervisor,
    /// gVisor: the program's system calls meet a kernel in user space, in a
    /// VM.
    UserSpaceKernel,
    /// Namespaces or a sandbox profile on a kernel the cell shares: with
    /// this machine for a process cell, with its parent VM for a container
    /// under runc.
    SharedKernel,
    /// Set by a tool Adytum drives but does not configure.
    External,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Isolation {
    /// What runs the cell.
    pub backend: &'static str,
    pub boundary: Boundary,
    /// Who its commands run as.
    pub user: &'static str,
    /// What network it has.
    pub network: &'static str,
    /// Whether it reaches this machine's loopback services, and why not.
    pub host_loopback: &'static str,
    /// Whether it reaches the LAN, and why not.
    pub lan: &'static str,
    /// What of this machine's files it can read or write.
    pub files: &'static str,
    /// What the backend does not promise.
    pub gaps: &'static [&'static str],
}

const LIMA_GAPS: &[&str] =
    &["A flaw in the hypervisor reaches this machine.", "Root in the VM can lift its firewall; commands run as root only when the caller asks for it.", "It reaches the internet."];

const GVISOR_GAPS: &[&str] =
    &["A flaw in gVisor gives root in the parent VM, and root there can lift the parent's firewall.", "Its CPUs and memory are limits inside the parent, not reservations."];

const RUNC_GAPS: &[&str] = &[
    "It shares its parent VM's kernel: a kernel flaw gives root in the parent VM, which can lift the parent's firewall.",
    "Its CPUs and memory are limits inside the parent, not reservations.",
];

const DOCKER_GAPS: &[&str] = &["It runs on docker's own kernel, which on Linux is this machine's: a flaw in gVisor or that kernel reaches docker's host."];

const MICROSANDBOX_GAPS: &[&str] = &[
    "A flaw in libkrun or the hypervisor reaches its host.",
    "Its network policy runs in microsandbox's process on its host, as the user who runs it.",
    "microsandbox is before 1.0; Adytum pins the version it was tested on.",
];

const FIRECRACKER_GAPS: &[&str] = &[
    "A flaw in Firecracker or KVM reaches the Lima cell it runs in, as the jailer's unprivileged user in a chroot of its own.",
    "Its network rules run in the Lima cell, so root in that cell can lift them; root in the Firecracker guest cannot.",
    "It reaches the internet.",
];

const WSL_GAPS: &[&str] = &[
    "Every WSL distro on this machine runs in one VM on one kernel: root in any of them, this cell's included, is root over all of them, and can lift this cell's guard, mount this machine's drives and reach the other distros' disks.",
    "Anyone who can run wsl.exe as the user who runs Adytum is root in the cell with no password.",
    "The guard and the sandbox cover the commands Adytum runs; a process started with wsl.exe some other way has neither.",
    "A flaw in the WSL VM's kernel reaches every distro, and a flaw in Hyper-V reaches this machine.",
    "Its CPUs and memory are the WSL VM's, shared with every distro.",
];

const WSL_OPEN_GAPS: &[&str] = &[
    "Every WSL distro on this machine runs in one VM on one kernel: root in any of them, this cell's included, is root over all of them, and can lift this cell's guard, mount this machine's drives and reach the other distros' disks.",
    "Anyone who can run wsl.exe as the user who runs Adytum is root in the cell with no password.",
    "The guard and the sandbox cover the commands Adytum runs; a process started with wsl.exe some other way has neither.",
    "It shares the WSL VM's network namespace with every distro, so it can reach their abstract unix sockets.",
    "WSL forwards the ports it listens on to this machine's loopback.",
    "A flaw in the WSL VM's kernel reaches every distro, and a flaw in Hyper-V reaches this machine.",
    "Its CPUs and memory are the WSL VM's, shared with every distro.",
];

const BUBBLEWRAP_GAPS: &[&str] = &[
    "It shares its host's kernel: a kernel flaw is a way out.",
    "It filters no system calls beyond what an unprivileged user namespace allows.",
    "It can read its host's /usr and /etc.",
    "Nothing limits its CPU, memory or disk.",
];

impl CellSpec {
    /// What this cell keeps out, for its kind, its seal and where it runs.
    pub fn isolation(&self) -> Isolation {
        let nested = self.parent.is_some();
        match &self.kind {
            Kind::Lima(_) => Isolation {
                backend: "Lima VM (Apple Virtualization framework)",
                boundary: Boundary::Hypervisor,
                user: "cell, an unprivileged guest user with no sudo",
                network: "the internet, and its named network if it has one",
                host_loopback: "closed by the cell's nftables firewall, loaded at boot before any command runs",
                lan: "closed by the same firewall, which drops the private ranges",
                files: if self.sealed { "none of this machine's; only what is copied in" } else { "the folders its spec mounts, and what is copied in" },
                gaps: LIMA_GAPS,
            },
            Kind::Container(options) if nested => Isolation {
                backend: if options.runtime == Runtime::Gvisor { "OCI container under gVisor, in a Lima cell" } else { "OCI container under runc, in a Lima cell" },
                boundary: if options.runtime == Runtime::Gvisor { Boundary::UserSpaceKernel } else { Boundary::SharedKernel },
                user: "uid 1000 with no capabilities and no way to gain one",
                network: if self.sealed { "none" } else { "its parent's network, behind the parent's firewall" },
                host_loopback: if self.sealed { "closed: it has no network" } else { "closed by the parent Lima cell's firewall" },
                lan: if self.sealed { "closed: it has no network" } else { "closed by the parent Lima cell's firewall" },
                files: "none of this machine's; only what is copied in",
                gaps: if options.runtime == Runtime::Gvisor { GVISOR_GAPS } else { RUNC_GAPS },
            },
            Kind::Container(_) => Isolation {
                backend: "OCI container under gVisor, through docker on this machine",
                boundary: Boundary::UserSpaceKernel,
                user: "uid 1000 with no capabilities and no way to gain one",
                network: "none",
                host_loopback: "closed: it has no network",
                lan: "closed: it has no network",
                files: "none of this machine's; only what is copied in",
                gaps: DOCKER_GAPS,
            },
            Kind::OpenShell => Isolation {
                backend: "OpenShell sandbox",
                boundary: Boundary::External,
                user: "the sandbox's own user",
                network: "what the sandbox's policy allows",
                host_loopback: "as the sandbox's policy says",
                lan: "as the sandbox's policy says",
                files: "only what is uploaded",
                gaps: &["OpenShell's gateway and policy decide what is isolated; Adytum does not configure them."],
            },
            Kind::Microsandbox(_) => Isolation {
                backend: if nested { "microsandbox microVM (libkrun, KVM), in a Lima cell" } else { "microsandbox microVM (libkrun)" },
                boundary: Boundary::Hypervisor,
                user: "uid 1000; root only when the caller asks for it",
                network: if self.sealed {
                    "none: microsandbox denies all its traffic outside the guest"
                } else {
                    "the public internet only, through microsandbox's network stack outside the guest"
                },
                host_loopback: if self.sealed {
                    "closed: it has no network"
                } else {
                    "closed by microsandbox's network policy, outside the guest, so root in the cell cannot lift it"
                },
                lan: if self.sealed { "closed: it has no network" } else { "closed by the same policy, which denies the private, link-local and metadata ranges" },
                files: "none of this machine's; only what is copied in",
                gaps: MICROSANDBOX_GAPS,
            },
            Kind::Firecracker => Isolation {
                backend: "Firecracker microVM (KVM) under its jailer, in a Lima cell",
                boundary: Boundary::Hypervisor,
                user: "cell, uid 1000 with no sudo and a locked root password; root only when the caller asks for it",
                network: if self.sealed {
                    "none: the microVM has no network card"
                } else {
                    "the internet, through a TAP device in a network namespace of its own in the Lima cell"
                },
                host_loopback: if self.sealed { "closed: it has no network" } else { "closed by nftables in its namespace, outside the guest, and by the Lima cell's firewall" },
                lan: if self.sealed { "closed: it has no network" } else { "closed by the same rules, which drop the private, carrier, link-local and loopback ranges" },
                files: "none of this machine's; only what is copied in",
                gaps: FIRECRACKER_GAPS,
            },
            Kind::Wsl(_) => Isolation {
                backend: "WSL 2 distro (Hyper-V), one of the distros in this machine's WSL VM",
                boundary: Boundary::Hypervisor,
                user: "cell, a uid of its own with no sudo, in a systemd unit with no capabilities and no vsock; root only when the caller asks for it",
                network: if self.sealed {
                    "none: a network namespace of its own with only its loopback, and its uid may send nothing"
                } else {
                    "the internet over IPv4, through WSL's network"
                },
                host_loopback: if self.sealed {
                    "closed: it has no network"
                } else {
                    "closed by an nftables guard on the cell's uid, loaded as root before every command, in the network namespace every WSL distro shares; root in any WSL distro can lift it"
                },
                lan: if self.sealed {
                    "closed: it has no network"
                } else {
                    "closed by the same guard, which drops the private, carrier, link-local and loopback ranges and all IPv6"
                },
                files: "none of this machine's: its drives are not mounted, and its commands may not open vsock, the channel WSL serves them over; only what is copied in",
                gaps: if self.sealed { WSL_GAPS } else { WSL_OPEN_GAPS },
            },
            Kind::Bubblewrap => Isolation {
                backend: if nested { "bubblewrap namespaces, in a Lima cell" } else { "bubblewrap namespaces, on this machine" },
                boundary: Boundary::SharedKernel,
                user: "uid 1000 in a user namespace of its own, mapped to an unprivileged user",
                network: "none: a network namespace with only its own loopback",
                host_loopback: "closed: it has no network",
                lan: "closed: it has no network",
                files: "its host's /usr and /etc read-only; reads and writes only its own home and tmp",
                gaps: BUBBLEWRAP_GAPS,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CellName, ContainerOptions, Resources};

    fn spec(kind: Kind, parent: Option<&str>, sealed: bool) -> CellSpec {
        CellSpec {
            name: "adytum-i".parse().unwrap(),
            kind,
            parent: parent.map(|p| p.parse::<CellName>().unwrap()),
            wall: "wall_a".parse().unwrap(),
            resources: Resources::default(),
            ports: vec![],
            mounts: vec![],
            sealed,
            network: None,
            clone_from: None,
        }
    }

    #[test]
    fn each_kind_says_what_stands_between_it_and_the_kernel() {
        assert_eq!(spec(Kind::Bubblewrap, None, true).isolation().boundary, Boundary::SharedKernel);
        assert_eq!(spec(Kind::Bubblewrap, Some("adytum-h"), true).isolation().backend, "bubblewrap namespaces, in a Lima cell");
        let image = format!("a@sha256:{}", "0".repeat(64)).parse().unwrap();
        let mut options = ContainerOptions::new(image);
        assert_eq!(spec(Kind::Container(options.clone()), Some("adytum-h"), false).isolation().boundary, Boundary::UserSpaceKernel);
        options.runtime = Runtime::Runc;
        assert_eq!(spec(Kind::Container(options), Some("adytum-h"), false).isolation().boundary, Boundary::SharedKernel);
    }

    #[test]
    fn an_open_microsandbox_cell_is_closed_outside_its_guest() {
        let image = format!("a@sha256:{}", "0".repeat(64)).parse().unwrap();
        let open = spec(Kind::Microsandbox(crate::MicrosandboxOptions { image }), None, false).isolation();
        assert_eq!(open.boundary, Boundary::Hypervisor);
        assert!(open.host_loopback.contains("outside the guest") && open.network.contains("public internet"), "{open:?}");
    }

    #[test]
    fn a_firecracker_cell_is_a_vm_closed_outside_its_guest() {
        let open = spec(Kind::Firecracker, Some("adytum-h"), false).isolation();
        assert_eq!(open.boundary, Boundary::Hypervisor);
        assert!(open.host_loopback.contains("outside the guest") && open.network.contains("internet"), "{open:?}");
        let sealed = spec(Kind::Firecracker, Some("adytum-h"), true).isolation();
        assert!(sealed.network.starts_with("none") && sealed.lan.starts_with("closed"), "{sealed:?}");
    }

    #[test]
    fn a_wsl_cell_says_root_in_any_distro_can_lift_its_guard() {
        let rootfs = crate::ImagePin::new("https://example.test/r.wsl".into(), format!("sha256:{}", "0".repeat(64)), crate::Arch::X86_64).unwrap();
        let open = spec(Kind::Wsl(crate::WslOptions { rootfs: rootfs.clone() }), None, false).isolation();
        assert_eq!(open.boundary, Boundary::Hypervisor);
        assert!(open.host_loopback.contains("root in any WSL distro can lift it"), "{open:?}");
        assert!(open.gaps.iter().any(|g| g.contains("abstract unix sockets")) && open.gaps.iter().any(|g| g.contains("loopback")), "{open:?}");
        let sealed = spec(Kind::Wsl(crate::WslOptions { rootfs }), None, true).isolation();
        assert!(sealed.network.starts_with("none") && sealed.files.contains("vsock"), "{sealed:?}");
        assert!(sealed.gaps.iter().any(|g| g.contains("root over all of them")), "{sealed:?}");
    }

    #[test]
    fn a_process_cell_says_it_has_no_network_and_names_its_gaps() {
        for parent in [None, Some("adytum-h")] {
            let iso = spec(Kind::Bubblewrap, parent, true).isolation();
            assert!(iso.network.starts_with("none"), "{iso:?}");
            assert!(iso.gaps.iter().any(|g| g.contains("kernel")), "{iso:?}");
            let json = serde_json::to_value(&iso).unwrap();
            assert_eq!(json["boundary"], "shared_kernel");
        }
    }
}
