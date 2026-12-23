//! The Firecracker driver against a fake runner: what it refuses before
//! anything runs, what it asks of the Lima cell it runs in, and what the
//! answers become.

#![cfg(feature = "firecracker")]
#![expect(clippy::unwrap_used, clippy::panic, reason = "the helpers here fail where they stand, as a test does")]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use adytum::firecracker::{
    config, free_net, parse_bounds, parse_monitor, parse_records, parse_units, veth_addresses, Firecracker, Record, BASE_ROOTFS, CELLS, NAMESPACE_RULES, RELAY, VMM_ID,
};
use adytum::testing::{failed, ok, Call, FakeRunner};
use adytum::{CellId, CellName, CellSpec, Driver, Error, ExecOpts, GuestUser, Kind, Mount, Port, Resources};

const ID: CellId = CellId::from_bytes([7; 16]);
const OTHER: CellId = CellId::from_bytes([9; 16]);

fn name() -> CellName {
    "adytum-test-f".parse().unwrap()
}

fn spec(sealed: bool) -> CellSpec {
    CellSpec {
        name: name(),
        kind: Kind::Firecracker,
        parent: Some("adytum-test-vm".parse().unwrap()),
        wall: "wall_test".parse().unwrap(),
        resources: Resources { cpus: 2, memory_mib: 1024, disk_gib: 8 },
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

/// A Lima cell whose folders hold `records` (as `grep -H` prints them) and
/// whose `adytum-test-f` unit runs while `running` is above 0; each
/// `is-active` that says it runs takes one from `running`.
fn lima(records: &'static str, running: u32) -> (Arc<FakeRunner>, Arc<AtomicU32>) {
    let left = Arc::new(AtomicU32::new(running));
    let counter = left.clone();
    let runner = Arc::new(FakeRunner::new(move |call: &Call| {
        let args: Vec<&str> = call.argv.iter().map(String::as_str).collect();
        match args.as_slice() {
            ["find", ..] => ok(records),
            ["cat", "--", _] => ok(&config(&spec(true))),
            ["systemctl", "is-active", ..] => {
                if counter.load(Ordering::SeqCst) > 0 {
                    counter.fetch_sub(1, Ordering::SeqCst);
                    ok("")
                } else {
                    failed(3, "")
                }
            }
            ["systemctl", "list-units", ..] => {
                ok(if counter.load(Ordering::SeqCst) > 0 { "adytum-firecracker-adytum-test-f.service loaded active running adytum-firecracker-adytum-test-f\n" } else { "" })
            }
            _ => ok(""),
        }
    }));
    (runner, left)
}

fn ours(id: CellId) -> String {
    format!("{CELLS}/adytum-test-f/id:{id}\n")
}

fn leaked(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn position(calls: &[Vec<String>], first: &[&str]) -> usize {
    calls.iter().position(|a| a.iter().map(String::as_str).take(first.len()).eq(first.iter().copied())).unwrap_or_else(|| panic!("no call {first:?} in {calls:#?}"))
}

#[tokio::test]
async fn what_would_open_the_cell_to_its_host_is_refused_before_anything_runs() {
    let (runner, _) = lima("", 0);
    let d = Firecracker::new(runner.clone());
    let mut ported = spec(false);
    ported.ports.push(Port { guest: 80, host: 8080, bind: "127.0.0.1".parse().unwrap() });
    let mut mounted = spec(false);
    mounted.mounts.push(Mount { source: "/srv".into(), target: "/srv".into(), writable: false });
    let mut networked = spec(false);
    networked.network = Some("net-a".parse().unwrap());
    let mut cloned = spec(false);
    cloned.clone_from = Some("adytum-test-src".parse().unwrap());
    let mut other = spec(true);
    other.kind = Kind::Bubblewrap;
    for bad in [ported, mounted, networked, cloned, other] {
        assert!(matches!(d.create(&bad, &ID).await, Err(Error::Unsupported { .. } | Error::Refused(_))), "{bad:?}");
    }
    assert_eq!(runner.calls(), [], "nothing ran");
}

#[tokio::test]
async fn a_sealed_cell_is_a_folder_with_its_id_first_a_grown_disk_for_the_vmm_and_no_network_card() {
    let (runner, _) = lima("", 0);
    Firecracker::new(runner.clone()).create(&spec(true), &ID).await.unwrap();
    let calls = runner.calls();
    let argv: Vec<Vec<String>> = calls.iter().map(|c| c.argv.clone()).collect();
    let dir = format!("{CELLS}/adytum-test-f");
    let id = position(&argv, &["dd", &format!("of={dir}/id")]);
    assert_eq!(calls[id].stdin, format!("{ID}\n").as_bytes());
    let copy = position(&argv, &["cp", "--sparse=always", "--", BASE_ROOTFS]);
    assert!(id < copy, "the id is written before anything else of the cell");
    assert!(!argv.iter().any(|a| a.iter().any(|x| x.ends_with("/net"))), "a sealed cell has no network: {argv:#?}");
    assert_eq!(argv[position(&argv, &["truncate"])], strs(&["truncate", "-s", ">8G", "--", &format!("{dir}/rootfs.ext4")]), "grown, never shrunk");
    assert!(position(&argv, &["e2fsck"]) < position(&argv, &["resize2fs"]));
    assert_eq!(argv[position(&argv, &["chown"])], strs(&["chown", &format!("{VMM_ID}:{VMM_ID}"), "--", &format!("{dir}/rootfs.ext4")]));
    assert_eq!(argv[position(&argv, &["chmod"])], strs(&["chmod", "0600", "--", &format!("{dir}/rootfs.ext4")]));
    let written = &calls[position(&argv, &["dd", &format!("of={dir}/config.json")])].stdin;
    let config: serde_json::Value = serde_json::from_slice(written).unwrap();
    assert!(config.get("network-interfaces").is_none(), "{config}");
    assert_eq!(config["machine-config"], serde_json::json!({ "vcpu_count": 2, "mem_size_mib": 1024 }));
    assert_eq!(config["vsock"]["uds_path"], "/v.sock");
    assert!(!config["boot-source"]["boot_args"].as_str().unwrap().contains("ip="));
}

#[tokio::test]
async fn an_open_cell_takes_the_lowest_network_no_other_cell_holds() {
    let (runner, _) = lima(leaked(format!("{CELLS}/adytum-test-a/id:{OTHER}\n{CELLS}/adytum-test-a/net:0\n{CELLS}/adytum-test-b/net:2\n")), 0);
    Firecracker::new(runner.clone()).create(&spec(false), &ID).await.unwrap();
    let calls = runner.calls();
    let net = calls.iter().find(|c| c.argv.first().map(String::as_str) == Some("dd") && c.argv[1].ends_with("/net")).unwrap();
    assert_eq!(net.stdin, b"1\n");
    let config = calls.iter().find(|c| c.argv.get(1).is_some_and(|a| a.ends_with("/config.json"))).unwrap();
    let config: serde_json::Value = serde_json::from_slice(&config.stdin).unwrap();
    assert_eq!(config["network-interfaces"][0]["host_dev_name"], "tap0");
    assert!(config["boot-source"]["boot_args"].as_str().unwrap().contains("ip=172.16.0.2::172.16.0.1:255.255.255.252::eth0:off"), "{config}");
}

#[tokio::test]
async fn an_open_cell_starts_in_a_namespace_of_its_own_behind_rules_outside_the_guest_under_the_jailer() {
    let (runner, _) = lima(leaked(format!("{}{CELLS}/adytum-test-f/net:5\n", ours(ID))), 0);
    // Stopped for the first check, then running once the jailer is up.
    let d = Firecracker::new(runner.clone());
    let started = d.start(&name()).await;
    let calls = runner.calls();
    let argv: Vec<Vec<String>> = calls.iter().map(|c| c.argv.clone()).collect();
    assert!(started.is_ok(), "{started:?} {argv:#?}");
    assert!(position(&argv, &["ip", "netns", "delete", "adytum-test-f"]) < position(&argv, &["ip", "netns", "add", "adytum-test-f"]), "what a crash left is cleared first");
    let here = &calls[position(&argv, &["ip", "-batch", "-"])];
    let (outer, inner) = veth_addresses(5);
    assert_eq!(String::from_utf8_lossy(&here.stdin), format!("link add adyfc5 type veth peer name fc0 netns adytum-test-f\naddr add {outer}/30 dev adyfc5\nlink set adyfc5 up\n"));
    let there = String::from_utf8_lossy(&calls[position(&argv, &["ip", "-n", "adytum-test-f", "-batch", "-"])].stdin).into_owned();
    assert!(there.contains(&format!("tuntap add dev tap0 mode tap user {VMM_ID} group {VMM_ID}")) && there.contains(&format!("addr add {inner}/30 dev fc0")), "{there}");
    let rules = &calls[position(&argv, &["ip", "netns", "exec", "adytum-test-f", "nft", "-f", "-"])];
    assert_eq!(rules.stdin, NAMESPACE_RULES.as_bytes());
    let launch = position(&argv, &["systemd-run"]);
    assert!(position(&argv, &["ip", "netns", "exec", "adytum-test-f", "nft"]) < launch, "the rules are in place before the VM runs");
    let jailer: Vec<&str> = argv[launch].iter().map(String::as_str).collect();
    for needle in [
        ["--unit", "adytum-firecracker-adytum-test-f.service"].as_slice(),
        &["-p", "Type=forking"],
        &["-p", "NoNewPrivileges=yes", "-p", "MemoryMax=1280M", "-p", "MemorySwapMax=0", "-p", "TasksMax=128", "-p", "CPUQuota=300%"],
        &["--uid", "64000", "--gid", "64000"],
        &["--netns", "/var/run/netns/adytum-test-f", "--new-pid-ns"],
        &["--", "--config-file", "/config.json", "--no-api"],
    ] {
        assert!(jailer.windows(needle.len()).any(|w| w == needle), "{needle:?} in {jailer:?}");
    }
    assert!(
        !jailer.iter().any(|a| a.contains("no-seccomp") || a.contains("seccomp-filter") || a.contains("api-sock") || a.contains("cgroup")),
        "Firecracker's own filter, no API, the unit's cgroup: {jailer:?}"
    );
    assert!(position(&argv, &["ln", "--"]) < launch, "the disk is linked into the jail before the start");
    let probe = &argv[launch + 1];
    assert_eq!(probe[..4], strs(&["python3", "-I", "-c", RELAY]), "the agent is asked before the start returns");
}

#[tokio::test]
async fn a_sealed_cell_starts_in_a_namespace_with_only_a_loopback() {
    let (runner, _) = lima(leaked(ours(ID)), 0);
    let _ = Firecracker::new(runner.clone()).start(&name()).await;
    let argv = runner.argv();
    position(&argv, &["ip", "-n", "adytum-test-f", "link", "set", "lo", "up"]);
    assert!(!argv.iter().any(|a| a.iter().any(|x| x == "-batch" || x == "nft")), "no devices and no rules: {argv:#?}");
    position(&argv, &["systemd-run"]);
}

#[tokio::test]
async fn a_start_whose_agent_never_answers_stops_the_vm_and_says_why() {
    let runner = Arc::new(FakeRunner::new(|call: &Call| match call.argv[0].as_str() {
        "find" => ok(leaked(ours(ID))),
        "systemctl" if call.argv[1] == "is-active" => failed(3, ""),
        "cat" => ok(&config(&spec(true))),
        "journalctl" => ok("Error: KVM is not there"),
        "python3" => failed(255, "adytum: the cell's agent cannot be reached"),
        _ => ok(""),
    }));
    let err = Firecracker::new(runner.clone()).start(&name()).await.unwrap_err();
    assert!(err.to_string().contains("KVM is not there") || format!("{err:?}").contains("KVM is not there"), "{err:?}");
    let argv = runner.argv();
    let launch = position(&argv, &["systemd-run"]);
    assert!(argv[launch..].iter().any(|a| a[..2] == strs(&["systemctl", "stop"])), "{argv:#?}");
    assert!(argv[launch..].iter().any(|a| a[..3] == strs(&["ip", "netns", "delete"])), "the namespace goes too");
}

#[tokio::test]
async fn a_command_goes_to_the_agent_as_an_argument_list_and_only_in_a_started_cell() {
    let (stopped, _) = lima(leaked(ours(ID)), 0);
    assert!(matches!(Firecracker::new(stopped.clone()).exec(&name(), &strs(&["id"]), ExecOpts::default()).await, Err(Error::Unsupported { .. })));
    assert!(!stopped.argv().iter().any(|a| a[0] == "python3"));
    let (runner, _) = lima(leaked(ours(ID)), 10);
    let d = Firecracker::new(runner.clone());
    d.exec(&name(), &strs(&["sh", "-c", "echo $A; id"]), ExecOpts { env: vec![("A".into(), "1".into())], ..ExecOpts::default() }).await.unwrap();
    let call = runner.calls().pop().unwrap();
    let socket = "/var/lib/adytum/firecracker/jail/firecracker/adytum-test-f/root/v.sock";
    assert_eq!(call.argv[..6], strs(&["python3", "-I", "-c", RELAY, socket, "52"]));
    let request: serde_json::Value = serde_json::from_str(&call.argv[6]).unwrap();
    assert_eq!(request, serde_json::json!({ "argv": ["sh", "-c", "echo $A; id"], "env": [["A", "1"]], "user": "cell" }));
    d.exec(&name(), &strs(&["cat"]), ExecOpts { stdin: Some(b"in".to_vec()), ..ExecOpts::root() }).await.unwrap();
    let call = runner.calls().pop().unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&call.argv[6]).unwrap()["user"], "root");
    assert_eq!(call.stdin, b"in");
    assert!(matches!(d.exec(&name(), &strs(&["a\0b"]), ExecOpts::default()).await, Err(Error::Unsupported { .. })));
}

#[tokio::test]
async fn a_copy_is_written_inside_by_its_owner() {
    let (runner, _) = lima(leaked(ours(ID)), 10);
    let file = std::env::temp_dir().join(format!("adytum-fc-copy-{}", std::process::id()));
    std::fs::write(&file, b"x").unwrap();
    let root: GuestUser = "root".parse().unwrap();
    Firecracker::new(runner.clone()).copy_in(&name(), &file, "/opt/f", Some(&root)).await.unwrap();
    let dd = runner.argv().into_iter().filter(|a| a[0] == "python3").find(|a| a[6].contains("\"dd\"")).unwrap();
    let request: serde_json::Value = serde_json::from_str(&dd[6]).unwrap();
    assert_eq!(request["argv"], serde_json::json!(["dd", "of=/opt/f", "bs=1M", "status=none"]));
    assert_eq!(request["user"], "root");
    let _ = std::fs::remove_file(&file);
}

#[tokio::test]
async fn a_stop_asks_the_guest_to_power_off_then_clears_the_namespace_and_the_jail() {
    // Running for the record check and the first look, stopped after.
    let (runner, _) = lima(leaked(ours(ID)), 1);
    Firecracker::new(runner.clone()).stop(&name()).await.unwrap();
    let argv = runner.argv();
    let poweroff = argv.iter().position(|a| a[0] == "python3").unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&argv[poweroff][6]).unwrap(), serde_json::json!({ "argv": ["systemctl", "poweroff"], "env": [], "user": "root" }));
    assert!(poweroff < position(&argv, &["ip", "netns", "delete", "adytum-test-f"]));
    position(&argv, &["rm", "-rf", "--", "/var/lib/adytum/firecracker/jail/firecracker/adytum-test-f"]);
    assert!(!argv.iter().any(|a| a[..2] == strs(&["systemctl", "kill"])), "a guest that powers off is not killed");
}

#[tokio::test]
async fn a_cell_is_removed_only_when_its_folder_carries_the_recorded_id() {
    let (runner, _) = lima(leaked(ours(OTHER)), 0);
    assert!(matches!(Firecracker::new(runner.clone()).remove(&name(), &ID).await, Err(Error::NotFound { .. })));
    assert!(!runner.argv().iter().any(|a| a[0] == "rm" || a[0] == "systemctl" && a[1] == "stop"), "nothing removed");
    let (runner, _) = lima(leaked(ours(ID)), 0);
    Firecracker::new(runner.clone()).remove(&name(), &ID).await.unwrap();
    assert_eq!(runner.argv().last().unwrap(), &strs(&["rm", "-rf", "--", &format!("{CELLS}/adytum-test-f")]));
}

#[tokio::test]
async fn a_clone_copies_a_stopped_cells_disk_with_its_own_id_and_network() {
    let (running, _) = lima(leaked(format!("{CELLS}/adytum-test-src/id:{OTHER}\n")), 10);
    let mut to = spec(false);
    to.clone_from = Some("adytum-test-src".parse().unwrap());
    let from: CellName = "adytum-test-src".parse().unwrap();
    assert!(matches!(Firecracker::new(running.clone()).clone_cell(&from, &to, &ID).await, Err(Error::Unsupported { .. })));
    let (runner, _) = lima(leaked(format!("{CELLS}/adytum-test-src/id:{OTHER}\n{CELLS}/adytum-test-src/net:0\n")), 0);
    Firecracker::new(runner.clone()).clone_cell(&from, &to, &ID).await.unwrap();
    let calls = runner.calls();
    assert!(calls.iter().any(|c| c.argv == strs(&["cp", "--sparse=always", "--", &format!("{CELLS}/adytum-test-src/rootfs.ext4"), &format!("{CELLS}/adytum-test-f/rootfs.ext4")])));
    let net = calls.iter().find(|c| c.argv[0] == "dd" && c.argv[1].ends_with("/net")).unwrap();
    assert_eq!(net.stdin, b"1\n", "its own network");
}

#[tokio::test]
async fn a_listing_reads_ids_from_folders_and_states_from_units() {
    let (runner, _) = lima(leaked(format!("{}{CELLS}/adytum-test-g/id:{OTHER}\n", ours(ID))), 1);
    let listed = Firecracker::new(runner).list().await.unwrap();
    let states: Vec<(String, adytum::CellState, Option<CellId>)> = listed.into_iter().map(|l| (l.name.to_string(), l.state, l.id)).collect();
    assert_eq!(states, [("adytum-test-f".to_owned(), adytum::CellState::Running, Some(ID)), ("adytum-test-g".to_owned(), adytum::CellState::Stopped, Some(OTHER))]);
    let broken = Arc::new(FakeRunner::new(|_| failed(1, "find: permission denied")));
    assert!(matches!(Firecracker::new(broken).list().await, Err(Error::Tool { .. })), "a failed listing is an error, not an empty host");
}

#[test]
fn records_units_and_networks_parse_only_what_is_adytums() {
    let text = format!("{CELLS}/adytum-a/id:{ID}\n{CELLS}/adytum-a/net:3\n{CELLS}/pane/id:{ID}\n{CELLS}/adytum-b/net:99999\n/elsewhere/adytum-c/id:{ID}\n");
    assert_eq!(parse_records(&text), [Record { name: "adytum-a".parse().unwrap(), id: Some(ID), net: Some(3) }, Record { name: "adytum-b".parse().unwrap(), id: None, net: None }]);
    let units = parse_units(
        "adytum-firecracker-adytum-a.service loaded active running x\nother.service loaded active running y\nadytum-firecracker-pane.service loaded active running z\n",
    );
    assert_eq!(units.into_iter().map(|n| n.to_string()).collect::<Vec<_>>(), ["adytum-a"]);
    assert_eq!(free_net(&[]), Some(0));
    assert_eq!(veth_addresses(0), ("10.209.0.1".to_owned(), "10.209.0.2".to_owned()));
    assert_eq!(veth_addresses(64), ("10.209.1.1".to_owned(), "10.209.1.2".to_owned()));
    assert_eq!(veth_addresses(16383), ("10.209.255.253".to_owned(), "10.209.255.254".to_owned()));
    let sealed: serde_json::Value = serde_json::from_str(&config(&spec(true))).unwrap();
    assert_eq!(sealed["drives"][0]["path_on_host"], "/rootfs.ext4");
}

#[test]
fn the_namespace_drops_what_the_guest_sends_to_private_ranges_and_to_the_namespace_itself() {
    for range in ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "169.254.0.0/16", "100.64.0.0/10", "127.0.0.0/8"] {
        assert!(NAMESPACE_RULES.contains(range), "{range}");
    }
    assert!(NAMESPACE_RULES.contains("policy drop") && NAMESPACE_RULES.contains("iifname \"tap0\" drop") && NAMESPACE_RULES.contains("meta nfproto ipv6 drop"));
}

#[test]
fn a_cells_sizes_are_read_from_its_configuration_or_not_at_all() {
    let read = parse_bounds(&config(&spec(false))).unwrap();
    assert_eq!((read.cpus, read.memory_mib), (2, 1024));
    for bad in [
        "",
        "{}",
        "not json",
        r#"{"machine-config":{"vcpu_count":2}}"#,
        r#"{"machine-config":{"vcpu_count":0,"mem_size_mib":1024}}"#,
        r#"{"machine-config":{"vcpu_count":2,"mem_size_mib":"1024"}}"#,
        r#"{"machine-config":{"vcpu_count":300,"mem_size_mib":1024}}"#,
    ] {
        assert_eq!(parse_bounds(bad), None, "{bad}");
    }
}

#[tokio::test]
async fn a_cell_whose_limits_cannot_be_read_is_not_started() {
    for config in ["", "{}"] {
        let runner = Arc::new(FakeRunner::new(move |call: &Call| match call.argv[0].as_str() {
            "find" => ok(&ours(ID)),
            "cat" => ok(config),
            "systemctl" => failed(3, ""),
            _ => ok(""),
        }));
        assert!(matches!(Firecracker::new(runner.clone()).start(&name()).await, Err(Error::Unsupported { .. })), "{config:?}");
        assert!(!runner.argv().iter().any(|a| a[0] == "systemd-run" || a[0] == "ip"), "{:#?}", runner.argv());
    }
}

/// Firecracker shares guest memory only through a snapshot it is started
/// from, and lets a person in only through a console or its API.
#[test]
fn a_guest_has_no_console_no_snapshot_and_nothing_of_its_hosts_but_a_disk_a_card_and_a_socket() {
    for sealed in [true, false] {
        let config: serde_json::Value = serde_json::from_str(&config(&spec(sealed))).unwrap();
        let mut keys: Vec<&str> = config.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        let card: &[&str] = if sealed { &[] } else { &["network-interfaces"] };
        assert_eq!(keys, [&["boot-source", "drives", "machine-config"], card, &["vsock"]].concat());
        let boot = config["boot-source"]["boot_args"].as_str().unwrap();
        assert!(boot.contains("8250.nr_uarts=0") && !boot.contains("console="), "{boot}");
    }
}

#[tokio::test]
async fn a_cells_monitor_is_read_from_its_units_process() {
    const STATUS: &str = "Name:\tfirecracker\nUid:\t64000\t64000\t64000\t64000\nNoNewPrivs:\t1\nSeccomp:\t2\nSeccomp_filters:\t1\n";
    let answers = |pid: &'static str| {
        Arc::new(FakeRunner::new(move |call: &Call| match (call.argv[0].as_str(), call.argv.last().unwrap().as_str()) {
            ("systemctl", _) => ok(pid),
            ("cat", "/proc/412/status") => ok(STATUS),
            ("cat", _) => ok("0::/system.slice/adytum-firecracker-adytum-test-f.service\n"),
            ("readlink", _) => ok("mnt:[5]\nnet:[6]\nmnt:[1]\nnet:[2]\n"),
            ("ls", "/proc/412/root/") => ok("config.json\ndev\nvmlinux\n"),
            _ => failed(1, "not asked for"),
        }))
    };
    let seen = Firecracker::new(answers("412\n")).outside(&name()).await.unwrap().monitor.unwrap();
    assert_eq!((seen.uid, seen.seccomp, seen.no_new_privs), (Some(VMM_ID), Some(2), Some(1)));
    assert_eq!((seen.own_mounts, seen.own_network, seen.own_cgroup), (Some(true), Some(true), Some(true)));
    assert_eq!(seen.root, strs(&["config.json", "dev", "vmlinux"]));
    // systemd says 0 for a unit with no process.
    assert!(Firecracker::new(answers("0\n")).outside(&name()).await.is_err());

    let shared = parse_monitor(&name(), STATUS, "0::/user.slice/x.scope\n", "mnt:[1]\nnet:[2]\nmnt:[1]\nnet:[2]\n", "etc\n");
    assert_eq!((shared.own_mounts, shared.own_network, shared.own_cgroup), (Some(false), Some(false), Some(false)));
    let unread = parse_monitor(&name(), "", "", "", "");
    assert_eq!((unread.uid, unread.seccomp, unread.own_mounts, unread.own_network, unread.own_cgroup), (None, None, None, None, None));
}
