//! The microsandbox driver against a fake runner: what `msb` is asked, what
//! is refused before it runs, and what its answers become.

#![expect(clippy::unwrap_used, reason = "the helpers here fail where they stand, as a test does")]

use std::path::PathBuf;
use std::sync::Arc;

use adytum::microsandbox::{parse_ls, Microsandbox, CELL_USER};
use adytum::testing::{failed, ok, Call, FakeRunner};
use adytum::{CellId, CellName, CellSpec, CellState, Driver, Error, ExecOpts, GuestUser, Kind, MicrosandboxOptions, Port, Resources};

const ID: CellId = CellId::from_bytes([7; 16]);
const IMAGE: &str = "docker.io/library/alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f";
const HOME: &str = "/adytum-home/microsandbox";

fn name() -> CellName {
    "adytum-test-m".parse().unwrap()
}

fn spec(sealed: bool) -> CellSpec {
    CellSpec {
        name: name(),
        kind: Kind::Microsandbox(MicrosandboxOptions { image: IMAGE.parse().unwrap() }),
        parent: None,
        wall: "wall_test".parse().unwrap(),
        resources: Resources { cpus: 1, memory_mib: 512, disk_gib: 10 },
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

/// `msb ls` answers with the cell in `status`; everything else succeeds.
fn msb(status: &'static str) -> Arc<FakeRunner> {
    Arc::new(FakeRunner::new(move |call: &Call| {
        if call.argv.get(1).map(String::as_str) == Some("ls") {
            return ok(&format!(r#"[{{"name":"adytum-test-m","status":"{status}","created_at":null,"image":"alpine"}}]"#));
        }
        ok("")
    }))
}

fn driver(runner: &Arc<FakeRunner>) -> Microsandbox {
    Microsandbox::new(runner.clone(), PathBuf::from("msb"), HOME.to_owned(), Some(PathBuf::from("/opt/msb/libkrunfw.5.dylib"))).unwrap()
}

#[tokio::test]
async fn a_sealed_cell_is_made_labelled_with_no_network_as_uid_1000_then_stopped() {
    let runner = msb("Running");
    driver(&runner).create(&spec(true), &ID).await.unwrap();
    let calls = runner.calls();
    assert_eq!(
        calls[0].argv,
        strs(&[
            "msb",
            "create",
            "--quiet",
            "--name",
            "adytum-test-m",
            "--label",
            "adytum=1",
            "--label",
            "adytum.wall=wall_test",
            "--label",
            &format!("adytum.cell={ID}"),
            "--user",
            CELL_USER,
            "--cpus",
            "1",
            "--memory",
            "512M",
            "--no-net",
            IMAGE
        ])
    );
    assert_eq!(calls[0].env.get("MSB_HOME").map(String::as_str), Some(HOME), "a home of Adytum's, never the default one");
    assert_eq!(calls[0].env.get("MSB_LIBKRUNFW_PATH").map(String::as_str), Some("/opt/msb/libkrunfw.5.dylib"));
    assert_eq!(calls.last().unwrap().argv, strs(&["msb", "stop", "--quiet", "--timeout", "120", "adytum-test-m"]), "a new cell is stopped");
}

#[tokio::test]
async fn an_open_cell_gets_the_public_internet_less_the_metadata_microsandbox_counts_as_public() {
    let runner = msb("Stopped");
    driver(&runner).create(&spec(false), &ID).await.unwrap();
    let create = &runner.calls()[0].argv;
    let net: Vec<&String> = create.iter().skip_while(|a| *a != "--net").take(4).collect();
    assert_eq!(net, ["--net", "public", "--net-rule", "deny@168.63.129.16,deny@192.0.0.0/24"]);
    assert_eq!(create.iter().filter(|a| a.starts_with("--net") || *a == "--no-net").count(), 2, "nothing widens it: {create:?}");
    assert!(!runner.argv().iter().any(|a| a[1] == "stop"), "a stopped one needs no stop");
}

#[tokio::test]
async fn what_microsandbox_would_open_to_the_host_is_refused_before_it_runs() {
    let runner = msb("Running");
    let d = driver(&runner);
    let mut ported = spec(false);
    ported.ports.push(Port { guest: 80, host: 8080, bind: "127.0.0.1".parse().unwrap() });
    let mut mounted = spec(false);
    mounted.mounts.push(adytum::Mount { source: "/srv".into(), target: "/srv".into(), writable: false });
    let mut networked = spec(false);
    networked.network = Some("net-a".parse().unwrap());
    let mut cloned = spec(false);
    cloned.clone_from = Some("adytum-test-src".parse().unwrap());
    let mut other = spec(true);
    other.kind = Kind::Bubblewrap;
    for bad in [ported, mounted, networked, cloned, other] {
        assert!(matches!(d.create(&bad, &ID).await, Err(Error::Unsupported { .. })), "{bad:?}");
    }
    assert_eq!(runner.calls(), []);
}

#[tokio::test]
async fn a_command_runs_as_uid_1000_only_in_a_started_cell_and_never_starts_one() {
    let stopped = msb("Stopped");
    assert!(matches!(driver(&stopped).exec(&name(), &strs(&["id"]), ExecOpts::default()).await, Err(Error::Unsupported { .. })));
    assert!(!stopped.argv().iter().any(|a| a[1] == "exec"), "msb exec would start it");
    let runner = msb("Running");
    let d = driver(&runner);
    d.exec(&name(), &strs(&["id", "-u"]), ExecOpts { env: vec![("A".into(), "1".into())], ..ExecOpts::default() }).await.unwrap();
    assert_eq!(runner.argv().last().unwrap(), &strs(&["msb", "exec", "--quiet", "--no-tty", "--user", CELL_USER, "--no-stdin", "--env", "A=1", "adytum-test-m", "--", "id", "-u"]));
    d.exec(&name(), &strs(&["cat"]), ExecOpts { stdin: Some(b"in".to_vec()), ..ExecOpts::root() }).await.unwrap();
    let call = runner.calls().pop().unwrap();
    assert_eq!(call.argv, strs(&["msb", "exec", "--quiet", "--no-tty", "--user", "0:0", "adytum-test-m", "--", "cat"]));
    assert_eq!(call.stdin, b"in");
    let _ = d.stream(&name(), &strs(&["cat"]), ExecOpts::default()).await.unwrap();
    assert_eq!(runner.argv().last().unwrap(), &strs(&["msb", "exec", "--quiet", "--no-tty", "--user", CELL_USER, "--stream", "adytum-test-m", "--", "cat"]));
}

#[tokio::test]
async fn a_copy_is_written_inside_by_its_owner_through_a_stream() {
    let runner = msb("Running");
    let file = std::env::temp_dir().join(format!("adytum-msb-copy-{}", std::process::id()));
    std::fs::write(&file, b"x").unwrap();
    let root: GuestUser = "root".parse().unwrap();
    driver(&runner).copy_in(&name(), &file, "/opt/f", Some(&root)).await.unwrap();
    let dd = runner.argv().into_iter().find(|a| a.contains(&"dd".to_owned())).unwrap();
    assert_eq!(dd, strs(&["msb", "exec", "--quiet", "--no-tty", "--user", "0:0", "--stream", "adytum-test-m", "--", "dd", "of=/opt/f", "bs=1M", "status=none"]));
    assert!(!runner.argv().iter().any(|a| a[1] == "copy" || a[1] == "cp"), "never msb copy");
    let _ = std::fs::remove_file(&file);
}

#[tokio::test]
async fn a_sandbox_is_removed_only_when_it_carries_the_recorded_id() {
    let empty = Arc::new(FakeRunner::new(|_| ok("[]")));
    assert!(matches!(driver(&empty).remove(&name(), &ID).await, Err(Error::NotFound { .. })));
    assert_eq!(empty.argv(), [strs(&["msb", "ls", "--format", "json", "--label", &format!("adytum.cell={ID}")])], "nothing removed");
    let runner = msb("Running");
    driver(&runner).remove(&name(), &ID).await.unwrap();
    assert_eq!(runner.argv().last().unwrap(), &strs(&["msb", "rm", "--quiet", "--force", "adytum-test-m"]));
}

#[tokio::test]
async fn a_failed_listing_is_an_error_not_an_empty_host() {
    let runner = Arc::new(FakeRunner::new(|_| failed(1, "Error: database is locked")));
    assert!(matches!(driver(&runner).list().await, Err(Error::Tool { .. })));
    assert_eq!(runner.argv()[0], strs(&["msb", "ls", "--format", "json", "--label", "adytum=1"]));
}

#[test]
fn a_listing_keeps_only_names_of_ours_and_reads_each_status() {
    let text = r#"[{"name":"adytum-a","status":"Running"},{"name":"adytum-b","status":"Stopped"},{"name":"adytum-c","status":"Created"},
        {"name":"adytum-d","status":"Crashed"},{"name":"devbox","status":"Running"},{"name":"adytum-e","status":"Starting"}]"#;
    let listed: Vec<(String, CellState)> = parse_ls(text).unwrap().into_iter().map(|l| (l.name.to_string(), l.state)).collect();
    assert_eq!(
        listed,
        [
            ("adytum-a".to_owned(), CellState::Running),
            ("adytum-b".to_owned(), CellState::Stopped),
            ("adytum-c".to_owned(), CellState::Stopped),
            ("adytum-d".to_owned(), CellState::Broken),
            ("adytum-e".to_owned(), CellState::Running),
        ]
    );
    assert_eq!(parse_ls("").unwrap(), []);
    assert!(parse_ls("not json").is_err());
}
