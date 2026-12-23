//! What a Linux host's own settings do to every wall on it: the processor's
//! known flaws, swap, who may open `/dev/kvm`, and virtualization inside
//! VMs. Read from files alone; nothing is changed.

use std::path::Path;

use super::{Finding, Machine};

/// What a file said, or that it could not be read, which is never taken as
/// a good answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hardening {
    /// Each file of `/sys/devices/system/cpu/vulnerabilities` and what it
    /// says, sorted by name.
    pub vulnerabilities: Option<Vec<(String, String)>>,
    /// The swap devices and files in `/proc/swaps`.
    pub swaps: Option<Vec<String>>,
    /// `/dev/kvm`'s owner and permission bits, where there is one.
    pub kvm: Option<KvmNode>,
    /// The `nested` setting of the KVM module, where one is loaded.
    pub nested: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KvmNode {
    pub uid: u32,
    pub mode: u32,
}

/// Reads them under `root`, which is `/` but for a test.
pub(super) fn read(root: &Path) -> Hardening {
    let text = |path: &str| std::fs::read_to_string(root.join(path)).ok();
    let vulnerabilities = std::fs::read_dir(root.join("sys/devices/system/cpu/vulnerabilities")).ok().and_then(|entries| {
        let mut all = Vec::new();
        for entry in entries {
            let entry = entry.ok()?;
            all.push((entry.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(entry.path()).ok()?.trim().to_owned()));
        }
        all.sort();
        Some(all).filter(|all| !all.is_empty())
    });
    Hardening {
        vulnerabilities,
        swaps: text("proc/swaps").and_then(|t| parse_swaps(&t)),
        kvm: kvm_node(&root.join("dev/kvm")),
        nested: ["kvm_intel", "kvm_amd", "kvm"].iter().find_map(|module| text(&format!("sys/module/{module}/parameters/nested"))).and_then(|t| parse_switch(&t)),
    }
}

#[cfg(unix)]
fn kvm_node(path: &Path) -> Option<KvmNode> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(path).ok().map(|m| KvmNode { uid: m.uid(), mode: m.mode() & 0o7777 })
}

#[cfg(not(unix))]
fn kvm_node(_path: &Path) -> Option<KvmNode> {
    None
}

/// A header, then a line for each swap; text without the header is not the
/// file this expects.
fn parse_swaps(text: &str) -> Option<Vec<String>> {
    let mut lines = text.lines();
    lines.next().filter(|header| header.starts_with("Filename"))?;
    Some(lines.filter_map(|l| l.split_whitespace().next()).map(str::to_owned).collect())
}

fn parse_switch(text: &str) -> Option<bool> {
    match text.trim() {
        "Y" | "1" => Some(true),
        "N" | "0" => Some(false),
        _ => None,
    }
}

pub(super) fn findings(machine: &Machine) -> Vec<Finding> {
    let Some(host) = &machine.hardening else { return Vec::new() };
    let mut out = vec![processor(host), swap(host)];
    out.extend(host.kvm.map(kvm));
    if machine.kvm {
        out.push(nested(host));
    }
    out
}

fn processor(host: &Hardening) -> Finding {
    let id = "host-cpu";
    let Some(all) = &host.vulnerabilities else {
        return Finding::warn(
            id,
            "Could not read what the kernel says of this processor's known flaws, so whether a cell could read other memory through one is unknown.",
            "Look at /sys/devices/system/cpu/vulnerabilities; a VM's or a container's own view may hide it.",
        );
    };
    // `SMT vulnerable` within a mitigation is about sharing a core, which
    // is said apart. Any other `vulnerable` is an open flaw, whatever its
    // case: l1tf says `VMX: vulnerable` where a guest can read its host.
    let named = |is: &dyn Fn(&str) -> bool| all.iter().filter(|(_, says)| is(says)).map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ");
    let open = named(&|says| says.replace("SMT vulnerable", "").to_lowercase().contains("vulnerable"));
    let unknown = named(&|says| says.starts_with("Unknown"));
    if !open.is_empty() {
        return Finding::warn(
            id,
            format!("The kernel says this processor is open to {open}, through which a program in a cell may read memory outside it."),
            "Install current microcode and kernel updates, and leave the kernel's mitigations at their defaults (no mitigations=off on its command line).",
        );
    }
    if !unknown.is_empty() {
        return Finding::warn(
            id,
            format!("The kernel cannot say whether this processor is open to {unknown}, through which a program in a cell may read memory outside it."),
            "In a VM only its host knows: look at /sys/devices/system/cpu/vulnerabilities there. Elsewhere, install current microcode and kernel updates.",
        );
    }
    let shared = named(&|says| says.contains("SMT vulnerable"));
    let shared = if shared.is_empty() { shared } else { format!(" Two threads that share a core can still leak to each other through {shared}; turning SMT off ends that.") };
    Finding::ok(id, format!("The kernel says none of the {} processor flaws it knows is open here.{shared}", all.len()))
}

fn swap(host: &Hardening) -> Finding {
    let id = "host-swap";
    match host.swaps.as_deref() {
        None => Finding::warn(id, "Could not read whether this machine swaps.", "Run `swapon --show`; cells' memory should not reach a disk."),
        Some([]) => Finding::ok(id, "This machine has no swap, so a cell's memory never reaches a disk through it."),
        Some(swaps) => Finding::warn(
            id,
            format!("This machine swaps to {}, so what a cell holds in memory can be written there and outlive the cell.", swaps.join(", ")),
            "Turn swap off with `sudo swapoff -a` and take it out of /etc/fstab, or keep it on an encrypted disk.",
        ),
    }
}

fn kvm(node: KvmNode) -> Finding {
    let id = "host-kvm";
    let KvmNode { uid, mode } = node;
    if uid == 0 && mode & 0o002 == 0 {
        return Finding::ok(id, format!("/dev/kvm belongs to root and is not open to everyone (mode {mode:04o})."));
    }
    let why = if uid == 0 { "every user on this machine may use the kernel's hypervisor" } else { "it does not belong to root" };
    Finding::warn(
        id,
        format!("/dev/kvm has mode {mode:04o} and owner {uid}: {why}."),
        "Make it root:kvm with mode 0660, in a udev rule so it stays, and put only who runs cells in the kvm group.",
    )
}

fn nested(host: &Hardening) -> Finding {
    let id = "host-nested";
    match host.nested {
        Some(true) => Finding::ok(
            id,
            "KVM here lets VMs run VMs of their own, which gives a guest more of the kernel's hypervisor to reach. If no cell needs it, turn it off with nested=0 for kvm_intel or kvm_amd.",
        ),
        Some(false) => Finding::ok(id, "KVM here does not let VMs run VMs of their own, so a guest reaches less of the kernel's hypervisor."),
        None => Finding::warn(id, "Could not read whether KVM lets VMs run VMs of their own.", "Look at /sys/module/kvm_intel/parameters/nested or /sys/module/kvm_amd/parameters/nested."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor::Verdict;

    fn good() -> Hardening {
        Hardening {
            vulnerabilities: Some(vec![("l1tf".to_owned(), "Not affected".to_owned()), ("mds".to_owned(), "Mitigation: Clear CPU buffers; SMT vulnerable".to_owned())]),
            swaps: Some(vec![]),
            kvm: Some(KvmNode { uid: 0, mode: 0o660 }),
            nested: Some(false),
        }
    }

    fn is_warn(f: &Finding) -> bool {
        matches!(f.verdict, Verdict::Warn { .. })
    }

    #[test]
    fn an_open_processor_flaw_is_named_and_a_mitigated_one_is_not() {
        assert_eq!(processor(&good()).verdict, Verdict::Ok);
        assert!(processor(&good()).message.contains("through mds; turning SMT off"), "a mitigation's own caveat is said");
        for says in [
            "Vulnerable",
            "Vulnerable: Clear CPU buffers attempted, no microcode",
            "KVM: Vulnerable",
            "Processor vulnerable",
            // l1tf with KVM's own flush off, which is a guest reading its host.
            "Mitigation: PTE Inversion; VMX: vulnerable",
            "Mitigation: PTE Inversion; VMX: vulnerable, SMT vulnerable",
        ] {
            let host = Hardening { vulnerabilities: Some(vec![("mds".to_owned(), "Not affected".to_owned()), ("mmio_stale_data".to_owned(), says.to_owned())]), ..good() };
            let found = processor(&host);
            assert!(is_warn(&found) && found.message.contains("mmio_stale_data") && !found.message.contains("mds"), "{found:?}");
        }
    }

    #[test]
    fn a_flaw_the_kernel_cannot_judge_is_a_warning_never_a_good_answer() {
        for says in ["Unknown: Dependent on hypervisor status", "Unknown: No mitigations", "Unknown (XEN PV detected, hypervisor mitigation required)"] {
            let host = Hardening { vulnerabilities: Some(vec![("l1tf".to_owned(), "Not affected".to_owned()), ("srbds".to_owned(), says.to_owned())]), ..good() };
            let found = processor(&host);
            assert!(is_warn(&found) && found.message.contains("srbds") && !found.message.contains("l1tf"), "{found:?}");
        }
    }

    #[test]
    fn swap_is_named_where_there_is_any() {
        assert_eq!(swap(&good()).verdict, Verdict::Ok);
        let header = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n";
        assert_eq!(parse_swaps(header), Some(vec![]));
        let on = Hardening { swaps: parse_swaps(&format!("{header}/dev/dm-1 partition 8388604 0 -2\n")), ..good() };
        assert!(is_warn(&swap(&on)) && swap(&on).message.contains("/dev/dm-1"));
    }

    #[test]
    fn a_kvm_device_everyone_may_open_or_not_roots_warns() {
        for (uid, mode, fine) in [(0, 0o660, true), (0, 0o600, true), (0, 0o666, false), (1000, 0o660, false)] {
            assert_eq!(kvm(KvmNode { uid, mode }).verdict == Verdict::Ok, fine, "{uid} {mode:o}");
        }
        assert!(kvm(KvmNode { uid: 0, mode: 0o666 }).message.contains("0666"));
    }

    #[test]
    fn what_cannot_be_read_is_a_warning_never_a_good_answer() {
        let blind = Hardening::default();
        assert!(is_warn(&processor(&blind)) && is_warn(&swap(&blind)) && is_warn(&nested(&blind)));
        assert_eq!(parse_swaps("something else\n"), None);
        assert_eq!(parse_swaps(""), None);
        assert_eq!((parse_switch("Y\n"), parse_switch("0\n"), parse_switch("maybe")), (Some(true), Some(false), None));
    }

    #[test]
    fn the_files_are_read_under_the_root_given() {
        let root = std::env::temp_dir().join(format!("adytum-hardening-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let put = |path: &str, text: &str| {
            let at = root.join(path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        };
        assert_eq!(read(&root), Hardening::default(), "nothing there is nothing read");
        put("sys/devices/system/cpu/vulnerabilities/mds", "Vulnerable\n");
        put("sys/devices/system/cpu/vulnerabilities/l1tf", "Not affected\n");
        put("proc/swaps", "Filename Type Size Used Priority\n/swap.img file 1 0 -2\n");
        put("sys/module/kvm_amd/parameters/nested", "1\n");
        let got = read(&root);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(got.vulnerabilities, Some(vec![("l1tf".to_owned(), "Not affected".to_owned()), ("mds".to_owned(), "Vulnerable".to_owned())]));
        assert_eq!((got.swaps, got.nested, got.kvm), (Some(vec!["/swap.img".to_owned()]), Some(true), None));
    }
}
