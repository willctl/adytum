//! Process cells for real. Skipped unless `ADYTUM_LIVE=1`:
//!
//! ```text
//! ADYTUM_LIVE=1 cargo test -p adytum-cli --test process -- --nocapture --test-threads=1
//! ```
//!
//! A Seatbelt cell on this Mac, and bubblewrap cells in a Lima cell made
//! with `--bubblewrap`. Each proves through the `adytum` command what a
//! process cell promises: its commands run as an unprivileged user and
//! cannot become root, write nowhere but the cell's folder, reach neither
//! this machine's loopback nor its LAN nor the internet, copies keep their
//! bytes both ways, `adytum exec` forwards stdin and passes the exit code
//! through, and removing a cell leaves no folder and no process behind.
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

#[cfg(target_os = "macos")]
#[test]
fn a_seatbelt_cell_runs_as_you_unprivileged_with_no_network_and_leaves_nothing() {
    if !live() {
        return;
    }
    let env = Env::new("ad-sb-");
    let name = format!("adytum-test-sb-{}", tag());
    let made = env.ok(&["create", &name, "--kind", "seatbelt"]);
    assert_eq!((made["sealed"].as_bool(), made["isolation"]["boundary"].as_str()), (Some(true), Some("shared_kernel")), "{made}");
    env.ok(&["start", &name]);
    let (_, home) = env.exec(&name, &["/bin/pwd"]);
    let home = home.trim().to_owned();
    println!("{name}: its home is {home}");

    // Unprivileged: not root, no sudo, no write outside its folder.
    let (code, uid) = env.exec(&name, &["/usr/bin/id", "-u"]);
    assert_eq!(code, 0, "{uid}");
    assert_ne!(uid.trim(), "0");
    let (code, out) = env.exec(&name, &["/usr/bin/sudo", "-n", "true"]);
    assert_ne!(code, 0, "sudo ran: {out}");
    let (code, _) = env.exec_root(&name, &["/usr/bin/id", "-u"]);
    assert_ne!(code, 0, "--root is refused in a Seatbelt cell");
    let outside = env.home.join("outside.txt");
    let (code, out) = env.exec(&name, &["/bin/sh", "-c", &format!("echo x > '{}'", outside.display())]);
    assert!(code != 0 && !outside.exists(), "it wrote outside its folder: {out}");
    let user_home = std::env::var("HOME").unwrap();
    let (code, out) = env.exec(&name, &["/bin/ls", &user_home]);
    assert_ne!(code, 0, "it listed your home folder: {out}");
    println!("{name}: uid {}, sudo refused, no write outside its folder, your home unreadable", uid.trim());

    // No network: this machine's loopback and LAN, and the internet.
    let loopback = Listener::on("127.0.0.1");
    let mut targets = vec![format!("127.0.0.1 {}", loopback.port), format!("localhost {}", loopback.port), "1.1.1.1 443".to_owned()];
    let lan = lan_ip().map(|ip| (Listener::on(&ip), ip));
    if let Some((l, ip)) = &lan {
        targets.push(format!("{ip} {}", l.port));
    }
    for target in &targets {
        let mut argv = vec!["/usr/bin/nc", "-z", "-w", "3"];
        argv.extend(target.split(' '));
        let (code, out) = env.exec(&name, &argv);
        println!("{name}: nc {target}: exit {code} {}", out.trim());
        assert_ne!(code, 0, "{target} was reachable: {out}");
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(loopback.accepted.load(Ordering::Relaxed), 0, "the loopback listener took a connection");
    if let Some((l, _)) = &lan {
        assert_eq!(l.accepted.load(Ordering::Relaxed), 0, "the LAN listener took a connection");
    }

    copies_keep_bytes(&env, &name, &home);
    exec_forwards_stdin(&env.home, &name, &format!("{home}/stdin"));

    // A clone carries the bytes; a running source is refused.
    let (code, _) = env.json(&["clone", &name, &format!("{name}-c")]);
    assert_ne!(code, 0, "a running source is refused");
    env.ok(&["stop", &name]);
    let twin = format!("{name}-c");
    env.ok(&["clone", &name, &twin]);
    env.ok(&["start", &twin]);
    let twin_home = home.replace(&name, &twin);
    let (code, out) = env.exec(&twin, &["/usr/bin/shasum", "-a", "256", &format!("{twin_home}/big.bin")]);
    let want = sha256_hex(&std::fs::read(env.home.join("copy-src/big.bin")).unwrap());
    assert!(code == 0 && out.starts_with(&want), "{out}");
    env.ok(&["rm", &twin]);

    // Removing it leaves no folder and no process.
    env.ok(&["start", &name]);
    let marker = (300_000 + std::process::id() % 100_000).to_string();
    let (code, out) = env.exec(&name, &["/bin/sh", "-c", &format!("/usr/bin/nohup /bin/sleep {marker} >/dev/null 2>&1 &")]);
    assert_eq!(code, 0, "{out}");
    env.ok(&["rm", &name]);
    let folder = PathBuf::from(&home).parent().unwrap().to_path_buf();
    assert!(!folder.exists(), "{} is still there", folder.display());
    let left = Command::new("pgrep").args(["-f", &format!("^/bin/sleep {marker}$")]).output().unwrap();
    assert!(left.stdout.is_empty(), "a process outlived the cell: {}", String::from_utf8_lossy(&left.stdout));
    assert_eq!(env.cells(), Vec::<Value>::new());
    println!("{name}: removed, with no folder and no process left");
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
