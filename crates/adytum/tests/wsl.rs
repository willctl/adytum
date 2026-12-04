//! The WSL driver against a fake runner: what `wsl` is asked, what is
//! refused before anything runs, and what its answers become.

#![expect(clippy::unwrap_used, reason = "the helpers here fail where they stand, as a test does")]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use adytum::testing::{failed, ok, Call, FakeRunner};
use adytum::wsl::{self, cell_uid, parse_list, run_script, wsl_conf, Wsl, RUN};
use adytum::{Arch, CellId, CellName, CellSpec, CellState, Driver, Error, ExecOpts, GuestUser, ImagePin, Kind, Port, RefusalCode, Resources, WslOptions};
use sha2::{Digest, Sha256};

const ID: CellId = CellId::from_bytes([7; 16]);
const ROOTFS: &[u8] = b"a root file system";
const PACKAGE: &[u8] = b"a package";

fn name() -> CellName {
    "adytum-test-w".parse().unwrap()
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    })
}

fn pin(file: &str, bytes: &[u8]) -> ImagePin {
    ImagePin::new(format!("https://example.test/{file}"), format!("sha256:{}", digest(bytes)), Arch::X86_64).unwrap()
}

fn spec(sealed: bool) -> CellSpec {
    CellSpec {
        name: name(),
        kind: Kind::Wsl(WslOptions { rootfs: pin("rootfs.wsl", ROOTFS) }),
        parent: None,
        wall: "wall_test".parse().unwrap(),
        resources: Resources::default(),
        ports: vec![],
        mounts: vec![],
        sealed,
        network: None,
        clone_from: None,
    }
}

fn strs(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

/// A folder of its own for each test, with the pinned files already
/// downloaded unless `cached` is false.
fn root(test: &str, cached: bool) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("adytum-wsl-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let images = dir.join("images");
    std::fs::create_dir_all(&images).unwrap();
    if cached {
        std::fs::write(images.join(format!("{}-rootfs.wsl", digest(ROOTFS))), ROOTFS).unwrap();
        std::fs::write(images.join(format!("{}-nft.deb", digest(PACKAGE))), PACKAGE).unwrap();
    }
    dir
}

/// `wsl --list --verbose` answers with `listing`; everything else succeeds.
fn wsl_answering(listing: &'static str) -> Arc<FakeRunner> {
    Arc::new(FakeRunner::new(move |call: &Call| if call.argv.get(1).map(String::as_str) == Some("--list") { ok(listing) } else { ok("") }))
}

fn listing(state: &str) -> &'static str {
    match state {
        "Running" => "  NAME             STATE           VERSION\n* Ubuntu           Running         2\n  adytum-test-w    Running         2\n",
        "Stopped" => "  NAME             STATE           VERSION\n* Ubuntu           Running         2\n  adytum-test-w    Stopped         2\n",
        _ => "  NAME             STATE           VERSION\n* Ubuntu           Running         2\n",
    }
}

fn driver(runner: &Arc<FakeRunner>, root: &Path) -> Wsl {
    Wsl::new(runner.clone(), PathBuf::from("wsl"), root.to_path_buf(), Arch::X86_64, vec![pin("nft.deb", PACKAGE)])
}

/// A cell's folder as a create leaves it.
fn made(root: &Path, id: &CellId) {
    let dir = root.join("adytum-test-w");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(wsl::ID_FILE), format!("{id}\n")).unwrap();
    std::fs::write(dir.join(wsl::DISK_FILE), b"disk").unwrap();
}

fn in_cell(rest: &[&str]) -> Vec<String> {
    [strs(&["wsl", "--distribution", "adytum-test-w", "--user", "root", "--cd", "/", "--exec"]), strs(rest)].concat()
}

#[tokio::test]
async fn what_a_wsl_cell_cannot_keep_is_refused_before_anything_runs() {
    let dir = root("refusals", true);
    let loopback = std::net::IpAddr::from([127, 0, 0, 1]);
    let mut cases: Vec<(&str, CellSpec)> = Vec::new();
    let mut s = spec(false);
    s.ports = vec![Port { guest: 80, host: 8080, bind: loopback }];
    cases.push(("ports", s));
    let mut s = spec(false);
    s.mounts = vec![adytum::Mount { source: "/tmp".into(), target: "/mnt/h".into(), writable: false }];
    cases.push(("mounts", s));
    let mut s = spec(false);
    s.network = Some("net-a".parse().unwrap());
    cases.push(("a named network", s));
    let mut s = spec(true);
    s.clone_from = Some("adytum-test-x".parse().unwrap());
    cases.push(("a clone", s));
    for resources in [Resources { cpus: 4, ..Resources::default() }, Resources { memory_mib: 512, ..Resources::default() }, Resources { disk_gib: 20, ..Resources::default() }] {
        let mut s = spec(true);
        s.resources = resources;
        cases.push(("a size", s));
    }
    let mut s = spec(true);
    s.kind = Kind::Wsl(WslOptions { rootfs: ImagePin::new("https://example.test/a.wsl".into(), format!("sha256:{}", digest(ROOTFS)), Arch::Aarch64).unwrap() });
    cases.push(("another architecture", s));
    let mut s = spec(true);
    s.parent = Some("adytum-test-p".parse().unwrap());
    cases.push(("a parent", s));
    for (what, s) in cases {
        let runner = wsl_answering(listing("none"));
        assert!(matches!(driver(&runner, &dir).create(&s, &ID).await, Err(Error::Unsupported { .. })), "{what}");
        assert!(runner.calls().is_empty(), "{what}: nothing runs");
        assert!(!dir.join("adytum-test-w").exists(), "{what}: no folder");
    }
    let runner = wsl_answering(listing("none"));
    let bare = Wsl::new(runner.clone(), PathBuf::from("wsl"), dir.clone(), Arch::X86_64, vec![]);
    assert!(matches!(bare.create(&spec(true), &ID).await, Err(Error::Unsupported { .. })), "no pinned nftables, no guard");
    assert_eq!(runner.calls(), []);
}

#[tokio::test]
async fn a_name_wsl_already_has_is_refused_as_taken_and_nothing_is_imported() {
    let dir = root("taken", true);
    let runner = wsl_answering(listing("Stopped"));
    match driver(&runner, &dir).create(&spec(true), &ID).await {
        Err(Error::Refused(r)) => assert_eq!(r.code, RefusalCode::NameTaken),
        other => panic!("{other:?}"),
    }
    assert!(!runner.argv().iter().any(|a| a.contains(&"--import".to_owned())));
    assert!(!dir.join("adytum-test-w").exists());
}

#[tokio::test]
async fn a_download_that_does_not_match_its_pin_is_never_imported() {
    let dir = root("mismatch", false);
    let stale = dir.join("images").join(format!("{}-rootfs.wsl", digest(ROOTFS)));
    std::fs::write(&stale, b"something else").unwrap();
    let runner = wsl_answering(listing("none"));
    assert!(matches!(driver(&runner, &dir).create(&spec(true), &ID).await, Err(Error::Tool { .. })));
    assert!(!stale.exists(), "a cached file that changed is removed");
    let curl = runner.argv().into_iter().find(|a| a[0] == "curl").unwrap();
    assert_eq!(curl[..9], strs(&["curl", "--fail", "--silent", "--show-error", "--location", "--proto", "=https", "--proto-redir", "=https"]));
    assert_eq!(curl.last().unwrap(), "https://example.test/rootfs.wsl");
    assert!(!runner.argv().iter().any(|a| a.contains(&"--import".to_owned())), "nothing imported");
}

#[tokio::test]
async fn a_cell_is_imported_then_given_its_guard_and_user_as_root_then_stopped() {
    let dir = root("create", true);
    let runner = wsl_answering(listing("none"));
    driver(&runner, &dir).create(&spec(false), &ID).await.unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("adytum-test-w").join(wsl::ID_FILE)).unwrap().trim(), ID.to_string());
    let calls = runner.calls();
    let argv: Vec<Vec<String>> = calls.iter().map(|c| c.argv.clone()).collect();
    let rootfs = dir.join("images").join(format!("{}-rootfs.wsl", digest(ROOTFS)));
    let cell_dir = dir.join("adytum-test-w");
    assert_eq!(argv[1], strs(&["wsl", "--import", "adytum-test-w", &cell_dir.display().to_string(), &rootfs.display().to_string(), "--version", "2"]));
    assert!(!argv.iter().any(|a| a[0] == "curl"), "the cached files are used");
    let root_env = ["/usr/bin/env", "-i", "PATH=/usr/sbin:/usr/bin:/sbin:/bin", "HOME=/root", "LANG=C.UTF-8"];
    let as_root = |rest: &[&str]| in_cell(&[&root_env[..], rest].concat());
    let uid = cell_uid(&ID).to_string();
    let find = |want: Vec<String>| calls.iter().find(|c| c.argv == want).unwrap_or_else(|| panic!("{want:?} in {argv:#?}"));
    assert_eq!(find(as_root(&["dd", "of=/var/lib/adytum/packages/0.deb", "status=none"])).stdin, PACKAGE);
    find(as_root(&["dpkg", "--install", "/var/lib/adytum/packages/0.deb"]));
    find(as_root(&["groupadd", "--gid", &uid, "cell"]));
    find(as_root(&["useradd", "--uid", &uid, "--gid", &uid, "--create-home", "--home-dir", "/home/cell", "--shell", "/bin/sh", "cell"]));
    assert_eq!(find(as_root(&["dd", "of=/etc/wsl.conf", "status=none"])).stdin, wsl_conf().as_bytes());
    assert_eq!(find(as_root(&["dd", &format!("of={RUN}"), "status=none"])).stdin, run_script(cell_uid(&ID), false).as_bytes());
    find(as_root(&["chmod", "0755", RUN]));
    assert_eq!(argv.last().unwrap(), &strs(&["wsl", "--terminate", "adytum-test-w"]), "wsl.conf applies at the next start");
    let env = &calls[1].env;
    assert_eq!(env.get("WSLENV").map(String::as_str), Some(""), "nothing of this machine's environment reaches the distro");
    assert_eq!(env.get("WSL_UTF8").map(String::as_str), Some("1"));
}

#[test]
fn wsl_conf_turns_off_the_drives_windows_programs_and_graphical_apps() {
    let conf = wsl_conf();
    for line in [
        "[automount]\nenabled=false\nmountFsTab=false",
        "[interop]\nenabled=false\nappendWindowsPath=false",
        "[general]\nguiApplications=false",
        "[boot]\nsystemd=true",
        "[user]\ndefault=cell",
    ] {
        assert!(conf.contains(line), "{line}");
    }
}

#[test]
fn the_way_in_guards_the_cells_uid_and_runs_its_user_without_vsock() {
    let uid = cell_uid(&ID);
    let sealed = run_script(uid, true);
    let open = run_script(uid, false);
    for script in [&sealed, &open] {
        assert!(script.starts_with("#!/bin/sh\n"));
        assert!(script.contains(&format!("uid={uid}\n")));
        assert!(script.contains("meta skuid != $uid return"));
        assert!(script.contains("| nft -f - || fail"), "fails closed when the guard does not load");
        assert!(script.contains("--uid=\"$uid\" --gid=\"$uid\""));
        assert!(script.contains("--property=NoNewPrivileges=yes") && script.contains("--property=CapabilityBoundingSet= "));
        assert!(script.contains("--property=SystemCallArchitectures=native"), "no 32-bit socketcall around the filter");
        assert!(script.contains("-/mnt/wslg ") && script.contains("-/run/WSL ") && script.contains("-/init "));
        assert!(script.contains("TemporaryFileSystem=/mnt/wsl:ro") && script.contains("BindReadOnlyPaths=-/mnt/wsl/resolv.conf"));
        let families = script.lines().filter(|l| l.contains("RestrictAddressFamilies=")).collect::<Vec<_>>().join("\n");
        assert!(!families.contains("VSOCK"), "vsock is never allowed: {families}");
    }
    assert!(sealed.contains("sealed=1") && open.contains("sealed=0"));
    for range in ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "127.0.0.0/8", "169.254.0.0/16", "100.64.0.0/10"] {
        assert!(open.contains(range), "{range}");
    }
    assert!(open.contains("meta nfproto ipv6 drop"));
    assert!(sealed.contains("PrivateNetwork=yes") && sealed.contains("RestrictAddressFamilies=AF_UNIX\n"));
}

#[test]
fn each_cell_gets_a_uid_above_any_a_distro_gives_its_own_users() {
    assert_eq!(cell_uid(&CellId::from_bytes([0; 16])), wsl::FIRST_UID);
    assert_eq!(cell_uid(&CellId::from_bytes([255; 16])), wsl::FIRST_UID + 0x00ff_ffff);
    assert_ne!(cell_uid(&ID), cell_uid(&CellId::from_bytes([8; 16])));
}

#[tokio::test]
async fn a_command_for_the_cells_user_goes_through_the_way_in_and_root_only_when_asked() {
    let dir = root("exec", true);
    let runner = wsl_answering(listing("Running"));
    let d = driver(&runner, &dir);
    let opts = ExecOpts { env: vec![("A".into(), "1 2".into())], deadline: Some(Duration::from_millis(1500)), ..ExecOpts::default() };
    d.exec(&name(), &strs(&["id", "-u"]), opts).await.unwrap();
    assert_eq!(runner.argv().last().unwrap(), &in_cell(&[RUN, "-e", "A=1 2", "-t", "1", "--", "id", "-u"]));
    d.exec(&name(), &strs(&["cat"]), ExecOpts { stdin: Some(b"in".to_vec()), ..ExecOpts::root() }).await.unwrap();
    let call = runner.calls().pop().unwrap();
    assert_eq!(call.argv, in_cell(&["/usr/bin/env", "-i", "PATH=/usr/sbin:/usr/bin:/sbin:/bin", "HOME=/root", "LANG=C.UTF-8", "cat"]));
    assert_eq!(call.stdin, b"in");
    let _ = d.stream(&name(), &strs(&["cat"]), ExecOpts::default()).await.unwrap();
    assert_eq!(runner.argv().last().unwrap(), &in_cell(&[RUN, "--", "cat"]));
    assert!(d.exec(&name(), &[], ExecOpts::default()).await.is_err(), "an empty command");
    assert!(d.exec(&name(), &strs(&["X=1"]), ExecOpts::root()).await.is_err(), "env would read the program as a variable");
}

#[tokio::test]
async fn a_command_in_a_stopped_cell_is_refused_since_it_would_start_without_its_keeper() {
    let dir = root("stopped", true);
    let runner = wsl_answering(listing("Stopped"));
    assert!(matches!(driver(&runner, &dir).exec(&name(), &strs(&["id"]), ExecOpts::default()).await, Err(Error::Unsupported { .. })));
    assert!(!runner.argv().iter().any(|a| a.contains(&"--exec".to_owned())));
}

#[tokio::test]
async fn a_start_leaves_a_keeper_running_and_waits_for_the_guard() {
    let dir = root("start", true);
    let runner = wsl_answering(listing("Stopped"));
    driver(&runner, &dir).start(&name()).await.unwrap();
    let argv = runner.argv();
    assert_eq!(argv[1], in_cell(&["/bin/sleep", "infinity"]), "spawned to run on its own");
    assert_eq!(argv[2], in_cell(&[RUN, "--check"]));
    let running = wsl_answering(listing("Running"));
    driver(&running, &dir).start(&name()).await.unwrap();
    assert!(!running.argv().iter().any(|a| a.contains(&"infinity".to_owned())), "one keeper is enough");
    let bad = Arc::new(FakeRunner::new(|call: &Call| match call.argv.get(1).map(String::as_str) {
        Some("--list") => ok(listing("Stopped")),
        _ if call.argv.contains(&"--check".to_owned()) => failed(125, "adytum: the network guard did not load"),
        _ => ok(""),
    }));
    assert!(matches!(driver(&bad, &dir).start(&name()).await, Err(Error::Tool { .. })));
    assert_eq!(bad.argv().last().unwrap(), &strs(&["wsl", "--terminate", "adytum-test-w"]), "a cell whose guard fails does not stay up");
}

#[tokio::test]
async fn a_copy_is_written_inside_by_its_owner_and_only_root_or_cell_may_own_one() {
    let dir = root("copy", true);
    let runner = wsl_answering(listing("Running"));
    let file = dir.join("f");
    std::fs::write(&file, b"x").unwrap();
    let root_user: GuestUser = "root".parse().unwrap();
    driver(&runner, &dir).copy_in(&name(), &file, "/opt/f", Some(&root_user)).await.unwrap();
    assert!(runner.argv().contains(&in_cell(&[
        "/usr/bin/env",
        "-i",
        "PATH=/usr/sbin:/usr/bin:/sbin:/bin",
        "HOME=/root",
        "LANG=C.UTF-8",
        "dd",
        "of=/opt/f",
        "bs=1M",
        "status=none"
    ])));
    driver(&runner, &dir).copy_in(&name(), &file, "/home/cell/f", None).await.unwrap();
    assert!(runner.argv().contains(&in_cell(&[RUN, "--", "dd", "of=/home/cell/f", "bs=1M", "status=none"])));
    let other: GuestUser = "daemon".parse().unwrap();
    let before = runner.calls().len();
    assert!(matches!(driver(&runner, &dir).copy_in(&name(), &file, "/tmp/f", Some(&other)).await, Err(Error::Unsupported { .. })));
    assert_eq!(runner.calls().len(), before, "refused before anything runs");
}

#[tokio::test]
async fn a_distro_is_removed_only_when_its_folder_carries_the_recorded_id() {
    let dir = root("remove", true);
    made(&dir, &ID);
    let runner = wsl_answering(listing("Stopped"));
    let other = CellId::from_bytes([9; 16]);
    assert!(matches!(driver(&runner, &dir).remove(&name(), &other).await, Err(Error::NotFound { .. })));
    assert!(runner.calls().is_empty() && dir.join("adytum-test-w").exists(), "someone else's is left alone");
    driver(&runner, &dir).remove(&name(), &ID).await.unwrap();
    assert_eq!(runner.argv().last().unwrap(), &strs(&["wsl", "--unregister", "adytum-test-w"]));
    assert!(!dir.join("adytum-test-w").exists());
    let gone = wsl_answering(listing("none"));
    assert!(matches!(driver(&gone, &dir).remove(&name(), &ID).await, Err(Error::NotFound { .. })));
}

#[tokio::test]
async fn a_listing_has_only_distros_whose_folder_here_holds_their_disk_and_id() {
    let dir = root("list", true);
    let runner = wsl_answering(listing("Running"));
    assert_eq!(driver(&runner, &dir).list().await.unwrap(), [], "a distro of that name with no folder here is not Adytum's");
    made(&dir, &ID);
    let listed = driver(&runner, &dir).list().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].name.as_str(), listed[0].state, listed[0].id), ("adytum-test-w", CellState::Running, Some(ID)));
}

#[tokio::test]
async fn wsl_with_no_distros_is_an_empty_listing_and_a_broken_wsl_is_an_error() {
    let dir = root("empty", true);
    let none =
        Arc::new(FakeRunner::new(
            |call: &Call| if call.argv.get(1).map(String::as_str) == Some("--list") { failed(-1, "no installed distributions") } else { ok("WSL version: 2.6.1.0") },
        ));
    assert_eq!(driver(&none, &dir).list().await.unwrap(), []);
    let broken = Arc::new(FakeRunner::new(|_| failed(1, "WSL is not installed")));
    assert!(matches!(driver(&broken, &dir).list().await, Err(Error::Tool { .. })));
}

#[test]
fn a_listing_keeps_only_names_of_ours_and_reads_each_state() {
    let text = "  NAME            STATE           VERSION\n* Ubuntu          Running         2\n  adytum-a        Running         2\n  adytum-b        Stopped         2\n  adytum-c        Installing      2\n  pane            Running         2\n";
    let listed: Vec<(String, CellState)> = parse_list(text).into_iter().map(|(n, s)| (n.to_string(), s)).collect();
    assert_eq!(listed, [("adytum-a".to_owned(), CellState::Running), ("adytum-b".to_owned(), CellState::Stopped), ("adytum-c".to_owned(), CellState::Broken)]);
    let utf16ish: String = "  adytum-a  Running  2\n".chars().flat_map(|c| [c, '\0']).collect();
    assert_eq!(parse_list(&utf16ish).len(), 1, "stray NULs from an older wsl.exe are dropped");
    assert_eq!(parse_list(""), []);
}

#[test]
fn the_pinned_rootfs_and_packages_are_https_and_x86_64() {
    let rootfs = wsl::rootfs(wsl::DEFAULT_ROOTFS).unwrap();
    assert!(rootfs.location.starts_with("https://") && rootfs.arch == Arch::X86_64);
    assert_eq!(wsl::rootfs_names(), [wsl::DEFAULT_ROOTFS]);
    let packages = wsl::packages(Arch::X86_64);
    assert_eq!(packages.len(), 3);
    assert!(packages.last().unwrap().location.ends_with("/nftables_1.0.9-1build1_amd64.deb"));
    assert_eq!(wsl::packages(Arch::Aarch64), []);
}
