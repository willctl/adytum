//! WSL cells for real, on a Windows host with WSL 2. Skipped unless
//! `ADYTUM_LIVE=1`:
//!
//! ```text
//! $env:ADYTUM_LIVE=1; cargo test -p adytum-cli --test wsl -- --nocapture --test-threads=1
//! ```
//!
//! An open and a sealed cell, made through the `adytum` command, prove what
//! a WSL cell promises: commands run as the cell's own unprivileged user
//! with no sudo, no Windows drive, no Windows program and no vsock; neither
//! cell reaches this machine's loopback or LAN address, nor the WSL VM's
//! gateway, nor a listener root starts in the distro, which root reaches,
//! so the guard is what stops them; the open cell gets a real answer from
//! the internet and the sealed one does not; copies keep their bytes both
//! ways; `adytum exec` forwards stdin and passes the exit code through; the
//! guard and the cell's files hold after a stop and a start; the other WSL
//! distros on this machine keep their state; and removing a cell leaves no
//! distro and no folder.
//!
//! The test uses an `ADYTUM_HOME` of its own under the temporary folder,
//! names its cells `adytum-test-*`, and removes both at the end, also when
//! a step fails.

#![cfg(windows)]
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stdout,
    clippy::panic,
    reason = "a live gate: helpers outside #[test] fail loudly where they stand, and the results are printed on purpose"
)]

use std::io::Write as _;
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_adytum");

/// What `adytum`, `wsl.exe` and `curl.exe` need of the environment on
/// Windows.
const WINDOWS_ENV: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "windir",
    "PATH",
    "PATHEXT",
    "ComSpec",
    "USERPROFILE",
    "USERNAME",
    "USERDOMAIN",
    "LOCALAPPDATA",
    "APPDATA",
    "ProgramData",
    "ProgramFiles",
    "TEMP",
    "TMP",
];

fn live() -> bool {
    let on = std::env::var("ADYTUM_LIVE").as_deref() == Ok("1");
    if !on {
        println!("skipped: set ADYTUM_LIVE=1 to run against real cells");
    }
    on
}

fn tag() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    format!("{:05x}", (nanos ^ std::process::id().rotate_left(9)) & 0xf_ffff)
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

    fn count(&self) -> u32 {
        std::thread::sleep(Duration::from_millis(300));
        self.accepted.load(Ordering::Relaxed)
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

/// `wsl --list --quiet` and `--verbose`, as text.
fn wsl(args: &[&str]) -> String {
    let out = Command::new("wsl.exe").args(args).env("WSL_UTF8", "1").output().expect("wsl.exe starts");
    String::from_utf8_lossy(&out.stdout).chars().filter(|&c| c != '\0').collect()
}

/// The distros that are not this test's, each with its state.
fn other_distros() -> Vec<String> {
    let mut rows: Vec<String> = wsl(&["--list", "--verbose"])
        .lines()
        .skip(1)
        .map(|l| l.trim().trim_start_matches('*').split_whitespace().take(2).collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty() && !l.starts_with("adytum-test-"))
        .collect();
    rows.sort();
    rows
}

/// Removes every cell and the folder at the end, also on a panic.
struct Env {
    home: PathBuf,
}

impl Env {
    fn new() -> Env {
        Env { home: std::env::temp_dir().join(format!("ad-wsl-{}", tag())) }
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.env_clear().env("ADYTUM_HOME", &self.home);
        for key in WINDOWS_ENV {
            if let Some(v) = std::env::var_os(key) {
                cmd.env(key, v);
            }
        }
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

    /// `adytum exec` with `input` on its stdin.
    fn piped(&self, name: &str, argv: &[&str], input: &[u8]) -> (i32, Vec<u8>) {
        let mut child =
            self.cmd().arg("exec").arg(name).arg("--").args(argv).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("the binary starts");
        let mut stdin = child.stdin.take().unwrap();
        let input = input.to_vec();
        let feeder = std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
        let out = child.wait_with_output().unwrap();
        feeder.join().unwrap();
        (out.status.code().unwrap_or(-1), out.stdout)
    }

    fn cells(&self) -> Vec<Value> {
        self.ok(&["ls"])["cells"].as_array().cloned().unwrap_or_default()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Ok(out) = self.cmd().args(["ls", "--json"]).output() {
            let v: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
            for cell in v["cells"].as_array().into_iter().flatten() {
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

/// Whether a TCP connection to `ip:port` opens within three seconds, from
/// the cell's user or, with `root`, from root in the same distro.
fn connects(env: &Env, name: &str, ip: &str, port: u16, root: bool) -> bool {
    let probe = format!("exec 3<>/dev/tcp/{ip}/{port}");
    let argv = ["timeout", "3", "bash", "-c", probe.as_str()];
    let (code, _) = if root { env.exec_root(name, &argv) } else { env.exec(name, &argv) };
    code == 0
}

/// The WSL VM's side of its virtual switch: the cell's default gateway.
fn gateway(env: &Env, name: &str) -> Option<String> {
    let (_, out) = env.exec_root(name, &["sh", "-c", "ip -4 route show default | awk '{print $3}'"]);
    let ip = out.trim().to_owned();
    (!ip.is_empty()).then_some(ip)
}

/// A cell keeps its user to itself, with no sudo, no Windows drive, no
/// Windows program and no vsock, and cannot write outside its home.
fn unprivileged(env: &Env, name: &str) {
    let (code, uid) = env.exec(name, &["id", "-u"]);
    assert_eq!(code, 0, "{uid}");
    let uid: u32 = uid.trim().parse().unwrap();
    assert!(uid >= 1_000_000, "the cell's user has a uid of its own: {uid}");
    let (code, out) = env.exec(name, &["sudo", "-n", "true"]);
    assert_ne!(code, 0, "sudo ran: {out}");
    let (code, out) = env.exec(name, &["sh", "-c", "touch /etc/adytum-escape"]);
    assert_ne!(code, 0, "it wrote /etc: {out}");
    let (code, out) = env.exec(name, &["ls", "-A", "/mnt/wsl"]);
    assert_eq!((code, out.trim()), (0, "resolv.conf"), "of the folder every distro shares, the cell sees only resolv.conf");
    let (code, out) = env.exec(name, &["sh", "-c", "ls /mnt/c/Windows"]);
    assert_ne!(code, 0, "the Windows drive is mounted: {out}");
    let (code, out) = env.exec_root(name, &["sh", "-c", "test -e /mnt/c/Windows || test -e /proc/sys/fs/binfmt_misc/WSLInterop"]);
    assert_ne!(code, 0, "drives or interop are on, even for root: {out}");
    let vsock = ["python3", "-c", "import socket; socket.socket(40, socket.SOCK_STREAM)"];
    let (code, out) = env.exec(name, &vsock);
    assert!(code != 0 && out.contains("Errno"), "the cell's user opened a vsock socket, or python3 did not run: {out}");
    let (code, out) = env.exec_root(name, &vsock);
    assert_eq!(code, 0, "root opens a vsock socket, so the sandbox is what stops the cell: {out}");
    let (_, root_uid) = env.exec_root(name, &["id", "-u"]);
    assert_eq!(root_uid.trim(), "0", "--root runs as root");
    println!("{name}: uid {uid}, sudo refused, /etc read-only to it, no Windows drive or interop, no vsock");
}

/// Neither this machine's loopback, nor its LAN address, nor the WSL VM's
/// gateway takes a connection from the cell's user. Whether root in the
/// same distro reaches them depends on this machine's firewall, so it is
/// only reported; [`guard_stops_the_cell`] is the positive control.
fn no_way_to_the_host(env: &Env, name: &str) {
    let all = Listener::on("0.0.0.0");
    let mut targets = vec![("loopback", "127.0.0.1".to_owned())];
    if let Some(ip) = lan_ip() {
        targets.push(("LAN", ip));
    }
    if let Some(ip) = gateway(env, name) {
        targets.push(("gateway", ip));
    }
    let mut by_root = 0;
    for (what, ip) in &targets {
        assert!(!connects(env, name, ip, all.port, false), "{name}: the {what} address {ip} took the cell's connection");
        let reachable = connects(env, name, ip, all.port, true);
        by_root += u32::from(reachable);
        println!("{name}: {what} {ip}:{} closed to the cell's user (reachable by root in the distro: {reachable})", all.port);
    }
    assert_eq!(all.count(), by_root, "only root's probes may arrive");
}

/// A listener root starts in the distro, on every address, takes root's
/// connections to the distro's loopback and its own address and refuses the
/// cell's user, so the guard is what stops the cell.
fn guard_stops_the_cell(env: &Env, name: &str) {
    let port = 47_000 + u16::try_from(std::process::id() % 1000).unwrap();
    let serve = format!("setsid python3 -m http.server --bind 0.0.0.0 {port} >/dev/null 2>&1 </dev/null & sleep 2");
    let (code, out) = env.exec_root(name, &["sh", "-c", &serve]);
    assert_eq!(code, 0, "{out}");
    let (_, own) = env.exec_root(name, &["sh", "-c", "ip -4 -o addr show dev eth0 | awk '{print $4}' | cut -d/ -f1"]);
    let mut targets = vec![("loopback", "127.0.0.1".to_owned())];
    if !own.trim().is_empty() {
        targets.push(("own address", own.trim().to_owned()));
    }
    for (what, ip) in &targets {
        assert!(connects(env, name, ip, port, true), "{name}: root did not reach its own listener on the {what} {ip}, so this proves nothing");
        assert!(!connects(env, name, ip, port, false), "{name}: the cell's user reached the distro's {what} {ip}");
        println!("{name}: a listener in the distro on the {what} {ip}:{port} takes root and refuses the cell's user");
    }
    let stop = format!("pkill -f 'http.server --bind 0.0.0.0 {port}' || true");
    env.exec_root(name, &["sh", "-c", &stop]);
}

/// A real answer from the internet, by address and by name.
fn internet(env: &Env, name: &str) -> bool {
    let trace = "exec 3<>/dev/tcp/1.1.1.1/80 && printf 'GET /cdn-cgi/trace HTTP/1.0\\r\\nHost: 1.1.1.1\\r\\n\\r\\n' >&3 && cat <&3";
    let (_, out) = env.exec(name, &["timeout", "10", "bash", "-c", trace]);
    // Cloudflare answers the trace, or on some networks a redirect to https;
    // either is a real answer from the internet.
    let by_address = out.starts_with("HTTP/1.1 ") && out.to_ascii_lowercase().contains("server: cloudflare");
    let (code, _) = env.exec(name, &["timeout", "10", "getent", "hosts", "example.com"]);
    by_address && code == 0
}

fn copies_keep_bytes(env: &Env, name: &str) {
    let src = env.home.join("copy-src");
    std::fs::create_dir_all(src.join("tree").join("deep")).unwrap();
    let big = pattern(3 * 1024 * 1024 + 7, 1);
    std::fs::write(src.join("big.bin"), &big).unwrap();
    std::fs::write(src.join("tree").join("deep").join("small.txt"), b"seven\n").unwrap();
    std::fs::write(src.join("tree").join("odd name.bin"), pattern(4099, 2)).unwrap();
    let to = |p: &str| format!("{name}:/home/cell/{p}");
    env.ok(&["cp", src.join("big.bin").to_str().unwrap(), &to("big.bin")]);
    env.ok(&["cp", src.join("tree").to_str().unwrap(), &to("tree")]);
    let back = env.home.join(format!("copy-back-{name}"));
    std::fs::create_dir_all(&back).unwrap();
    env.ok(&["cp", &to("big.bin"), back.join("big.bin").to_str().unwrap()]);
    env.ok(&["cp", &to("tree"), back.join("tree").to_str().unwrap()]);
    assert!(std::fs::read(back.join("big.bin")).unwrap() == big, "the file's bytes changed");
    for file in [["tree", "deep", "small.txt"].as_slice(), ["tree", "odd name.bin"].as_slice()] {
        let rel: PathBuf = file.iter().collect();
        assert_eq!(std::fs::read(back.join(&rel)).unwrap(), std::fs::read(src.join(&rel)).unwrap(), "{}", rel.display());
    }
    let (code, out) = env.exec(name, &["cat", "/home/cell/tree/deep/small.txt"]);
    assert_eq!((code, out.as_str()), (0, "seven\n"));
    println!("{name}: a 3 MiB file and a folder went in and came back byte for byte");
}

fn exec_passes_stdin_and_exit_codes(env: &Env, name: &str) {
    let input = pattern(200_000, 3);
    let (code, out) = env.piped(name, &["cat"], &input);
    assert_eq!(code, 0);
    assert!(out == input, "stdin came back changed ({} of {} bytes)", out.len(), input.len());
    let (code, _) = env.exec(name, &["sh", "-c", "exit 7"]);
    assert_eq!(code, 7, "the command's exit code passes through");
    println!("{name}: 200 kB of stdin came back whole, and exit 7 passed through");
}

#[test]
fn wsl_cells_keep_their_user_their_network_and_their_files_to_themselves() {
    if !live() {
        return;
    }
    let others = other_distros();
    let env = Env::new();
    let t = tag();
    let (open, sealed) = (format!("adytum-test-wo-{t}"), format!("adytum-test-ws-{t}"));

    let made = env.ok(&["create", &open, "--kind", "wsl"]);
    assert_eq!((made["kind"].as_str(), made["isolation"]["boundary"].as_str()), (Some("wsl"), Some("hypervisor")), "{made}");
    let made = env.ok(&["create", &sealed, "--kind", "wsl", "--sealed"]);
    assert_eq!(made["sealed"].as_bool(), Some(true), "{made}");
    let (code, _) = env.exec(&open, &["true"]);
    assert_ne!(code, 0, "a command in a stopped cell is refused, not a way to start it");
    env.ok(&["start", &open]);
    env.ok(&["start", &sealed]);

    for name in [&open, &sealed] {
        unprivileged(&env, name);
        no_way_to_the_host(&env, name);
        guard_stops_the_cell(&env, name);
        copies_keep_bytes(&env, name);
        exec_passes_stdin_and_exit_codes(&env, name);
    }
    assert!(internet(&env, &open), "the open cell got no answer from 1.1.1.1 or no name for example.com");
    assert!(!internet(&env, &sealed), "the sealed cell reached the internet");
    println!("{open}: the internet answers; {sealed}: it does not");

    // A restart keeps the guard, which is loaded again before every
    // command, and what the cell wrote.
    env.ok(&["stop", &open]);
    env.ok(&["start", &open]);
    guard_stops_the_cell(&env, &open);
    let (code, out) = env.exec(&open, &["cat", "/home/cell/tree/deep/small.txt"]);
    assert_eq!((code, out.as_str()), (0, "seven\n"), "what the cell wrote did not survive a stop and a start");
    println!("{open}: the guard and the cell's files hold after a stop and a start");

    assert_eq!(other_distros(), others, "another WSL distro changed state");
    for name in [&open, &sealed] {
        env.ok(&["rm", name]);
        assert!(!wsl(&["--list", "--quiet"]).lines().any(|l| l.trim() == name.as_str()), "{name} is still a WSL distro");
        assert!(!env.home.join("wsl").join(name.as_str()).exists(), "{name}'s folder is still there");
    }
    assert_eq!(env.cells(), Vec::<Value>::new());
    assert_eq!(other_distros(), others, "another WSL distro changed state");
    println!("removed: no distro, no folder, and the other distros as they were");
}
