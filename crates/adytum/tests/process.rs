//! The Seatbelt and bubblewrap drivers against a fake runner: what they
//! ask the host to run, and what they refuse before anything runs.

#![expect(clippy::unwrap_used, reason = "the helpers here fail where they stand, as a test does")]

use std::path::Path;
use std::sync::Arc;

use adytum::bubblewrap::Bubblewrap;
use adytum::seatbelt::{profile, Seatbelt};
use adytum::testing::{ok, Call, FakeRunner};
use adytum::{CellId, CellName, CellSpec, Driver, Error, ExecOpts, GuestUser, Kind, Port, RefusalCode, Resources};

const ID: CellId = CellId::from_bytes([7; 16]);
const OTHER: CellId = CellId::from_bytes([8; 16]);
const ROOT: &str = "/adytum-home/seatbelt";

fn name() -> CellName {
    "adytum-test-p".parse().unwrap()
}

fn spec(kind: Kind) -> CellSpec {
    CellSpec {
        name: name(),
        kind,
        parent: None,
        wall: "wall_test".parse().unwrap(),
        resources: Resources::default(),
        ports: vec![],
        mounts: vec![],
        sealed: true,
        network: None,
        clone_from: None,
    }
}

/// A runner whose `find` lists the cell with `id`, running or not.
fn host(id: CellId, running: bool, root: &'static str) -> Arc<FakeRunner> {
    Arc::new(FakeRunner::new(move |call: &Call| {
        if call.argv[0] == "find" {
            let marker = if running { format!("{root}/adytum-test-p/running:1\n") } else { String::new() };
            return ok(&format!("{root}/adytum-test-p/id:{id}\n{marker}"));
        }
        ok("")
    }))
}

fn empty() -> Arc<FakeRunner> {
    Arc::new(FakeRunner::new(|_| ok("")))
}

fn strs(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

fn seatbelt(runner: &Arc<FakeRunner>) -> Seatbelt {
    Seatbelt::new(runner.clone(), ROOT.to_owned()).unwrap()
}

#[tokio::test]
async fn a_seatbelt_cell_is_a_folder_with_its_id_written_before_anything_else() {
    let runner = empty();
    seatbelt(&runner).create(&spec(Kind::Seatbelt), &ID).await.unwrap();
    let calls = runner.calls();
    let dir = format!("{ROOT}/adytum-test-p");
    assert_eq!(calls[0].argv, strs(&["mkdir", "-p", "-m", "0755", "--", &dir]));
    assert_eq!(calls[1].argv, strs(&["dd", &format!("of={dir}/id"), "status=none"]));
    assert_eq!(calls[1].stdin, format!("{ID}\n").into_bytes());
    assert_eq!(calls[2].argv, strs(&["mkdir", "-m", "0700", "--", &format!("{dir}/home"), &format!("{dir}/tmp")]));
    assert_eq!(calls.len(), 3, "no chown on this machine");
    assert!(calls.iter().all(|c| c.env.get("PATH").map(String::as_str) == Some("/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin")), "never the caller's PATH");
}

#[tokio::test]
async fn a_seatbelt_cell_refuses_what_it_cannot_fence_before_anything_runs() {
    let runner = empty();
    let driver = seatbelt(&runner);
    let mut open = spec(Kind::Seatbelt);
    open.sealed = false;
    match driver.create(&open, &ID).await {
        Err(Error::Refused(r)) => assert_eq!(r.code, RefusalCode::ProcessCellOpen),
        other => panic!("{other:?}"),
    }
    let mut ported = spec(Kind::Seatbelt);
    ported.ports.push(Port { guest: 80, host: 8080, bind: "127.0.0.1".parse().unwrap() });
    let mut networked = spec(Kind::Seatbelt);
    networked.network = Some("net-a".parse().unwrap());
    let mut nested = spec(Kind::Seatbelt);
    nested.parent = Some("adytum-test-h".parse().unwrap());
    for bad in [ported, networked, nested, spec(Kind::Bubblewrap)] {
        assert!(matches!(driver.create(&bad, &ID).await, Err(Error::Unsupported { .. })), "{bad:?}");
    }
    assert_eq!(runner.calls(), []);
}

#[tokio::test]
async fn a_seatbelt_command_runs_under_the_profile_in_the_cells_home_with_only_its_own_variables() {
    let runner = host(ID, true, ROOT);
    let driver = seatbelt(&runner);
    let opts = ExecOpts { env: vec![("A".into(), "1".into())], stdin: Some(b"in".to_vec()), ..ExecOpts::default() };
    driver.exec(&name(), &strs(&["id", "-u"]), opts).await.unwrap();
    let call = runner.calls().pop().unwrap();
    let dir = format!("{ROOT}/adytum-test-p");
    assert_eq!(call.argv[..3], strs(&["/usr/bin/sandbox-exec", "-p", driver.profile_text()]));
    assert_eq!(call.argv[3..], strs(&["-D", &format!("HOME={dir}/home"), "-D", &format!("TMP={dir}/tmp"), "-D", &format!("CELL={dir}"), "id", "-u"]));
    let keys: Vec<&str> = call.env.keys().map(String::as_str).collect();
    assert_eq!(keys, ["A", "COPYFILE_DISABLE", "HOME", "LANG", "PATH", "TMPDIR"]);
    assert_eq!(call.env["HOME"], format!("{dir}/home"));
    assert_eq!(call.stdin, b"in");
    let refused = driver.exec(&name(), &strs(&["id"]), ExecOpts::root()).await;
    assert!(matches!(refused, Err(Error::Unsupported { .. })), "no root in a Seatbelt cell");
}

#[test]
fn the_profile_denies_by_default_and_has_no_network_and_reads_no_home() {
    let text = profile("/Users/someone/.adytum/seatbelt");
    assert!(text.starts_with("(version 1)\n(deny default)\n"), "{text}");
    assert!(text.contains("(deny network*)"));
    assert!(!text.contains("(allow network"), "{text}");
    assert!(!text.contains("(allow mach-lookup)"), "every service would be reachable");
    assert!(text.contains("(literal \"/Users/someone\")"), "only the folders on the way are stat-able");
    assert!(!text.contains("(subpath \"/Users"), "nothing under a home folder is readable but the cell's own");
    assert!(text.contains("(allow file-read* file-write* (subpath (param \"HOME\")) (subpath (param \"TMP\")))"));
    assert!(!text.contains("(allow process-exec*)") && !text.contains("(allow default"));
}

#[tokio::test]
async fn a_seatbelt_copy_lands_only_in_the_cells_folder_and_never_as_another_user() {
    let runner = host(ID, true, ROOT);
    let driver = seatbelt(&runner);
    let file = std::env::temp_dir().join(format!("adytum-process-copy-{}", std::process::id()));
    std::fs::write(&file, b"x").unwrap();
    let outside = driver.copy_in(&name(), &file, "/etc/x", None).await;
    assert!(matches!(outside, Err(Error::Unsupported { .. })), "{outside:?}");
    let root: GuestUser = "root".parse().unwrap();
    assert!(matches!(driver.copy_in(&name(), &file, &format!("{}/x", driver.home(&name())), Some(&root)).await, Err(Error::Unsupported { .. })));
    assert!(runner.calls().is_empty(), "refused before anything ran");
    driver.copy_in(&name(), &file, &format!("{}/x", driver.home(&name())), None).await.unwrap();
    let receivers: Vec<Vec<String>> = runner.calls().into_iter().filter(|c| c.argv[0] == "/usr/bin/sandbox-exec").map(|c| c.argv[9..].to_vec()).collect();
    let home = driver.home(&name());
    assert_eq!(receivers[0], strs(&["mkdir", "-p", "--", &home]));
    assert_eq!(receivers[1], strs(&["dd", &format!("of={home}/x"), "bs=1M", "status=none"]));
    let _ = std::fs::remove_file(&file);
}

#[tokio::test]
async fn a_folder_is_removed_only_when_it_carries_the_recorded_id() {
    let runner = host(OTHER, false, ROOT);
    let driver = seatbelt(&runner);
    assert!(matches!(driver.remove(&name(), &ID).await, Err(Error::NotFound { .. })));
    assert!(!runner.calls().iter().any(|c| c.argv[0] == "rm"), "someone else's folder is left alone");
    let runner = host(ID, false, ROOT);
    seatbelt(&runner).remove(&name(), &ID).await.unwrap();
    let calls = runner.argv();
    assert!(calls.iter().any(|a| a[0] == "lsof" && a.contains(&"cwd".to_owned())), "{calls:?}");
    assert_eq!(calls.last().unwrap(), &strs(&["rm", "-rf", "--", &format!("{ROOT}/adytum-test-p")]));
}

#[tokio::test]
async fn stopping_a_seatbelt_cell_ends_what_still_runs_from_its_folder() {
    let runner = Arc::new(FakeRunner::new(|call: &Call| match call.argv[0].as_str() {
        "find" => ok(&format!("{ROOT}/adytum-test-p/id:{ID}\n{ROOT}/adytum-test-p/running:1\n")),
        "lsof" => ok("4242\n4243\n"),
        _ => ok(""),
    }));
    seatbelt(&runner).stop(&name()).await.unwrap();
    let calls = runner.argv();
    assert!(calls.contains(&strs(&["kill", "-KILL", "4242", "4243"])), "{calls:?}");
    assert_eq!(calls.last().unwrap(), &strs(&["rm", "-f", "--", &format!("{ROOT}/adytum-test-p/running")]));
}

#[tokio::test]
async fn a_clone_copies_links_as_links_and_gets_its_own_id() {
    let runner = host(ID, false, ROOT);
    let mut to = spec(Kind::Seatbelt);
    to.name = "adytum-test-q".parse().unwrap();
    seatbelt(&runner).clone_cell(&name(), &to, &OTHER).await.unwrap();
    let calls = runner.calls();
    let copy = calls.iter().find(|c| c.argv[0] == "cp").unwrap();
    assert_eq!(copy.argv, strs(&["cp", "-R", "-P", "-p", "--", &format!("{ROOT}/adytum-test-p"), &format!("{ROOT}/adytum-test-q")]));
    let last = calls.last().unwrap();
    assert_eq!((last.argv[1].as_str(), last.stdin.clone()), (format!("of={ROOT}/adytum-test-q/id").as_str(), format!("{OTHER}\n").into_bytes()));
    let running = host(ID, true, ROOT);
    assert!(matches!(seatbelt(&running).clone_cell(&name(), &to, &OTHER).await, Err(Error::Unsupported { .. })), "a running source is refused");
}

const IN_CELL: &str = "/var/lib/adytum/bubblewrap";

#[tokio::test]
async fn a_bubblewrap_command_in_a_lima_cell_runs_as_its_user_with_no_network_and_its_own_namespaces() {
    let runner = host(ID, true, IN_CELL);
    let driver = Bubblewrap::in_cell(runner.clone());
    driver.exec(&name(), &strs(&["id", "-u"]), ExecOpts { env: vec![("A".into(), "1".into())], ..ExecOpts::default() }).await.unwrap();
    let argv = runner.argv().pop().unwrap();
    assert_eq!(argv[..6], strs(&["setpriv", "--reuid=cell", "--regid=cell", "--init-groups", "--inh-caps=-all", "--"]));
    assert_eq!(argv[6], "bwrap");
    for flag in ["--unshare-user", "--unshare-net", "--unshare-pid", "--unshare-ipc", "--disable-userns", "--die-with-parent", "--new-session", "--clearenv"] {
        assert!(argv.contains(&flag.to_owned()), "{flag} in {argv:?}");
    }
    assert!(!argv.iter().any(|a| a == "--share-net" || a == "--unshare-all"), "{argv:?}");
    let window = |needle: &[&str]| argv.windows(needle.len()).any(|w| w == strs(needle).as_slice());
    assert!(window(&["--uid", "1000", "--gid", "1000"]));
    assert!(window(&["--bind", &format!("{IN_CELL}/adytum-test-p/home"), "/home/cell"]));
    assert!(window(&["--ro-bind", "/usr", "/usr"]) && window(&["--ro-bind", "/etc", "/etc"]));
    assert!(window(&["--setenv", "A", "1"]));
    assert_eq!(argv[argv.len() - 3..], strs(&["--", "id", "-u"]));
    driver.exec(&name(), &strs(&["id"]), ExecOpts::root()).await.unwrap();
    let argv = runner.argv().pop().unwrap();
    assert!(argv.windows(4).any(|w| w == strs(&["--uid", "0", "--gid", "0"]).as_slice()), "root only in its namespace, with no capabilities");
    assert!(argv.windows(3).any(|w| w == strs(&["--cap-drop", "ALL", "--hostname"]).as_slice()));
}

#[tokio::test]
async fn a_bubblewrap_cell_in_a_lima_cell_gives_its_folders_to_the_cells_user() {
    let runner = empty();
    let driver = Bubblewrap::in_cell(runner.clone());
    driver.create(&spec(Kind::Bubblewrap), &ID).await.unwrap();
    let dir = format!("{IN_CELL}/adytum-test-p");
    assert_eq!(runner.argv().last().unwrap(), &strs(&["chown", "cell:cell", "--", &format!("{dir}/home"), &format!("{dir}/tmp")]));
    assert!(!runner.argv().iter().any(|a| a[0] == "id"), "root runs the driver there, and setpriv drops it");
}

#[tokio::test]
async fn a_bubblewrap_cell_on_this_machine_is_never_made_by_root() {
    let runner = Arc::new(FakeRunner::new(|call: &Call| if call.argv[0] == "id" { ok("0\n") } else { ok("") }));
    let driver = Bubblewrap::new(runner.clone(), "/home/someone/.adytum/bubblewrap".to_owned()).unwrap();
    assert!(matches!(driver.create(&spec(Kind::Bubblewrap), &ID).await, Err(Error::Unsupported { .. })));
    assert_eq!(runner.argv(), [strs(&["id", "-u"])]);
}

#[tokio::test]
async fn a_bubblewrap_copy_is_written_by_its_owner_inside_the_sandbox() {
    let runner = host(ID, true, IN_CELL);
    let driver = Bubblewrap::in_cell(runner.clone());
    let file = std::env::temp_dir().join(format!("adytum-process-bcopy-{}", std::process::id()));
    std::fs::write(&file, b"x").unwrap();
    let nobody: GuestUser = "nobody".parse().unwrap();
    assert!(matches!(driver.copy_in(&name(), &file, "/home/cell/x", Some(&nobody)).await, Err(Error::Unsupported { .. })));
    assert!(matches!(driver.copy_in(&name(), &file, "/etc/x", None).await, Err(Error::Unsupported { .. })));
    assert_eq!(runner.calls(), []);
    let root: GuestUser = "root".parse().unwrap();
    driver.copy_in(&name(), &file, "/tmp/x", Some(&root)).await.unwrap();
    let dd = runner.argv().into_iter().find(|a| a.last().is_some_and(|l| l == "status=none") && a.contains(&"setpriv".to_owned())).unwrap();
    assert!(dd.windows(2).any(|w| w == strs(&["--uid", "0"]).as_slice()), "{dd:?}");
    assert_eq!(dd[dd.len() - 5..], strs(&["--", "dd", "of=/tmp/x", "bs=1M", "status=none"]));
    let _ = std::fs::remove_file(Path::new(&file));
}
