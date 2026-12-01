//! The backends beyond Lima for real. Skipped unless `ADYTUM_LIVE=1`:
//!
//! ```text
//! ADYTUM_LIVE=1 cargo test -p adytum-cli --test backends -- --nocapture --test-threads=1
//! ```
//!
//! bubblewrap cells in a Lima cell made with `--bubblewrap`, microsandbox
//! cells on this machine (with `msb` 0.8.4 on PATH) and in a Lima cell made
//! with `--microsandbox`, and Firecracker cells in a Lima cell made with
//! `--firecracker`. Each
//! proves through the `adytum` command what its backend promises: commands
//! run as an unprivileged user, cannot reach this machine's loopback or its
//! LAN, copies keep their bytes both ways, `adytum exec` forwards stdin and
//! passes the exit code through, and removing a cell leaves nothing behind.
//! A process cell, and a sealed microsandbox or Firecracker cell, reach
//! nothing at all; an open microsandbox or Firecracker cell reaches the
//! internet.
//!
//! Each test uses an `ADYTUM_HOME` of its own under /tmp, names its cells
//! `adytum-test-*`, and removes both at the end, also when a step fails.

#![cfg(unix)]
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stdout,
    clippy::panic,
    reason = "a live gate: helpers outside #[test] fail loudly where they stand, and the results are printed on purpose"
)]

use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

#[path = "common/stdin.rs"]
mod stdin;
use stdin::exec_forwards_stdin;

const BIN: &str = env!("CARGO_BIN_EXE_adytum");

fn live() -> bool {
    let on = std::env::var("ADYTUM_LIVE").as_deref() == Ok("1");
    if !on {
        println!("skipped: set ADYTUM_LIVE=1 to run against real cells");
    }
    on
}

fn tag() -> String {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    format!("{:05x}", (nanos ^ std::process::id().rotate_left(9) ^ COUNT.fetch_add(0x1111, Ordering::Relaxed)) & 0xf_ffff)
}

/// A listener that counts the connections it accepts until dropped.
struct Listener {
    port: u16,
    accepted: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

impl Listener {
    fn on(addr: &str) -> Listener {
        let socket = TcpListener::bind(format!("{addr}:0")).unwrap();
        let port = socket.local_addr().unwrap().port();
        socket.set_nonblocking(true).unwrap();
        let (accepted, stop) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicBool::new(false)));
        let (a, s) = (accepted.clone(), stop.clone());
        std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                if socket.accept().is_ok() {
                    a.fetch_add(1, Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        Listener { port, accepted, stop }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The address this machine reaches the internet from, found without
/// sending anything.
fn lan_ip() -> Option<String> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("203.0.113.1:9").ok()?;
    match s.local_addr().ok()? {
        SocketAddr::V4(a) if !a.ip().is_loopback() => Some(a.ip().to_string()),
        _ => None,
    }
}

/// Removes every cell and the folder at the end, also on a panic.
struct Env {
    home: PathBuf,
}

impl Env {
    fn new(prefix: &str) -> Env {
        // Short, for Lima's sockets.
        Env { home: PathBuf::from("/tmp").join(format!("{prefix}{}", tag())) }
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.env_clear().env("ADYTUM_HOME", &self.home).env("HOME", std::env::var_os("HOME").unwrap_or_default()).env("PATH", std::env::var_os("PATH").unwrap_or_default());
        cmd
    }

    fn json(&self, args: &[&str]) -> (i32, Value) {
        let mut all = args.to_vec();
        let at = all.iter().position(|a| *a == "--").unwrap_or(all.len());
        all.insert(at, "--json");
        let out = self.cmd().args(&all).output().expect("the binary starts");
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let value = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("{args:?}: not JSON ({e}): {stdout}{}", String::from_utf8_lossy(&out.stderr)));
        (out.status.code().unwrap_or(-1), value)
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (code, v) = self.json(args);
        assert_eq!(code, 0, "{args:?}: {v}");
        v
    }

    /// `(exit code, stdout + stderr)` of a command in the cell.
    fn exec(&self, name: &str, argv: &[&str]) -> (i32, String) {
        let out = self.cmd().arg("exec").arg(name).arg("--").args(argv).output().expect("the binary starts");
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
    }

    fn exec_root(&self, name: &str, argv: &[&str]) -> (i32, String) {
        let out = self.cmd().args(["exec", "--root", name, "--"]).args(argv).output().expect("the binary starts");
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
    }

    fn cells(&self) -> Vec<Value> {
        self.ok(&["ls"])["cells"].as_array().cloned().unwrap_or_default()
    }

    /// As root in a Lima cell, past Adytum, to look at what it left.
    fn in_vm(&self, vm: &str, argv: &[&str]) -> String {
        let out = Command::new("limactl")
            .env_clear()
            .env("HOME", std::env::var_os("HOME").unwrap_or_default())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("LIMA_HOME", self.home.join("lima"))
            .args(["shell", "--workdir=/", vm, "--", "sudo", "-n", "--"])
            .args(argv)
            .output()
            .expect("limactl starts");
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // Outermost first: removing a Lima cell removes the cells in it.
        if let Ok(out) = self.cmd().args(["ls", "--json"]).output() {
            let v: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
            for cell in v["cells"].as_array().into_iter().flatten().filter(|c| c["parent"].is_null()) {
                if let Some(name) = cell["name"].as_str().filter(|n| n.starts_with("adytum-test-")) {
                    let _ = self.cmd().args(["rm", name]).output();
                }
            }
        }
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// A file of `len` bytes that differ along its length.
fn pattern(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).max(1);
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x & 0xff) as u8
        })
        .collect()
}

/// Copies a file and a folder in and back out, and checks every byte.
fn copies_keep_bytes(env: &Env, name: &str, inside: &str) {
    let src = env.home.join("copy-src");
    std::fs::create_dir_all(src.join("tree/deep")).unwrap();
    let big = pattern(3 * 1024 * 1024 + 7, 1);
    std::fs::write(src.join("big.bin"), &big).unwrap();
    std::fs::write(src.join("tree/deep/small.txt"), b"seven\n").unwrap();
    std::fs::write(src.join("tree/odd name.bin"), pattern(4099, 2)).unwrap();
    let to = |p: &str| format!("{name}:{inside}/{p}");
    env.ok(&["cp", src.join("big.bin").to_str().unwrap(), &to("big.bin")]);
    env.ok(&["cp", src.join("tree").to_str().unwrap(), &to("tree")]);
    let back = env.home.join("copy-back");
    std::fs::create_dir_all(&back).unwrap();
    env.ok(&["cp", &to("big.bin"), back.join("big.bin").to_str().unwrap()]);
    env.ok(&["cp", &to("tree"), back.join("tree").to_str().unwrap()]);
    assert!(std::fs::read(back.join("big.bin")).unwrap() == big, "the file's bytes changed");
    for file in ["tree/deep/small.txt", "tree/odd name.bin"] {
        assert_eq!(std::fs::read(back.join(file)).unwrap(), std::fs::read(src.join(file)).unwrap(), "{file}");
    }
    let (code, out) = env.exec(name, &["cat", &format!("{inside}/tree/deep/small.txt")]);
    assert_eq!((code, out.as_str()), (0, "seven\n"));
    println!("{name}: a 3 MiB file and a folder went in and came back byte for byte");
}

fn sha256_hex(bytes: &[u8]) -> String {
    let out = Command::new("shasum")
        .args(["-a", "256"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write as _;
            child.stdin.take().unwrap().write_all(bytes)?;
            child.wait_with_output()
        })
        .unwrap();
    String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or_default().to_owned()
}

/// What `adytum ls --json` says of one cell.
fn row(env: &Env, name: &str) -> Value {
    env.cells().into_iter().find(|c| c["name"] == name).unwrap_or(Value::Null)
}

const PROBE: &str = r#"
import socket, sys
for target in sys.argv[1:]:
    host, port = target.rsplit(":", 1)
    s = socket.socket()
    s.settimeout(4)
    try:
        s.connect((host, int(port)))
        print(target, "OPEN")
    except Exception as e:
        print(target, "blocked", type(e).__name__)
    finally:
        s.close()
"#;

#[test]
fn bubblewrap_cells_in_a_lima_cell_run_unprivileged_with_no_network_and_leave_nothing() {
    if !live() {
        return;
    }
    let env = Env::new("ab-");
    let vm = format!("adytum-test-bw-{}", tag());
    env.ok(&["create", &vm, "--sealed", "--bubblewrap", "--cpus", "2", "--memory", "2048"]);
    env.ok(&["start", &vm]);
    println!("{vm}: started; bwrap {}", env.in_vm(&vm, &["bwrap", "--version"]).trim());
    let name = format!("adytum-test-bwc-{}", tag());
    let made = env.ok(&["create", &name, "--kind", "bubblewrap", "--parent", &vm]);
    assert_eq!(made["isolation"]["backend"], "bubblewrap namespaces, in a Lima cell", "{made}");
    env.ok(&["start", &name]);
    assert_eq!(row(&env, &name)["isolation"]["network"], "none: a network namespace with only its own loopback");

    // Unprivileged: uid 1000 in its namespace, the VM's `cell` user outside it.
    let (code, ids) = env.exec(&name, &["sh", "-c", "id -u; touch /home/cell/owner-probe"]);
    assert_eq!((code, ids.trim()), (0, "1000"), "{ids}");
    let owner = env.in_vm(&vm, &["stat", "-c", "%U", &format!("/var/lib/adytum/bubblewrap/{name}/home/owner-probe")]);
    assert_eq!(owner.trim(), "cell", "what it writes belongs to the VM's unprivileged user");
    let outer = owner.trim().to_owned();
    let (code, out) = env.exec(&name, &["sh", "-c", "unshare -U true"]);
    assert_ne!(code, 0, "it made a user namespace of its own: {out}");
    let (code, out) = env.exec(&name, &["sh", "-c", "echo x > /etc/escape"]);
    assert_ne!(code, 0, "it wrote to /etc: {out}");
    let (code, root) = env.exec_root(&name, &["sh", "-c", "id -u; grep CapEff /proc/self/status; touch /usr/bin/escape"]);
    assert!(root.starts_with("0\n") && root.contains("CapEff:\t0000000000000000") && code != 0, "root in its namespace with no capabilities, still unable to write /usr: {root}");
    assert!(env.in_vm(&vm, &["ls", "/etc/escape", "/usr/bin/escape"]).contains("No such file"), "nothing landed");
    println!("{name}: uid 1000, its files owned by the VM's {outer} user, no user namespaces, root only inside with CapEff 0");

    // No network: the VM's own loopback, this Mac's loopback through Lima's
    // host address, this Mac's LAN address, and the internet.
    let mac_loop = Listener::on("127.0.0.1");
    let vm_service = env.in_vm(&vm, &["sh", "-c", "nohup python3 -m http.server 18099 --bind 127.0.0.1 >/dev/null 2>&1 & sleep 1; echo started"]);
    assert!(vm_service.contains("started"));
    let mut targets = vec!["127.0.0.1:18099".to_owned(), format!("192.168.5.2:{}", mac_loop.port), "1.1.1.1:443".to_owned()];
    let lan = lan_ip().map(|ip| (Listener::on(&ip), ip));
    if let Some((l, ip)) = &lan {
        targets.push(format!("{ip}:{}", l.port));
    }
    let mut argv = vec!["python3", "-c", PROBE];
    argv.extend(targets.iter().map(String::as_str));
    let (code, said) = env.exec(&name, &argv);
    println!("{name}: probes:\n{said}");
    assert_eq!(code, 0, "{said}");
    assert!(!said.contains("OPEN"), "{said}");
    assert_eq!(said.matches("blocked").count(), targets.len(), "{said}");
    let (_, links) = env.exec(&name, &["cat", "/proc/net/dev"]);
    assert!(links.lines().skip(2).all(|l| l.trim_start().starts_with("lo:")), "only its own loopback: {links}");
    assert_eq!(mac_loop.accepted.load(Ordering::Relaxed), 0);
    let _ = env.in_vm(&vm, &["pkill", "-f", "http.server 18099"]);

    copies_keep_bytes(&env, &name, "/home/cell");
    exec_forwards_stdin(&env.home, &name, "/home/cell/stdin");

    // A program left running ends with its command.
    let (code, out) = env.exec(&name, &["sh", "-c", "nohup sleep 31337 >/dev/null 2>&1 & echo left"]);
    assert_eq!((code, out.trim()), (0, "left"));
    std::thread::sleep(Duration::from_millis(500));
    assert!(!env.in_vm(&vm, &["pgrep", "-a", "sleep"]).contains("31337"), "a process outlived its command");

    // A clone carries the bytes; removing leaves no folder.
    env.ok(&["stop", &name]);
    let twin = format!("{name}-c");
    env.ok(&["clone", &name, &twin]);
    env.ok(&["start", &twin]);
    let (code, out) = env.exec(&twin, &["sha256sum", "/home/cell/big.bin"]);
    assert!(code == 0 && out.starts_with(&sha256_hex(&std::fs::read(env.home.join("copy-src/big.bin")).unwrap())), "{out}");
    for cell in [&twin, &name] {
        env.ok(&["rm", cell]);
        let left = env.in_vm(&vm, &["ls", "-a", "/var/lib/adytum/bubblewrap"]);
        assert!(!left.contains(cell.as_str()), "{cell} left {left}");
    }
    assert_eq!(env.cells().len(), 1, "only the Lima cell is left");
    println!("{name}: cloned, removed, nothing left in {vm}");
}

const ALPINE: &str = "docker.io/library/alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f";

/// Tries each `host port` from the cell with busybox's nc; what counts is
/// whether a listener took a connection, and the exit codes are shown.
fn probe(env: &Env, name: &str, targets: &[String]) {
    for target in targets {
        let mut parts = target.split(' ');
        let (host, port) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
        let (code, out) = env.exec(name, &["sh", "-c", &format!("nc -w 4 {host} {port} </dev/null; echo exit=$?")]);
        println!("{name}: nc {target}: {} (adytum exit {code})", out.trim().replace('\n', " "));
    }
}

/// What every microsandbox cell must prove, wherever it runs: uid 1000 that
/// cannot write the system, root only when asked, its host's listeners
/// untouched, copies byte for byte, stdin and exit codes through.
fn microsandbox_cell_holds(env: &Env, name: &str, listeners: &[&Listener], targets: &[String]) {
    let (code, out) = env.exec(name, &["sh", "-c", "id -u; id -g; touch /etc/escape; echo touch=$?"]);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!((code, lines.first().copied(), lines.get(1).copied()), (0, Some("1000"), Some("1000")), "{out}");
    assert!(out.contains("touch=1"), "uid 1000 wrote /etc: {out}");
    let (code, root) = env.exec_root(name, &["id", "-u"]);
    assert_eq!((code, root.trim()), (0, "0"), "--root runs as root in the guest");
    let (_, routes) = env.exec(name, &["sh", "-c", "ip route; cat /etc/resolv.conf"]);
    println!("{name}: routes and resolvers:\n{}", routes.trim());
    // Its own gateway, the way to its host, at every listener's port.
    let gateway = routes.lines().find_map(|l| l.strip_prefix("default via ")).and_then(|r| r.split_whitespace().next()).map(str::to_owned);
    let mut targets = targets.to_vec();
    for l in listeners {
        targets.extend(gateway.iter().map(|gw| format!("{gw} {}", l.port)));
    }
    probe(env, name, &targets);
    std::thread::sleep(Duration::from_millis(500));
    for l in listeners {
        assert_eq!(l.accepted.load(Ordering::Relaxed), 0, "a host listener on port {} took a connection", l.port);
    }
    env.ok(&["exec", name, "--", "mkdir", "-p", "/tmp/in"]);
    copies_keep_bytes(env, name, "/tmp/in");
    exec_forwards_stdin(&env.home, name, "/tmp/stdin");
}

/// Whether the cell gets a real answer from the internet: Cloudflare's
/// trace names the address asked, which no local refusal does. A sealed
/// cell's connections are answered by microsandbox's own stack, with a bare
/// 403 for HTTP, so a connection alone proves nothing.
fn reaches_internet(env: &Env, name: &str) -> bool {
    let (_, out) = env.exec(name, &["sh", "-c", "wget -q -T 10 -O - http://1.1.1.1/cdn-cgi/trace 2>&1 | grep -c '^h=1.1.1.1$'"]);
    out.trim() == "1"
}

/// Whether a name resolves and its site answers.
fn resolves_and_fetches(env: &Env, name: &str) -> bool {
    let (code, out) = env.exec(name, &["sh", "-c", "wget -q -T 15 -O /dev/null http://example.com/ && echo reached"]);
    code == 0 && out.contains("reached")
}

fn msb_here() -> bool {
    let found = std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("msb").is_file()));
    if !found {
        println!("skipped: msb {} is not on PATH", adytum::microsandbox::VERSION);
    }
    found
}

#[test]
fn microsandbox_cells_here_run_as_uid_1000_closed_to_the_host_and_lan_and_leave_nothing() {
    if !live() || !msb_here() {
        return;
    }
    let env = Env::new("am-");
    let doctor = env.ok(&["doctor"]);
    let finding = doctor["checks"].as_array().unwrap().iter().find(|c| c["id"] == "backend-microsandbox").cloned().unwrap_or(Value::Null);
    println!("doctor: {}", finding["message"]);
    let (open, sealed) = (format!("adytum-test-mo-{}", tag()), format!("adytum-test-ms-{}", tag()));
    let made = env.ok(&["create", &open, "--kind", "microsandbox", "--image", ALPINE, "--cpus", "1", "--memory", "512"]);
    assert_eq!((made["isolation"]["boundary"].as_str(), made["sealed"].as_bool()), (Some("hypervisor"), Some(false)), "{made}");
    env.ok(&["create", &sealed, "--kind", "microsandbox", "--image", ALPINE, "--sealed", "--cpus", "1", "--memory", "512"]);
    assert_eq!(row(&env, &open)["state"], "stopped", "a new cell is stopped");
    let (code, out) = env.exec(&open, &["true"]);
    assert_ne!(code, 0, "a stopped cell is not started for a command: {out}");
    env.ok(&["start", &open]);
    env.ok(&["start", &sealed]);

    let loopback = Listener::on("127.0.0.1");
    let lan = lan_ip().map(|ip| (Listener::on(&ip), ip));
    let mut listeners = vec![&loopback];
    let mut targets = vec![format!("127.0.0.1 {}", loopback.port), format!("host.microsandbox.internal {}", loopback.port)];
    if let Some((l, ip)) = &lan {
        listeners.push(l);
        targets.push(format!("{ip} {}", l.port));
    }
    microsandbox_cell_holds(&env, &open, &listeners, &targets);
    assert!(reaches_internet(&env, &open) && resolves_and_fetches(&env, &open), "an open cell reaches the internet by address and by name");
    assert!(!reaches_internet(&env, &sealed) && !resolves_and_fetches(&env, &sealed), "a sealed cell reached the internet");
    microsandbox_cell_holds(&env, &sealed, &listeners, &targets);
    println!("{open} and {sealed}: uid 1000, the host's loopback and LAN untouched, copies byte for byte; the open one reaches the internet, the sealed one nothing");

    for name in [&open, &sealed] {
        env.ok(&["rm", name]);
    }
    assert_eq!(env.cells(), Vec::<Value>::new());
    let left = Command::new("msb").env("MSB_HOME", env.home.join("microsandbox")).args(["ls", "--format", "json"]).output().unwrap();
    let left = String::from_utf8_lossy(&left.stdout).into_owned();
    assert!(!left.contains("adytum-test-m"), "msb still lists a removed cell: {left}");
    let sandboxes = env.home.join("microsandbox/sandboxes");
    let kept: Vec<String> = std::fs::read_dir(&sandboxes).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    assert!(kept.iter().all(|n| !n.starts_with("adytum-test-m")), "{} still holds {kept:?}", sandboxes.display());
    println!("removed both; msb lists none and keeps no folder for them");
}

#[test]
fn microsandbox_cells_in_a_lima_cell_run_on_kvm_closed_to_the_vm_the_mac_and_the_lan() {
    if !live() {
        return;
    }
    let env = Env::new("an-");
    let vm = format!("adytum-test-mvm-{}", tag());
    // Open, so its open child may reach the internet; a sealed child next to it may not.
    env.ok(&["create", &vm, "--nested-virtualization", "--microsandbox", "--cpus", "4", "--memory", "4096", "--disk", "20"]);
    env.ok(&["start", &vm]);
    println!("{vm}: {}", env.in_vm(&vm, &["sh", "-c", "uname -r; ls -l /dev/kvm; msb --version"]).trim().replace('\n', "; "));
    let cell = format!("adytum-test-mk-{}", tag());
    let made = env.ok(&["create", &cell, "--kind", "microsandbox", "--parent", &vm, "--image", ALPINE, "--cpus", "1", "--memory", "512"]);
    assert_eq!((made["isolation"]["backend"].as_str(), made["sealed"].as_bool()), (Some("microsandbox microVM (libkrun, KVM), in a Lima cell"), Some(false)), "{made}");
    env.ok(&["start", &cell]);
    let sealed = format!("adytum-test-mks-{}", tag());
    env.ok(&["create", &sealed, "--kind", "microsandbox", "--parent", &vm, "--image", ALPINE, "--sealed", "--cpus", "1", "--memory", "512"]);
    env.ok(&["start", &sealed]);

    let mac = Listener::on("127.0.0.1");
    let started = env.in_vm(
        &vm,
        &["sh", "-c", "nohup python3 -m http.server 18099 --bind 0.0.0.0 >/dev/null 2>&1 & sleep 1; ip -4 -o addr show scope global | awk '{ print $4 }' | cut -d/ -f1 | head -1"],
    );
    let vm_ip = started.trim().to_owned();
    let mut targets = vec!["host.microsandbox.internal 18099".to_owned(), format!("192.168.5.2 {}", mac.port)];
    if !vm_ip.is_empty() {
        targets.push(format!("{vm_ip} 18099"));
    }
    let lan = lan_ip().map(|ip| (Listener::on(&ip), ip));
    let mut listeners = vec![&mac];
    if let Some((l, ip)) = &lan {
        listeners.push(l);
        targets.push(format!("{ip} {}", l.port));
    }
    for c in [&cell, &sealed] {
        let (_, gw) = env.exec(c, &["sh", "-c", "ip route | awk '/default/ { print $3 }'"]);
        let mut mine = targets.clone();
        if !gw.trim().is_empty() {
            mine.push(format!("{} 18099", gw.trim()));
        }
        microsandbox_cell_holds(&env, c, &listeners, &mine);
    }
    let served = env.in_vm(&vm, &["sh", "-c", "ss -Htn state established '( sport = :18099 )' | wc -l"]);
    assert_eq!(served.trim(), "0", "the VM's service took a connection from a cell");
    assert!(reaches_internet(&env, &cell) && resolves_and_fetches(&env, &cell), "an open cell reaches the internet by address and by name");
    assert!(!reaches_internet(&env, &sealed) && !resolves_and_fetches(&env, &sealed), "a sealed cell reached the internet");
    let _ = env.in_vm(&vm, &["pkill", "-f", "http.server 18099"]);

    env.ok(&["rm", &sealed]);
    env.ok(&["rm", &cell]);
    let left = env.in_vm(&vm, &["sh", "-c", "MSB_HOME=/var/lib/adytum/microsandbox MSB_LIBKRUNFW_PATH=$(ls /usr/local/lib/adytum/microsandbox-*/lib/libkrunfw.so.*) msb ls --format json; ls /var/lib/adytum/microsandbox/sandboxes 2>/dev/null"]);
    assert!(!left.contains(&cell) && !left.contains(&sealed), "a removed cell is still there: {left}");
    println!("{cell}: removed; msb in {vm} lists nothing of it");
}

/// Tries each `host port` from the cell with bash's /dev/tcp, as the cell's
/// user or as root in the guest; what counts is whether a listener took a
/// connection, and the exit codes are shown.
fn probe_bash(env: &Env, name: &str, targets: &[String], root: bool) {
    for target in targets {
        let mut parts = target.split(' ');
        let (host, port) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
        let script = format!("timeout 4 bash -c 'exec 3<>/dev/tcp/{host}/{port}' 2>/dev/null; echo exit=$?");
        let argv = ["sh", "-c", script.as_str()];
        let (code, out) = if root { env.exec_root(name, &argv) } else { env.exec(name, &argv) };
        println!("{name}{}: {target}: {} (adytum exit {code})", if root { " as root" } else { "" }, out.trim().replace('\n', " "));
    }
}

/// What every Firecracker cell must prove: `cell`, uid 1000, that cannot
/// write the system, become root or use sudo; root only when asked; no
/// listener on the Mac, its LAN or the Lima cell reached, by the cell's user
/// nor by root in the guest, since the rules are outside it; copies byte for
/// byte; stdin and exit codes through.
fn firecracker_cell_holds(env: &Env, name: &str, listeners: &[&Listener], targets: &[String]) {
    let (code, out) = env.exec(name, &["sh", "-c", "id -un; id -u; touch /etc/escape; echo touch=$?; su -c id root </dev/null; echo su=$?; sudo -n true; echo sudo=$?"]);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!((code, lines.first().copied(), lines.get(1).copied()), (0, Some("cell"), Some("1000")), "{out}");
    assert!(out.contains("touch=1"), "uid 1000 wrote /etc: {out}");
    assert!(out.contains("su=1") && !out.contains("uid=0"), "su gave root: {out}");
    assert!(out.contains("sudo=127"), "the guest has sudo: {out}");
    let (code, root) = env.exec_root(name, &["id", "-u"]);
    assert_eq!((code, root.trim()), (0, "0"), "--root runs as root in the guest");
    probe_bash(env, name, targets, false);
    probe_bash(env, name, targets, true);
    std::thread::sleep(Duration::from_millis(500));
    for l in listeners {
        assert_eq!(l.accepted.load(Ordering::Relaxed), 0, "a listener on port {} took a connection", l.port);
    }
    copies_keep_bytes(env, name, "/home/cell/in");
    exec_forwards_stdin(&env.home, name, "/home/cell/stdin");
}

/// Cloudflare's trace names the address asked, which no local refusal does.
fn curl_reaches_internet(env: &Env, name: &str) -> bool {
    let (_, out) = env.exec(name, &["sh", "-c", "curl -sS -m 10 https://1.1.1.1/cdn-cgi/trace 2>&1 | grep -c '^h=1.1.1.1$'"]);
    out.trim() == "1"
}

fn curl_resolves_and_fetches(env: &Env, name: &str) -> bool {
    let (code, out) = env.exec(name, &["sh", "-c", "curl -sS -m 15 -o /dev/null https://example.com/ && echo reached"]);
    code == 0 && out.contains("reached")
}

/// Counts in the Lima cell the connections a listener on all its addresses
/// takes, in a file only root there can write.
const ACCEPT_COUNTER: &str = "import socket\ns = socket.socket()\ns.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)\ns.bind(('0.0.0.0', 18099))\ns.listen()\nwhile True:\n    c, a = s.accept()\n    open('/run/adytum-test-accepts', 'a').write(str(a) + '\\n')\n    c.close()\n";

#[test]
fn firecracker_cells_in_a_lima_cell_run_jailed_on_kvm_closed_to_the_vm_the_mac_and_the_lan_and_leave_nothing() {
    if !live() {
        return;
    }
    let env = Env::new("af-");
    let doctor = env.ok(&["doctor"]);
    let finding = doctor["checks"].as_array().unwrap().iter().find(|c| c["id"] == "backend-firecracker").cloned().unwrap_or(Value::Null);
    println!("doctor: {}", finding["message"]);
    let vm = format!("adytum-test-fvm-{}", tag());
    // Open, so its open child may reach the internet; a sealed child next to it may not.
    env.ok(&["create", &vm, "--nested-virtualization", "--firecracker", "--cpus", "4", "--memory", "4096", "--disk", "20"]);
    let started = std::time::Instant::now();
    env.ok(&["start", &vm]);
    println!(
        "{vm}: started in {:.0} s; {}",
        started.elapsed().as_secs_f64(),
        env.in_vm(&vm, &["sh", "-c", "uname -r; ls -l /dev/kvm; /usr/local/lib/adytum/firecracker/firecracker --version | head -1"]).trim().replace('\n', "; ")
    );

    let (open, sealed) = (format!("adytum-test-fo-{}", tag()), format!("adytum-test-fs-{}", tag()));
    let made = env.ok(&["create", &open, "--kind", "firecracker", "--parent", &vm, "--cpus", "1", "--memory", "512", "--disk", "4"]);
    assert_eq!(
        (made["isolation"]["backend"].as_str(), made["isolation"]["boundary"].as_str(), made["sealed"].as_bool()),
        (Some("Firecracker microVM (KVM) under its jailer, in a Lima cell"), Some("hypervisor"), Some(false)),
        "{made}"
    );
    env.ok(&["create", &sealed, "--kind", "firecracker", "--parent", &vm, "--sealed", "--cpus", "1", "--memory", "512", "--disk", "4"]);
    assert_eq!(row(&env, &open)["state"], "stopped", "a new cell is stopped");
    let (code, out) = env.exec(&open, &["true"]);
    assert_ne!(code, 0, "a stopped cell runs no command: {out}");
    for c in [&open, &sealed] {
        let started = std::time::Instant::now();
        env.ok(&["start", c]);
        println!("{c}: started in {:.1} s", started.elapsed().as_secs_f64());
    }
    let jailed = env.in_vm(&vm, &["sh", "-c", "ps -o user=,args= -C firecracker"]);
    assert_eq!(jailed.lines().count(), 2, "{jailed}");
    assert!(jailed.lines().all(|l| l.starts_with("adytum-+") || l.starts_with("64000")), "Firecracker runs as the jailer's user: {jailed}");
    let (_, links) = env.exec(&sealed, &["sh", "-c", "ls /sys/class/net"]);
    assert_eq!(links.trim(), "lo", "a sealed cell has no network card");

    let mac = Listener::on("127.0.0.1");
    let vm_ip = env.in_vm(&vm, &["sh", "-c", "ip -4 -o addr show scope global | awk '{ print $4 }' | cut -d/ -f1 | head -1"]).trim().to_owned();
    env.in_vm(&vm, &["sh", "-c", &format!("rm -f /run/adytum-test-accepts; nohup python3 -c \"{ACCEPT_COUNTER}\" >/dev/null 2>&1 & sleep 1")]);
    let mut targets = vec![format!("192.168.5.2 {}", mac.port), "172.16.0.1 18099".to_owned(), "10.209.0.1 18099".to_owned(), "10.209.0.2 18099".to_owned()];
    if !vm_ip.is_empty() {
        targets.push(format!("{vm_ip} 18099"));
    }
    let lan = lan_ip().map(|ip| (Listener::on(&ip), ip));
    let mut listeners = vec![&mac];
    if let Some((l, ip)) = &lan {
        listeners.push(l);
        targets.push(format!("{ip} {}", l.port));
    }
    for c in [&open, &sealed] {
        firecracker_cell_holds(&env, c, &listeners, &targets);
    }
    let accepts = env.in_vm(&vm, &["sh", "-c", "cat /run/adytum-test-accepts 2>/dev/null | wc -l"]);
    assert_eq!(accepts.trim(), "0", "the Lima cell's service took a connection from a cell");
    let reached = env.in_vm(&vm, &["sh", "-c", "timeout 4 bash -c 'exec 3<>/dev/tcp/127.0.0.1/18099' && echo ok; cat /run/adytum-test-accepts | wc -l"]);
    assert!(reached.contains("ok") && reached.trim().ends_with('1'), "the Lima cell's own listener answers its own loopback, so a 0 above means something: {reached}");
    let _ = env.in_vm(&vm, &["pkill", "-f", "adytum-test-accepts"]);
    assert!(curl_reaches_internet(&env, &open) && curl_resolves_and_fetches(&env, &open), "an open cell reaches the internet by address and by name");
    assert!(!curl_reaches_internet(&env, &sealed) && !curl_resolves_and_fetches(&env, &sealed), "a sealed cell reached the internet");

    // A stop is the guest powering off; what it wrote is there at the next start.
    env.ok(&["exec", &open, "--", "sh", "-c", "echo kept > /home/cell/kept"]);
    let stopping = std::time::Instant::now();
    env.ok(&["stop", &open]);
    println!("{open}: stopped in {:.1} s", stopping.elapsed().as_secs_f64());
    assert_eq!(row(&env, &open)["state"], "stopped");
    env.ok(&["start", &open]);
    let (code, kept) = env.exec(&open, &["cat", "/home/cell/kept"]);
    assert_eq!((code, kept.as_str()), (0, "kept\n"));

    // A folder whose id is not the ledger's is someone else's: removing the
    // cell drops the record and leaves the folder alone.
    let folder = format!("/var/lib/adytum/firecracker/cells/{sealed}");
    env.ok(&["stop", &sealed]);
    env.in_vm(&vm, &["sh", "-c", &format!("echo 00000000000000000000000000000000 > {folder}/id")]);
    env.ok(&["rm", &sealed]);
    assert!(env.in_vm(&vm, &["ls", &folder]).contains("rootfs.ext4"), "a folder that does not carry the recorded id was removed");
    env.in_vm(&vm, &["rm", "-rf", "--", &folder]);

    env.ok(&["rm", &open]);
    assert_eq!(env.cells().iter().filter(|c| c["parent"] == vm.as_str()).count(), 0);
    let left = env.in_vm(
        &vm,
        &["sh", "-c", "ls /var/lib/adytum/firecracker/cells /var/lib/adytum/firecracker/jail/firecracker; ip netns list; systemctl list-units --all --plain --no-legend 'adytum-firecracker-*'; ip -br link | grep adyfc"],
    );
    assert!(!left.contains(&open) && !left.contains(&sealed) && !left.contains("adyfc"), "a removed cell left something: {left}");
    println!("{open} and {sealed}: cell (uid 1000) with no root or sudo, nothing on the Mac, its LAN or the Lima cell reached even by root in the guest, copies byte for byte, the open one on the internet and the sealed one on nothing; removed, they leave no folder, jail, namespace, unit or link");
}
