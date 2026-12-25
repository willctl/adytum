//! A desktop cell, its view, and the Firefox recipe: a normal Firefox,
//! driven through the Adytum hand and at the screen, through the built
//! binary. Skipped unless
//! `ADYTUM_LIVE=1`:
//!
//! ```text
//! ADYTUM_LIVE=1 cargo test -p adytum-cli --test desktop -- --nocapture --test-threads=1
//! ```

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    reason = "a live gate: helpers outside #[test] fail loudly where they stand, and the timings are printed on purpose"
)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use adytum::lima::{HostClipboard, View, Watched};
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_adytum");

fn tag() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    format!("{:05x}", (nanos ^ std::process::id().rotate_left(11)) & 0xf_ffff)
}

struct Env {
    home: PathBuf,
}

impl Env {
    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let bin_dir = Path::new(BIN).parent().unwrap().to_owned();
        let path = std::env::join_paths(std::iter::once(bin_dir).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap();
        let mut cmd = Command::new(program);
        cmd.env_clear().env("ADYTUM_HOME", &self.home).env("HOME", std::env::var_os("HOME").unwrap_or_default()).env("PATH", path);
        cmd
    }

    fn adytum(&self, args: &[&str]) -> (i32, String, String) {
        let out = self.command(BIN).args(args).stdin(Stdio::null()).output().unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    }

    fn ok(&self, args: &[&str]) -> String {
        let (code, out, err) = self.adytum(args);
        assert_eq!(code, 0, "{args:?}: {out}{err}");
        out
    }

    fn feed(&self, args: &[&str], input: &[u8]) {
        let mut child = self.command(BIN).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        assert!(child.wait().unwrap().success(), "{args:?}");
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Ok(out) = self.command(BIN).args(["ls", "--json"]).stdin(Stdio::null()).output() {
            let listed: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
            for cell in listed["cells"].as_array().into_iter().flatten() {
                if let Some(name) = cell["name"].as_str().filter(|n| n.starts_with("adytum-test-desk-")) {
                    let _ = self.command(BIN).args(["rm", name]).stdin(Stdio::null()).output();
                }
            }
        }
        for entry in std::fs::read_dir(self.home.join("lima")).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("adytum-test-desk-") {
                let _ = self.command("limactl").env("LIMA_HOME", self.home.join("lima")).args(["delete", "--force", "--tty=false", &name]).output();
            }
        }
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn step<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let v = f();
    println!("  {label}: {:.2}s", t.elapsed().as_secs_f64());
    v
}

/// A child that is killed when the test is done with it, even by a failed
/// assertion, so no view outlives its test.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The view: on this machine's loopback, the screen share's banner arrives
/// through the cell's stream, and it stops with the view.
fn view(env: &Env, cell: &str) {
    let mut viewer = Reaped(env.command(BIN).args(["view", cell, "--json"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap());
    let mut first = String::new();
    BufReader::new(viewer.0.stdout.take().unwrap()).read_line(&mut first).unwrap();
    let opened: Value = serde_json::from_str(first.trim()).unwrap_or_else(|e| panic!("{e}: {first}"));
    let address: std::net::SocketAddr = opened["address"].as_str().unwrap().parse().unwrap();
    assert!(address.ip().is_loopback(), "{opened}");
    assert_eq!(opened["secret"].as_str().unwrap().len(), 8);
    let mut socket = TcpStream::connect(address).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut banner = [0u8; 12];
    socket.read_exact(&mut banner).unwrap();
    assert_eq!(&banner, b"RFB 003.008\n");
    let listening = env.ok(&["exec", "--root", cell, "--", "ss", "-H", "-ltn", "sport = :5900"]);
    assert!(
        !listening.trim().is_empty() && listening.lines().all(|l| l.contains("127.0.0.1:5900") || l.contains("[::1]:5900")),
        "the screen share listens beyond the guest's loopback: {listening}"
    );
    drop(socket);
    Command::new("kill").args(["-INT", &viewer.0.id().to_string()]).status().unwrap();
    assert!(viewer.0.wait().unwrap().success(), "the view did not close cleanly");
    let (_, state, _) = env.adytum(&["exec", "--root", cell, "--", "systemctl", "is-active", "adytum-vnc.service"]);
    assert_ne!(state.trim(), "active", "the screen share outlived the view");
    let (code, _, _) = env.adytum(&["exec", "--root", cell, "--", "test", "-e", "/run/adytum/vnc/pass"]);
    assert_ne!(code, 0, "the view's password outlived it");
}

/// A clipboard in memory, in place of this machine's own.
#[derive(Default)]
struct Copies(std::sync::Mutex<Vec<String>>);

impl Copies {
    fn copy(&self, text: &str) {
        self.0.lock().unwrap().push(text.to_owned());
    }
}

#[async_trait::async_trait]
impl HostClipboard for Copies {
    async fn change(&self) -> Result<i64, adytum::Error> {
        Ok(i64::try_from(self.0.lock().unwrap().len()).unwrap())
    }
    async fn read(&self) -> Result<Vec<u8>, adytum::Error> {
        Ok(self.0.lock().unwrap().last().cloned().unwrap_or_default().into_bytes())
    }
}

/// A viewer that signs in as the Mac's Screen Sharing does, in version 3.3.
struct Viewer(TcpStream);

impl Viewer {
    fn sign_in(address: std::net::SocketAddr, secret: &str) -> Viewer {
        use des::cipher::{BlockCipherEncrypt, KeyInit};
        let mut s = TcpStream::connect(address).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        s.read_exact(&mut [0; 12]).unwrap();
        s.write_all(b"RFB 003.003\n").unwrap();
        let mut asked = [0u8; 20];
        s.read_exact(&mut asked).unwrap();
        assert_eq!(asked[..4], [0, 0, 0, 2], "the screen share asks for the password");
        let key: Vec<u8> = secret.bytes().map(u8::reverse_bits).collect();
        let des = des::Des::new_from_slice(&key).unwrap();
        for block in asked[4..].chunks_mut(8) {
            des.encrypt_block(block.try_into().unwrap());
        }
        s.write_all(&asked[4..]).unwrap();
        let mut result = [9u8; 4];
        s.read_exact(&mut result).unwrap();
        assert_eq!(result, [0; 4], "the password was refused");
        s.write_all(&[1]).unwrap();
        let mut init = [0u8; 24];
        s.read_exact(&mut init).unwrap();
        Viewer(s)
    }

    fn click(&mut self, x: u16, y: u16) {
        for mask in [0, 1, 0] {
            self.0.write_all(&[&[5, mask][..], &x.to_be_bytes(), &y.to_be_bytes()].concat()).unwrap();
        }
    }

    fn key(&mut self, down: bool, key: u32) {
        self.0.write_all(&[&[4, u8::from(down), 0, 0][..], &key.to_be_bytes()].concat()).unwrap();
    }

    fn press(&mut self, keys: &[u32]) {
        for key in keys {
            self.key(true, *key);
        }
        for key in keys.iter().rev() {
            self.key(false, *key);
        }
    }
}

const RETURN: u32 = 0xff0d;
const ESCAPE: u32 = 0xff1b;
/// How viewers on a Mac send the Command key.
const COMMANDS: [u32; 3] = [0xffeb, 0xffe7, 0xffe9];

/// A person in the view copies on this machine and presses Command-V in the
/// cell: it lands each time, for each new copy, and the cell's clipboard is
/// empty once they leave.
fn paste(env: &Env, cell: &str) {
    let page = "<!doctype html><html><head><meta charset=\"utf-8\"></head><body style=\"margin:0\"><form action=\"/pasted\"><input name=\"q\" style=\"width:100%;height:600px;font-size:40px\"></form></body></html>";
    env.feed(&["exec", cell, "--", "tee", "/home/cell/page/paste.html"], page.as_bytes());
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let drivers = std::sync::Arc::new(adytum::SystemDrivers::new(adytum::lima::lima_home_in(&env.home)));
    // The programs Adytum runs find Lima on this process's PATH.
    let cells = adytum::Cells::open(&env.home, drivers).unwrap();
    let name: adytum::CellName = cell.parse().unwrap();
    let view = runtime.block_on(View::open(cells.driver_of(&name).unwrap(), name)).unwrap();
    let copies = std::sync::Arc::new(Copies::default());
    view.paste_from(copies.clone()).unwrap();
    let mut viewer = Viewer::sign_in(view.address(), view.secret());
    let mut pasted = |copy: Option<&str>, command: u32, want: &str| {
        env.ok(&["browser", cell, "open", "{\"url\":\"http://127.0.0.1:8000/paste.html\"}", "--shared"]);
        if let Some(text) = copy {
            copies.copy(text);
        }
        // The address bar's suggestions, when open, lie over the page.
        viewer.press(&[ESCAPE]);
        viewer.press(&[ESCAPE]);
        std::thread::sleep(Duration::from_millis(300));
        viewer.click(640, 300);
        std::thread::sleep(Duration::from_millis(300));
        viewer.press(&[command, 0x76]);
        std::thread::sleep(Duration::from_millis(300));
        viewer.press(&[RETURN]);
        wait_for(want, || served(env, cell).contains(&format!("/pasted?q={want} ")));
    };
    pasted(Some("first"), COMMANDS[0], "first");
    for (i, command) in COMMANDS.iter().enumerate() {
        pasted(Some(&format!("copy-{i}")), *command, &format!("copy-{i}"));
    }
    pasted(Some("æ✓"), COMMANDS[0], "%C3%A6%E2%9C%93");
    let before = served(env, cell).matches("q=%C3%A6").count();
    pasted(None, COMMANDS[0], "%C3%A6%E2%9C%93");
    wait_for("the same copy pasted again", || served(env, cell).matches("q=%C3%A6").count() > before);
    let (code, out, _) = env.adytum(&["view", cell, "--json"]);
    assert_eq!((code, serde_json::from_str::<Value>(&out).unwrap()["error"]["code"].as_str()), (1, Some("screen_in_use")), "a second view would cut the first off");
    drop(viewer);
    assert_eq!(runtime.block_on(view.watch(Duration::from_secs(5), Some(Duration::from_secs(20)))), Watched::Closed);
    runtime.block_on(view.close()).unwrap();
    assert_eq!(env.ok(&["clipboard", cell, "get"]), "", "the cell's clipboard is empty after the view");
}

/// Firefox comes back with the cell, and when it is quit; an update leaves
/// the desktop's services alone.
fn lasting(env: &Env, cell: &str) {
    let rules = env.ok(&["exec", cell, "--", "perl", "-e", "our %nrconf; do '/etc/needrestart/conf.d/adytum.conf'; for my $u (qw(adytum-firefox adytum-vnc adytum-display adytum-wm)) { my ($r) = grep { \"$u.service\" =~ $_ } keys %{$nrconf{override_rc}}; die $u unless defined $r && $nrconf{override_rc}{$r} == 0 } print 'left alone'"]);
    assert_eq!(rules, "left alone");
    let answers = || env.adytum(&["browser", cell, "tabs"]).0 == 0;
    let pid = || env.ok(&["exec", "--root", cell, "--", "systemctl", "show", "-P", "MainPID", "adytum-firefox"]);
    let first = pid();
    env.ok(&["screen", cell, "key", "ctrl+q"]);
    // With several tabs open, Firefox asks first.
    std::thread::sleep(Duration::from_secs(2));
    env.ok(&["screen", cell, "key", "Return"]);
    wait_for("Firefox to come back after it was quit", || pid() != first && pid().trim() != "0" && answers());
    browser(env, cell, "open", &json!({ "url": "https://example.com/" }));
    // At once: Firefox saves its tabs when it is told to stop.
    env.ok(&["stop", cell]);
    env.ok(&["start", cell]);
    wait_for("Firefox to come back with the cell", answers);
    wait_for("the last tabs", || browser(env, cell, "tabs", &json!({})).to_string().contains("https://example.com/"));
    normal(env, cell);
}

/// A stdio MCP client: one JSON-RPC message per line each way.
struct Mcp {
    child: Reaped,
    input: std::process::ChildStdin,
    lines: mpsc::Receiver<String>,
    next: u64,
}

impl Mcp {
    fn spawn(env: &Env, args: &[&str]) -> Mcp {
        let mut child = env.command(BIN).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Mcp { child: Reaped(child), input, lines, next: 1 }
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.input, "{message}").unwrap();
        self.input.flush().unwrap();
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).unwrap_or_else(|e| panic!("no answer to {method}: {e}"));
            let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
            if message["id"] == json!(id) {
                assert!(message.get("error").is_none(), "{method}: {message}");
                return message["result"].clone();
            }
        }
    }
}

/// What the page's server was asked, from its unit's log.
fn served(env: &Env, cell: &str) -> String {
    env.ok(&["exec", "--root", cell, "--", "journalctl", "--no-pager", "-o", "cat", "-u", "adytum-page"])
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Firefox runs as a normal browser: no Marionette, no remote debugging,
/// nothing listening for it; the hand is force-installed by policy.
fn normal(env: &Env, cell: &str) {
    assert_eq!(env.ok(&["exec", "--root", cell, "--", "systemctl", "is-active", "adytum-firefox"]).trim(), "active");
    let all = env.ok(&["exec", cell, "--", "ps", "-eo", "args="]);
    let args: String = all.lines().filter(|l| l.contains("firefox") && !l.contains("-contentproc") && !l.contains("crashhelper")).collect::<Vec<_>>().join("\n");
    assert!(args.contains("--profile /home/cell/firefox"), "no Firefox is running: {all}");
    for flag in ["marionette", "remote-debugging", "remote-allow"] {
        assert!(!args.to_lowercase().contains(flag), "Firefox runs with {flag}: {args}");
    }
    let listening = env.ok(&["exec", "--root", cell, "--", "ss", "-H", "-ltn"]);
    for port in [":2828", ":9222", ":6000"] {
        assert!(!listening.contains(port), "something listens on {port}: {listening}");
    }
    let policies: Value = serde_json::from_str(&env.ok(&["exec", cell, "--", "cat", "/etc/firefox/policies/policies.json"])).unwrap();
    assert_eq!(policies["policies"]["ExtensionSettings"]["hand@adytum"]["installation_mode"], "force_installed", "{policies}");
    assert_eq!(policies["policies"]["SkipTermsOfUse"], true, "{policies}");
}

/// `adytum browser <cell> <action> <json>`, its result.
fn browser(env: &Env, cell: &str, action: &str, args: &Value) -> Value {
    let out = env.ok(&["browser", cell, action, &args.to_string(), "--json"]);
    let answer: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
    answer["result"].clone()
}

/// The ref of the first snapshot line that holds `what`.
fn ref_of(snapshot: &Value, what: &str) -> String {
    let lines = snapshot["lines"].as_array().unwrap();
    let line = lines.iter().filter_map(Value::as_str).find(|l| l.contains(what)).unwrap_or_else(|| panic!("no {what} in {lines:?}"));
    line[1..line.find(']').unwrap()].to_owned()
}

/// The hand: tabs, a snapshot with refs, typing at the screen, fills and a
/// list from inside the page, scripts in both worlds, a screenshot, and the
/// owner's log, which never holds a typed value.
fn hand(env: &Env, cell: &str, scratch: &Path) {
    let opened = browser(env, cell, "open", &json!({ "url": "http://127.0.0.1:8000/" }));
    assert_eq!(opened["title"], "Adytum test page", "{opened}");
    assert!(browser(env, cell, "tabs", &json!({})).as_array().unwrap().iter().any(|t| t["url"] == "http://127.0.0.1:8000/"));
    let snapshot = browser(env, cell, "snapshot", &json!({}));
    assert!(snapshot["lines"].as_array().unwrap().iter().any(|l| l == "heading \"Behind the wall\""), "{snapshot}");

    browser(env, cell, "open", &json!({ "url": "http://127.0.0.1:8000/hand.html" }));
    let snapshot = browser(env, cell, "snapshot", &json!({}));
    let field = ref_of(&snapshot, "textbox \"q\"");
    let typed = browser(env, cell, "type", &json!({ "ref": field, "text": "typed-at-the-screen", "submit": true }));
    assert_eq!(typed["typed"], 19, "{typed}");
    wait_for("the text typed at the screen, at the page's server", || served(env, cell).contains("q=typed-at-the-screen"));

    browser(env, cell, "open", &json!({ "url": "http://127.0.0.1:8000/hand.html" }));
    let snapshot = browser(env, cell, "snapshot", &json!({}));
    let (field, list, send) = (ref_of(&snapshot, "textbox \"q\""), ref_of(&snapshot, "combobox"), ref_of(&snapshot, "button \"Send\""));
    // A value on stdin stays out of the process list.
    env.feed(&["browser", cell, "fill"], json!({ "ref": field, "value": "filled-in-the-page" }).to_string().as_bytes());
    browser(env, cell, "select", &json!({ "ref": list, "value": "Second" }));
    browser(env, cell, "click", &json!({ "ref": send, "dom": true }));
    wait_for("the filled form at the page's server", || served(env, cell).contains("q=filled-in-the-page&pick=b"));

    browser(env, cell, "open", &json!({ "url": "http://127.0.0.1:8000/hand.html" }));
    assert_eq!(browser(env, cell, "eval", &json!({ "code": "document.title" })), "Hand page");
    assert_eq!(browser(env, cell, "eval", &json!({ "code": "typeof window.pageSecret" })), "undefined", "the extension's world is apart from the page's");
    assert_eq!(browser(env, cell, "eval", &json!({ "code": "window.pageSecret", "world": "page" })), "set-by-the-page");
    assert_eq!(browser(env, cell, "eval", &json!({ "code": "const a = 2; return a * 21;" })), 42);
    let waited = browser(env, cell, "wait", &json!({ "text": "Hand page body", "timeout_seconds": 5 }));
    assert_eq!(waited["met"], true, "{waited}");

    let shot = scratch.join("tab.png");
    browser(env, cell, "screenshot", &json!({ "file": shot.to_str().unwrap() }));
    assert!(std::fs::read(&shot).unwrap().starts_with(b"\x89PNG"), "the tab's screenshot is a PNG");

    let log = browser(env, cell, "log", &json!({})).to_string();
    assert!(log.contains("fill") && log.contains("18 characters"), "{log}");
    assert!(!log.contains("filled-in-the-page") && !log.contains("typed-at-the-screen"), "the log holds a typed value: {log}");

    let (code, out, _) = env.adytum(&["browser", cell, "dance", "--json"]);
    assert_eq!(code, 2, "{out}");
}

/// Firefox driven at the screen alone: the form's field fills the top of
/// the page, so a click in the middle of the screen lands in it.
fn screen(env: &Env, cell: &str, scratch: &Path) {
    let go = |url: &str| {
        env.ok(&["screen", cell, "key", "ctrl+l"]);
        env.feed(&["screen", cell, "type"], url.as_bytes());
        env.ok(&["screen", cell, "key", "Return"]);
        env.ok(&["screen", cell, "wait", "--timeout", "20"]);
    };
    go("http://127.0.0.1:8000/form.html");
    let shot = scratch.join("shot.png");
    env.ok(&["screen", cell, "shot", shot.to_str().unwrap()]);
    assert!(std::fs::read(&shot).unwrap().starts_with(b"\x89PNG"), "the screenshot is a PNG");

    env.ok(&["screen", cell, "click", "640", "400"]);
    env.feed(&["screen", cell, "type"], b"typed-by-adytum");
    env.ok(&["screen", cell, "key", "Return"]);
    wait_for("the typed text at the page's server", || served(env, cell).contains("q=typed-by-adytum"));

    go("http://127.0.0.1:8000/form.html");
    env.ok(&["screen", cell, "click", "640", "400"]);
    let mut clipboard = Reaped(
        env.command(BIN).args(["clipboard", cell, "set", "--pastes", "1", "--seconds", "30"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap(),
    );
    clipboard.0.stdin.take().unwrap().write_all(b"pasted-by-adytum").unwrap();
    std::thread::sleep(Duration::from_secs(2));
    env.ok(&["screen", cell, "key", "ctrl+v", "Return"]);
    wait_for("the pasted text at the page's server", || served(env, cell).contains("q=pasted-by-adytum"));
    assert!(clipboard.0.wait().unwrap().success(), "the clipboard was served once and emptied");
    assert_eq!(env.ok(&["clipboard", cell, "get"]), "", "the clipboard is empty after its paste");

    // A person viewing: input is refused, unless shared.
    let mut viewer = Reaped(env.command(BIN).args(["view", cell, "--json"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap());
    let mut first = String::new();
    BufReader::new(viewer.0.stdout.take().unwrap()).read_line(&mut first).unwrap();
    let opened: Value = serde_json::from_str(first.trim()).unwrap();
    let socket = TcpStream::connect(opened["address"].as_str().unwrap()).unwrap();
    wait_for("the viewer to show", || env.ok(&["screen", cell, "status", "--json"]).contains("\"viewers\":1"));
    let (code, out, _) = env.adytum(&["screen", cell, "click", "640", "400", "--json"]);
    assert_eq!(code, 1);
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["error"]["code"], "screen_in_use", "{out}");
    env.ok(&["screen", cell, "move", "10", "10", "--shared"]);
    drop(socket);
    Command::new("kill").args(["-INT", &viewer.0.id().to_string()]).status().unwrap();
    assert!(viewer.0.wait().unwrap().success());

    // Files in through the Inbox, out of Downloads.
    let file = scratch.join("in.txt");
    std::fs::write(&file, b"into the inbox\n").unwrap();
    env.ok(&["cp", file.to_str().unwrap(), &format!("{cell}:")]);
    assert_eq!(env.ok(&["exec", cell, "--", "cat", "/home/cell/Inbox/in.txt"]), "into the inbox\n");
    go("http://127.0.0.1:8000/data.bin");
    let out = scratch.join("data.bin");
    wait_for("the download", || env.adytum(&["cp", &format!("{cell}:Downloads/data.bin"), out.to_str().unwrap()]).0 == 0);
    assert_eq!(std::fs::read(&out).unwrap(), (0u8..=255).collect::<Vec<u8>>());

    // The same through adytum mcp.
    let mut mcp = Mcp::spawn(env, &["mcp", cell]);
    let init = mcp.call("initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "adytum-live-test", "version": "1" } }));
    assert_eq!(init["serverInfo"]["name"], "adytum", "{init}");
    mcp.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    let tools = mcp.call("tools/list", json!({}));
    let names: Vec<&str> = tools["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    for tool in ["screenshot", "click", "type", "key", "clipboard_set", "put_file", "get_file", "list_downloads", "handoff", "browser_snapshot", "browser_click", "browser_eval"] {
        assert!(names.contains(&tool), "{tool}: {names:?}");
    }
    mcp.call("tools/call", json!({ "name": "browser_open", "arguments": { "url": "http://127.0.0.1:8000/hand.html" } }));
    let snapshot = mcp.call("tools/call", json!({ "name": "browser_snapshot", "arguments": {} }));
    let text = snapshot["content"][0]["text"].as_str().unwrap_or_default().to_owned();
    assert!(text.contains("button \"Send\""), "{snapshot}");
    let send = text.lines().find(|l| l.contains("button \"Send\"")).unwrap();
    let send = &send[1..send.find(']').unwrap()];
    let clicked = mcp.call("tools/call", json!({ "name": "browser_click", "arguments": { "ref": send } }));
    assert_eq!(clicked["content"][1]["type"], "image", "a click at the screen answers with a screenshot: {clicked}");
    let shot = mcp.call("tools/call", json!({ "name": "browser_screenshot", "arguments": {} }));
    assert_eq!(shot["content"][1]["type"], "image", "{shot}");
    let clicked = mcp.call("tools/call", json!({ "name": "click", "arguments": { "x": 640, "y": 400 } }));
    assert_eq!(clicked["content"][1]["type"], "image", "every action answers with a screenshot: {clicked}");
    let listed = mcp.call("tools/call", json!({ "name": "list_downloads", "arguments": {} }));
    assert!(listed.to_string().contains("data.bin"), "{listed}");
    drop(mcp.input);
    let _ = mcp.child.0.wait();
}

#[test]
fn the_firefox_recipe_runs_a_normal_browser_driven_by_the_hand_and_at_the_screen_and_the_desktop_is_viewed() {
    if std::env::var("ADYTUM_LIVE").as_deref() != Ok("1") {
        println!("skipped: set ADYTUM_LIVE=1 to run against real VMs");
        return;
    }
    let total = Instant::now();
    let env = Env { home: PathBuf::from("/tmp").join(format!("adl-desk-{}", tag())) };
    let cell = format!("adytum-test-desk-{}", tag());
    println!("desktop: {cell}, ADYTUM_HOME {}", env.home.display());

    let recipe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/recipes/firefox.sh");
    step("the recipe (cell, Firefox Developer Edition, the hand)", || {
        let out = env.command("sh").arg(&recipe).env("CELL", &cell).stdin(Stdio::null()).output().unwrap();
        assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    });
    step("a normal browser", || normal(&env, &cell));
    step("view the desktop", || view(&env, &cell));

    // A page served inside the cell, on its loopback.
    env.ok(&["exec", cell.as_str(), "--", "mkdir", "-p", "/home/cell/page"]);
    let page = b"<!doctype html><html><head><title>Adytum test page</title></head><body><h1>Behind the wall</h1></body></html>\n";
    env.feed(&["exec", &cell, "--", "tee", "/home/cell/page/index.html"], page);
    let form = b"<!doctype html><html><body style=\"margin:0\"><form action=\"/got\"><input name=\"q\" style=\"width:100%;height:600px;font-size:40px\"></form></body></html>\n";
    env.feed(&["exec", &cell, "--", "tee", "/home/cell/page/form.html"], form);
    let hand_page = b"<!doctype html><html><head><title>Hand page</title><script>window.pageSecret = 'set-by-the-page';</script></head><body><p>Hand page body</p>\
<form action=\"/got\"><input name=\"q\"><select name=\"pick\"><option value=\"a\">First</option><option value=\"b\">Second</option></select>\
<button>Send</button></form></body></html>\n";
    env.feed(&["exec", &cell, "--", "tee", "/home/cell/page/hand.html"], hand_page);
    env.feed(&["exec", &cell, "--", "tee", "/home/cell/page/data.bin"], &(0u8..=255).collect::<Vec<u8>>());
    env.ok(&[
        "exec",
        "--root",
        &cell,
        "--",
        "systemd-run",
        "--unit",
        "adytum-page",
        "--uid",
        "cell",
        "--gid",
        "cell",
        "python3",
        "-m",
        "http.server",
        "8000",
        "--bind",
        "127.0.0.1",
        "--directory",
        "/home/cell/page",
    ]);

    step("the hand", || {
        let scratch = env.home.join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        hand(&env, &cell, &scratch);
    });

    step("Firefox at the screen, the clipboard, files and adytum mcp", || {
        let scratch = env.home.join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        screen(&env, &cell, &scratch);
    });
    step("pastes from this machine, in a view", || paste(&env, &cell));
    step("Firefox after a quit and after the cell restarts", || lasting(&env, &cell));
    step("the recipe again: the same normal browser, the hand still answers", || {
        let out = env.command("sh").arg(&recipe).env("CELL", &cell).stdin(Stdio::null()).output().unwrap();
        assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        normal(&env, &cell);
        let out = env.command("sh").arg(&recipe).env("CELL", &cell).env("MODE", "automation").stdin(Stdio::null()).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "an automation mode is refused");
    });

    env.ok(&["rm", &cell]);
    drop(env);
    println!("total: {:.1}s", total.elapsed().as_secs_f64());
}
