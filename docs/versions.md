# Versions

What Adytum pins, and why a pin is behind the newest release. `python3 scripts/outdated.py` reads each publisher's own release list and says what is current, what is held and what is behind; it changes nothing.

- `scripts/outdated.py --verify` downloads every file `crates/adytum/pins.json` names and checks its sha256.
- `scripts/outdated.py --next` downloads the newest files and prints entries for `pins.json`, with each sha256 computed from the file.

It needs Python 3.11 or later and `git`. It exits 1 when something is behind and has no row below, and 2 when something could not be checked.

## Held

A cell is only as good as the versions its live tests ran on, so a pin that runs inside or under a cell moves after the live tests ([CONTRIBUTING.md](../CONTRIBUTING.md)) pass on the new one. They need a Mac with an M3 or later (nested virtualization), or Windows for WSL. "Newest" is as of 2026-12-23.

| Name | Pinned | Newest | Why it stays |
|---|---|---|---|
| `ubuntu-24.04` | 20260518 | 20261213 | The default image of every Lima cell. Needs `live`, `firewall`, `nest` and `desktop` on it. The boot script upgrades no packages, so a new cell starts on this image's kernel, which is the wall for containers under runc and process cells in it. |
| `gvisor` | 20261116.0 | 20261223.0 | Needs `nest`. gVisor publishes a build every week or more often, so this one is always behind by some; what matters is its age. |
| `microsandbox` | 0.8.4 | 0.8.7 | The driver speaks one version. Needs `backends` on a Mac and in a Lima cell. 0.8.7 ships the same libkrunfw file name (5.6.1). |
| `firecracker` | 1.18.0 | 1.19.0 | The driver speaks one version. Needs `backends` in a Lima cell. |
| `firecracker-rootfs` | 20261125-454a9e84e707-0 | 20261223-b7cee793f541-0 | From the same CI build as the pinned kernel. Moves with it and with Firecracker. |
| `lima` | 2.1.2 | 2.3.1 | Not a pin but the version the live tests passed on (`KNOWN_LIMA_VERSIONS`); `adytum doctor` warns about another. Lima brings the containerd and nerdctl a cell runs, so they move with it. Needs every live test. |
| `libnftables1` | 1.0.9-1build1 | 1.0.9-1ubuntu0.2 | The pinned file is the one Ubuntu 24.04 was released with, which its archive keeps. A file from the updates is deleted when the next one comes (1.0.9-1ubuntu0.1 is gone already), and WSL cells could not be made from that day. |
| `nftables` | 1.0.9-1build1 | 1.0.9-1ubuntu0.2 | As `libnftables1`. The update fixes a crash and the loading of some interval sets on recent kernels. An open WSL cell's guard loads and lists the same with both on Linux 6.18. |
| `debian:bookworm-slim` | 734a72b3d614 | 8fc23199a669 | An image only the live test `nest` uses, so it moves when that test next runs. |
| `rusqlite` | 0.41.1 | 0.44.0 | A program can link one SQLite, and XenoNet, which uses this crate, is on 0.41. Both move together. |

The guest kernel, `firecracker-kernel`, is the newest of its line, 6.1. Firecracker also supports 6.18 guests; that is a change to the driver to test, so the script does not suggest it.

## Moving a pin

1. Take the entry from `scripts/outdated.py --next`, and compare its sha256 with the publisher's list where there is one: `SHA256SUMS` beside Ubuntu's images, `checksums.sha256` on microsandbox's release, and the `.sha256.txt` beside each Firecracker archive.
2. For microsandbox and Firecracker, change the driver's `VERSION` (and Firecracker's `KERNEL`), which a test holds to `pins.json`. microsandbox's `LIBKRUNFW_VERSION` is the end of the library's file name in the archive; only the live test shows it is right, so read it with `tar tzf`.
3. Run the live tests the row names.
4. Remove the row, or correct it: a test holds its "Pinned" to what is pinned.

OpenShell has no pin. Its driver's argument lists were read against the help text of OpenShell 0.1.14, whose binary has every flag they use; no gateway was at hand, so no sandbox was made with it.

## Not scheduled

No workflow runs the script. Something is behind most weeks, so a scheduled check would nearly always be red. Run it before a release.
