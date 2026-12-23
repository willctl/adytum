//! The bubblewrap driver against a fake runner: what they
//! ask the host to run, and what they refuse before anything runs.

#![expect(clippy::unwrap_used, reason = "the helpers here fail where they stand, as a test does")]

use std::path::Path;
use std::sync::Arc;

use adytum::bubblewrap::Bubblewrap;
use adytum::testing::{ok, Call, FakeRunner};
use adytum::{CellId, CellName, CellSpec, Driver, Error, ExecOpts, GuestUser, Kind, Port, RefusalCode, Resources};

const ID: CellId = CellId::from_bytes([7; 16]);
const OTHER: CellId = CellId::from_bytes([8; 16]);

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

const IN_CELL: &str = "/var/lib/adytum/bubblewrap";

fn in_cell(runner: &Arc<FakeRunner>) -> Bubblewrap {
    Bubblewrap::in_cell(runner.clone())
}

#[tokio::test]
async fn a_process_cell_is_a_folder_with_its_id_written_before_anything_else() {
    let runner = empty();
    in_cell(&runner).create(&spec(Kind::Bubblewrap), &ID).await.unwrap();
    let calls = runner.calls();
    let dir = format!("{IN_CELL}/adytum-test-p");
    assert_eq!(calls[0].argv, strs(&["mkdir", "-p", "-m", "0755", "--", &dir]));
    assert_eq!(calls[1].argv, strs(&["dd", &format!("of={dir}/id"), "status=none"]));
    assert_eq!(calls[1].stdin, format!("{ID}\n").into_bytes());
    assert_eq!(calls[2].argv, strs(&["mkdir", "-m", "0700", "--", &format!("{dir}/home"), &format!("{dir}/tmp")]));
    assert!(calls.iter().all(|c| c.env.get("PATH").map(String::as_str) == Some("/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin")), "never the caller's PATH");
}

#[tokio::test]
async fn a_process_cell_refuses_what_it_cannot_fence_before_anything_runs() {
    let runner = empty();
    let driver = in_cell(&runner);
    let mut open = spec(Kind::Bubblewrap);
    open.sealed = false;
    match driver.create(&open, &ID).await {
        Err(Error::Refused(r)) => assert_eq!(r.code, RefusalCode::ProcessCellOpen),
        other => panic!("{other:?}"),
    }
    let mut ported = spec(Kind::Bubblewrap);
    ported.ports.push(Port { guest: 80, host: 8080, bind: "127.0.0.1".parse().unwrap() });
    let mut networked = spec(Kind::Bubblewrap);
    networked.network = Some("net-a".parse().unwrap());
    for bad in [ported, networked, spec(Kind::OpenShell)] {
        assert!(matches!(driver.create(&bad, &ID).await, Err(Error::Unsupported { .. })), "{bad:?}");
    }
    assert_eq!(runner.calls(), []);
}

#[tokio::test]
async fn a_folder_is_removed_only_when_it_carries_the_recorded_id() {
    let runner = host(OTHER, false, IN_CELL);
    assert!(matches!(in_cell(&runner).remove(&name(), &ID).await, Err(Error::NotFound { .. })));
    assert!(!runner.calls().iter().any(|c| c.argv[0] == "rm"), "someone else's folder is left alone");
    assert!(!runner.calls().iter().any(|c| c.argv[0] == "pkill"), "and what runs in it");
    let runner = host(ID, false, IN_CELL);
    in_cell(&runner).remove(&name(), &ID).await.unwrap();
    let calls = runner.argv();
    assert!(calls.iter().any(|a| a[0] == "pkill"), "a command may run in a cell marked stopped, and none outlives its cell: {calls:#?}");
    assert_eq!(calls.last().unwrap(), &strs(&["rm", "-rf", "--", &format!("{IN_CELL}/adytum-test-p")]));
}

#[tokio::test]
async fn a_clone_copies_links_as_links_and_gets_its_own_id() {
    let runner = host(ID, false, IN_CELL);
    let mut to = spec(Kind::Bubblewrap);
    to.name = "adytum-test-q".parse().unwrap();
    in_cell(&runner).clone_cell(&name(), &to, &OTHER).await.unwrap();
    let calls = runner.calls();
    let copy = calls.iter().find(|c| c.argv[0] == "cp").unwrap();
    assert_eq!(copy.argv, strs(&["cp", "-R", "-P", "-p", "--", &format!("{IN_CELL}/adytum-test-p"), &format!("{IN_CELL}/adytum-test-q")]));
    assert!(calls.iter().any(|c| c.argv[1] == format!("of={IN_CELL}/adytum-test-q/id") && c.stdin == format!("{OTHER}\n").into_bytes()));
    let running = host(ID, true, IN_CELL);
    assert!(matches!(in_cell(&running).clone_cell(&name(), &to, &OTHER).await, Err(Error::Unsupported { .. })), "a running source is refused");
}

#[tokio::test]
async fn a_bubblewrap_command_in_a_lima_cell_runs_as_its_user_with_no_network_and_its_own_namespaces() {
    let runner = host(ID, true, IN_CELL);
    let driver = in_cell(&runner);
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
    let driver = in_cell(&runner);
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
    let driver = in_cell(&runner);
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

/// Marking the cell stopped is not enough: a command may still run in it.
#[tokio::test]
async fn stopping_a_cell_ends_the_commands_that_run_in_it_before_it_is_marked_stopped() {
    let runner = host(ID, true, IN_CELL);
    in_cell(&runner).stop(&name()).await.unwrap();
    let argv = runner.argv();
    let kill = argv.iter().position(|a| a[0] == "pkill").unwrap();
    let mark = argv.iter().position(|a| a == &strs(&["rm", "-f", "--", &format!("{IN_CELL}/adytum-test-p/running")])).unwrap();
    assert!(kill < mark, "{argv:#?}");
    assert_eq!(argv[kill], strs(&["pkill", "--signal", "KILL", "--full", "--", &format!("^([^ ]*/)?bwrap --unshare-user .* --bind {IN_CELL}/adytum-test-p/home /home/cell ")]));
}

#[tokio::test]
async fn a_stop_that_cannot_end_what_runs_fails_and_leaves_the_cell_marked_running() {
    let runner = Arc::new(FakeRunner::new(|call: &Call| match call.argv[0].as_str() {
        "find" => ok(&format!("{IN_CELL}/adytum-test-p/id:{ID}\n{IN_CELL}/adytum-test-p/running:1\n")),
        "pkill" => adytum::testing::failed(3, "pkill: no memory"),
        _ => ok(""),
    }));
    assert!(matches!(in_cell(&runner).stop(&name()).await, Err(Error::Tool { .. })));
    assert!(matches!(in_cell(&runner).remove(&name(), &ID).await, Err(Error::Tool { .. })), "nor is it removed under them");
    assert!(!runner.argv().iter().any(|a| a[0] == "rm"), "{:#?}", runner.argv());
}

/// The real `pkill`, on shells that only carry a bwrap line's words: the
/// cell's own goes, and its neighbour's stays. The folder's name holds what
/// a pattern would read as its own signs, `\'` among them once it is
/// escaped, and a letter pkill shows as question marks without a locale.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_stop_ends_only_its_own_cells_commands() {
    use std::os::unix::process::CommandExt as _;
    let root = std::env::temp_dir().join(format!("adytum.stop+o'brié(1)-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let there = root.to_string_lossy().into_owned();
    let stand_in = |cell: &str| {
        std::fs::create_dir_all(root.join(cell)).unwrap();
        std::fs::write(root.join(cell).join("id"), format!("{ID}\n")).unwrap();
        std::fs::write(root.join(cell).join("running"), "1\n").unwrap();
        std::process::Command::new("/bin/sh")
            .arg0("/usr/bin/bwrap --unshare-user")
            .args(["-c", "read held", "--bind", &format!("{there}/{cell}/home"), "/home/cell", "--"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let (mut own, mut neighbour) = (stand_in("adytum-test-p"), stand_in("adytum-test-p2"));
    let stopped = Bubblewrap::system(&root).unwrap().stop(&name()).await;
    let mut ended = own.try_wait().unwrap();
    for _ in 0..50 {
        if ended.is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            ended = own.try_wait().unwrap();
        }
    }
    let left = neighbour.try_wait();
    let _ = (own.kill(), own.wait(), neighbour.kill(), neighbour.wait());
    let marked = root.join("adytum-test-p/running").exists();
    let _ = std::fs::remove_dir_all(&root);
    stopped.unwrap();
    assert_eq!(ended.and_then(|e| std::os::unix::process::ExitStatusExt::signal(&e)), Some(9), "ended by the stop, before the test's own clean-up");
    assert!(!marked, "marked stopped");
    assert!(left.unwrap().is_none(), "another cell's command goes on");
}
