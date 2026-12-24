use crate::{Arch, ImagePin};

const PINS: &str = include_str!("../../pins.json");

pub const DEFAULT_IMAGE: &str = "ubuntu-24.04";

fn all() -> Vec<(String, ImagePin)> {
    // pins.json is compiled in and checked by a test.
    let Ok(value) = serde_json::from_str::<serde_json::Value>(PINS) else { return Vec::new() };
    let Some(images) = value.get("images").and_then(serde_json::Value::as_object) else { return Vec::new() };
    images.iter().filter_map(|(name, pin)| serde_json::from_value::<ImagePin>(pin.clone()).ok().map(|p| (name.clone(), p))).collect()
}

/// A location and the digest Lima checks the download against.
pub fn image(name: &str) -> Option<ImagePin> {
    all().into_iter().find(|(n, _)| n == name).map(|(_, p)| p)
}

pub fn image_names() -> Vec<String> {
    all().into_iter().map(|(n, _)| n).collect()
}

/// A release a Lima cell installs at boot: its archive, and the sha256 the
/// guest checks it against before unpacking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasePin {
    pub version: String,
    pub location: String,
    pub digest: String,
}

/// The gVisor release a Lima cell that holds containers installs.
pub type GvisorPin = ReleasePin;

pub fn gvisor(arch: Arch) -> Option<ReleasePin> {
    release("gvisor", arch)
}

/// The microsandbox release a Lima cell that holds microsandbox cells
/// installs, the version [`crate::microsandbox::VERSION`] the driver speaks.
pub fn microsandbox(arch: Arch) -> Option<ReleasePin> {
    release("microsandbox", arch)
}

/// What a Lima cell that holds Firecracker cells installs: the release with
/// `firecracker` and `jailer`, at the version [`crate::firecracker::VERSION`]
/// the driver speaks, and the guest kernel and root file system from
/// Firecracker's own CI artifacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirecrackerPins {
    pub release: ReleasePin,
    pub kernel: ReleasePin,
    pub rootfs: ReleasePin,
}

pub fn firecracker(arch: Arch) -> Option<FirecrackerPins> {
    Some(FirecrackerPins { release: release("firecracker", arch)?, kernel: release("firecracker-kernel", arch)?, rootfs: release("firecracker-rootfs", arch)? })
}

fn release(tool: &str, arch: Arch) -> Option<ReleasePin> {
    let value = serde_json::from_str::<serde_json::Value>(PINS).ok()?;
    let gvisor = value.get(tool)?;
    let key = match arch {
        Arch::Aarch64 => "aarch64",
        Arch::X86_64 => "x86_64",
    };
    let text = |v: &serde_json::Value, k: &str| v.get(k).and_then(serde_json::Value::as_str).map(str::to_owned);
    let pin = gvisor.get(key)?;
    let (version, location, digest) = (text(gvisor, "version")?, text(pin, "location")?, text(pin, "digest")?);
    // The same checks an image pin gets.
    ImagePin::new(location.clone(), digest.clone(), arch).ok()?;
    let version_ok = !version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.');
    version_ok.then_some(ReleasePin { version, location, digest })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pin_in_the_file_parses_with_a_well_formed_digest() {
        let value: serde_json::Value = serde_json::from_str(PINS).unwrap();
        let images = value["images"].as_object().unwrap();
        assert!(!images.is_empty());
        for (name, pin) in images {
            let parsed: ImagePin = serde_json::from_value(pin.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
            let hex = parsed.digest.strip_prefix("sha256:").unwrap();
            assert_eq!(hex.len(), 64, "{name}");
            assert!(hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{name}");
            assert!(parsed.location.starts_with("https://"), "{name}: a pin is fetched over https");
        }
        assert_eq!(all().len(), images.len(), "a pin failed to load");
    }

    #[test]
    fn microsandbox_is_pinned_from_its_own_release_at_the_drivers_version() {
        for arch in [Arch::Aarch64, Arch::X86_64] {
            let pin = microsandbox(arch).unwrap();
            assert_eq!(pin.version, crate::microsandbox::VERSION);
            assert!(pin.location.starts_with(&format!("https://github.com/superradcompany/microsandbox/releases/download/v{}/microsandbox-linux-", pin.version)), "{pin:?}");
        }
    }

    #[cfg(feature = "firecracker")]
    #[test]
    fn firecracker_its_kernel_and_its_root_file_system_are_pinned_for_both_arches() {
        for (arch, word) in [(Arch::Aarch64, "aarch64"), (Arch::X86_64, "x86_64")] {
            let pins = firecracker(arch).unwrap();
            assert_eq!(pins.release.version, crate::firecracker::VERSION);
            assert_eq!(
                pins.release.location,
                format!("https://github.com/firecracker-microvm/firecracker/releases/download/v{0}/firecracker-v{0}-{word}.tgz", pins.release.version)
            );
            assert_eq!(pins.kernel.version, crate::firecracker::KERNEL);
            assert!(pins.kernel.location.ends_with(&format!("/{word}/vmlinux-{}", pins.kernel.version)), "{pins:?}");
            assert!(pins.rootfs.location.ends_with(&format!("/{word}/ubuntu-{}.squashfs", pins.rootfs.version)), "{pins:?}");
            assert!(pins.kernel.location.starts_with("https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/"), "{pins:?}");
        }
    }

    #[test]
    fn gvisor_is_pinned_for_the_default_images_arch_by_version_and_sha256() {
        let pin = gvisor(Arch::Aarch64).unwrap();
        assert!(pin.location.starts_with("https://storage.googleapis.com/gvisor/releases/release/"), "{pin:?}");
        assert!(pin.location.contains(&format!("/{}/aarch64/", pin.version)), "{pin:?}");
        assert_eq!(pin.digest.len(), "sha256:".len() + 64);
        assert_eq!(gvisor(image(DEFAULT_IMAGE).unwrap().arch).as_ref(), Some(&pin));
        assert!(gvisor(Arch::X86_64).is_none());
    }

    /// docs/versions.md says why a pin stays behind, so its rows name what is pinned now.
    #[cfg(all(feature = "doctor", feature = "firecracker"))]
    #[test]
    fn the_table_of_held_versions_names_what_is_pinned() {
        const DOC: &str = include_str!("../../../../docs/versions.md");
        let part = |location: &str, at: usize| location.split('/').nth(at).unwrap().to_owned();
        let packages = crate::wsl::packages(Arch::X86_64);
        let package = |name: &str| {
            let file = packages.iter().find_map(|p| p.location.rsplit('/').next().filter(|f| f.starts_with(&format!("{name}_")))).unwrap();
            file.split('_').nth(1).unwrap().to_owned()
        };
        let rows: Vec<(&str, &str)> = DOC
            .lines()
            .filter_map(|line| {
                let mut cells = line.strip_prefix("| `")?.split(" | ");
                Some((cells.next()?.trim_end_matches('`'), cells.next()?))
            })
            .collect();
        assert!(!rows.is_empty(), "the table was not found");
        for (name, pinned) in rows {
            let now = match name {
                DEFAULT_IMAGE => part(&image(name).unwrap().location, 5).replace("release-", ""),
                "gvisor" => gvisor(Arch::Aarch64).unwrap().version,
                "microsandbox" => crate::microsandbox::VERSION.to_owned(),
                "firecracker" => crate::firecracker::VERSION.to_owned(),
                "firecracker-rootfs" => part(&firecracker(Arch::X86_64).unwrap().rootfs.location, 5),
                "lima" => crate::doctor::KNOWN_LIMA_VERSIONS.join(", "),
                "nftables" | "libnftables1" => package(name),
                // The lock file and the live tests hold these.
                "rusqlite" | "debian:bookworm-slim" => continue,
                other => panic!("{other} has a row, and this test does not know where it is pinned"),
            };
            assert_eq!(pinned, now, "{name}");
        }
    }

    #[test]
    fn the_default_image_is_pinned() {
        assert!(image(DEFAULT_IMAGE).is_some());
        assert!(image("nonesuch").is_none());
        assert!(image_names().contains(&DEFAULT_IMAGE.to_owned()));
    }
}
