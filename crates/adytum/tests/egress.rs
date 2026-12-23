//! A sealed cell's route out, end to end but for the cell: the program that
//! listens in one runs here, on this machine's loopback, and the internet is
//! a listener here too, reached through a `Dial` that says which address
//! each name has.

#![cfg(unix)]
#![expect(clippy::expect_used, reason = "test helpers fail where they stand, as a test does")]

use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use adytum::egress::{Allowlist, Destination, Dial, Egress, SystemDial};
use adytum::exec::{Command, Runner, SystemRunner};
use adytum::testing::{duplex_ending, failed, FakeDriver};
use adytum::{CellName, CellSpec, CellState, ContainerOptions, Driver, Error, Kind, Resources};
use tokio::io::{AsyncReadExt as _, AsyncWrite as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

const CELL: &str = "adytum-test-egress";

fn spec(kind: Kind, sealed: bool) -> CellSpec {
    CellSpec {
        name: CELL.parse().expect("a name"),
        kind,
        parent: Some("adytum-test-parent".parse().expect("a name")),
        wall: "wall_test".parse().expect("a wall"),
        resources: Resources::default(),
        ports: vec![],
        mounts: vec![],
        sealed,
        network: None,
        clone_from: None,
    }
}

fn container() -> Kind {
    Kind::Container(ContainerOptions::new(format!("a@sha256:{}", "0".repeat(64)).parse().expect("an image")))
}

/// The internet: names with addresses, and one listener that stands for them all.
struct Net {
    far: SocketAddr,
    dialled: Mutex<Vec<SocketAddr>>,
}

#[async_trait::async_trait]
impl Dial for Net {
    async fn resolve(&self, name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        let ips: &[&str] = match name {
            "good.example.com" => &["93.184.216.34"],
            "rebind.example.com" => &["93.184.216.34", "169.254.169.254"],
            "mapped.example.com" => &["::ffff:169.254.169.254"],
            "home.example.com" => &["127.0.0.1"],
            "self.example.com" => &["93.184.216.99"],
            _ => return Err(io::ErrorKind::NotFound.into()),
        };
        Ok(ips.iter().map(|ip| SocketAddr::new(ip.parse().expect("an address"), port)).collect())
    }

    async fn connect(&self, to: SocketAddr) -> io::Result<TcpStream> {
        self.dialled.lock().expect("no panic").push(to);
        if to.ip().to_string() == "93.184.216.99" {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        TcpStream::connect(self.far).await
    }
}

struct Rig {
    port: u16,
    home: PathBuf,
    net: Arc<Net>,
    route: Egress,
}

impl Rig {
    /// The far end answers everything it reads with the same bytes.
    async fn new(tag: &str, allow: &[&str]) -> Rig {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a listener");
        let net = Arc::new(Net { far: listener.local_addr().expect("its address"), dialled: Mutex::default() });
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (mut read, mut write) = socket.split();
                    let _ = tokio::io::copy(&mut read, &mut write).await;
                });
            }
        });
        let port = TcpListener::bind("127.0.0.1:0").await.expect("a free port").local_addr().expect("its address").port();
        let home = std::env::temp_dir().join(format!("adytum-egress-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let entries = allow.iter().map(|a| a.parse::<Destination>().expect("a destination")).collect();
        let list = Allowlist::new(entries, false).expect("an allowlist");
        let route = Egress::open_with(here(), &spec(container(), true), list, &home, port, net.clone()).await.expect("a route");
        Rig { port, home, net, route }
    }

    async fn ask(&self, head: &str) -> (TcpStream, String) {
        let mut socket = TcpStream::connect(("127.0.0.1", self.port)).await.expect("the proxy listens");
        socket.write_all(head.as_bytes()).await.expect("it reads");
        let mut said = Vec::new();
        while !said.ends_with(b"\r\n\r\n") {
            said.push(tokio::time::timeout(Duration::from_secs(20), socket.read_u8()).await.expect("an answer in time").expect("a whole head"));
        }
        (socket, String::from_utf8(said).expect("text"))
    }

    async fn status(&self, to: &str) -> String {
        let (_, head) = self.ask(&format!("CONNECT {to} HTTP/1.1\r\nHost: {to}\r\n\r\n")).await;
        head.split(' ').nth(1).expect("a status").to_owned()
    }

    fn denials(&self) -> Vec<(String, String)> {
        let path = Egress::denials_path(&self.home, &CELL.parse::<CellName>().expect("a name"));
        let text = std::fs::read_to_string(path).expect("the log");
        text.lines()
            .map(|line| {
                let v: serde_json::Value = serde_json::from_str(line).expect("one object a line");
                assert_eq!(v["cell"], CELL);
                assert_eq!(v.as_object().map(serde_json::Map::len), Some(4), "nothing else is kept: {line}");
                (v["to"].as_str().expect("to").to_owned(), v["why"].as_str().expect("why").to_owned())
            })
            .collect()
    }

    fn dialled(&self) -> Vec<String> {
        self.net.dialled.lock().expect("no panic").iter().map(ToString::to_string).collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// A driver whose streams are processes on this machine.
fn here() -> Arc<dyn Driver> {
    let driver = FakeDriver::new();
    driver.add_cell(&CELL.parse().expect("a name"), CellState::Running);
    driver.on_stream(|argv| {
        let cmd = Command::new(&argv[0]).args(&argv[1..]).pass_env(&["PATH"]);
        tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(SystemRunner::new().duplex(&cmd)))
    });
    Arc::new(driver)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allowed_place_is_reached_and_everything_else_is_refused_and_on_record() {
    let rig =
        Rig::new("rules", &["good.example.com:443", "rebind.example.com:443", "mapped.example.com:443", "home.example.com:443", "self.example.com:443", "gone.example.com:443"])
            .await;
    assert_eq!(rig.status("good.example.com:443").await, "200");
    assert_eq!(rig.status("GOOD.example.com.:443").await, "200");
    assert_eq!(rig.status("gone.example.com:443").await, "502");
    for (to, why) in [
        ("good.example.com:80", "not_allowed"),
        ("other.example.com:443", "not_allowed"),
        ("93.184.216.34:443", "not_allowed"),
        ("api.anthropic.com:443", "model_api"),
        ("169.254.169.254:80", "never"),
        ("[fd00:ec2::254]:80", "never"),
        ("metadata.google.internal:80", "never"),
        ("rebind.example.com:443", "resolves_never"),
        ("mapped.example.com:443", "resolves_never"),
        ("home.example.com:443", "resolves_never"),
        ("self.example.com:443", "resolves_never"),
    ] {
        assert_eq!(rig.status(to).await, "403", "{to}");
        assert_eq!(rig.denials().last(), Some(&(to.to_owned(), why.to_owned())));
    }
    // The refused were never dialled, but for the one whose address turned
    // out to be this machine's.
    assert_eq!(rig.dialled(), ["93.184.216.34:443", "93.184.216.34:443", "93.184.216.99:443"]);
}

#[tokio::test]
async fn an_address_of_this_machines_own_is_never_dialled_for_a_cell() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a listener");
    let here = listener.local_addr().expect("its address");
    let refused = SystemDial.connect(here).await.expect_err("this machine is not the internet");
    assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_tunnel_is_carried_and_what_was_sent_is_never_kept() {
    let rig = Rig::new("shape", &["good.example.com:80"]).await;
    let (_, head) = rig.ask("POST http://good.example.com/?token=hunter2 HTTP/1.1\r\nCookie: hunter2\r\n\r\n").await;
    assert!(head.starts_with("HTTP/1.1 405 "), "{head}");
    let (_, head) = rig.ask("CONNECT hunter2 HTTP/1.1\r\n\r\n").await;
    assert!(head.starts_with("HTTP/1.1 400 "), "{head}");
    let (_, head) = rig.ask(&format!("CONNECT good.example.com:80 HTTP/1.1\r\nX: {}", "a".repeat(9000))).await;
    assert!(head.starts_with("HTTP/1.1 400 "), "{head}");
    assert_eq!(rig.denials(), [("good.example.com:80".to_owned(), "not_tunnel".to_owned()), (String::new(), "unreadable".to_owned()), (String::new(), "unreadable".to_owned())]);
    assert_eq!(rig.dialled(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_list_reaches_nothing() {
    let rig = Rig::new("empty", &[]).await;
    assert_eq!(rig.status("good.example.com:443").await, "403");
    assert_eq!(rig.dialled(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn many_connections_carry_more_than_a_window_whole_while_one_stands_still() {
    let rig = Rig::new("bytes", &["good.example.com:443"]).await;
    let connect = "CONNECT good.example.com:443 HTTP/1.1\r\n\r\n";
    // This one fills both ways and is never read.
    let (mut still, _) = rig.ask(connect).await;
    let _ = tokio::time::timeout(Duration::from_millis(500), still.write_all(&vec![1; 16 << 20])).await;
    let mut all = tokio::task::JoinSet::new();
    for n in 0..8u8 {
        let (socket, head) = rig.ask(&format!("{connect}early")).await;
        assert!(head.starts_with("HTTP/1.1 200 "));
        all.spawn(async move {
            let sent: Vec<u8> = (0..2_000_000u32).map(|i| (i % 251) as u8 ^ n).collect();
            let (mut read, mut write) = socket.into_split();
            let expect = [b"early".as_slice(), &sent].concat();
            let up = async {
                write.write_all(&sent).await.expect("it takes them all");
                write.shutdown().await.expect("it takes the end");
            };
            let mut back = Vec::new();
            let ((), got) = tokio::join!(up, read.read_to_end(&mut back));
            got.expect("the end comes back");
            assert!(back == expect, "{n}: {} bytes of {}", back.len(), expect.len());
        });
    }
    let done = async { while all.join_next().await.transpose().expect("each is whole").is_some() {} };
    tokio::time::timeout(Duration::from_secs(60), done).await.expect("one slow connection holds up no other");
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_the_route_ends_the_program_in_the_cell() {
    let rig = Rig::new("close", &[]).await;
    let port = rig.port;
    drop(rig);
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the cell still listens");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_port_in_use_or_a_full_log_opens_no_route() {
    let mut rig = Rig::new("record", &["good.example.com:443"]).await;
    let log = Egress::denials_path(&rig.home, &CELL.parse().expect("a name"));
    let taken = Egress::open_with(here(), &spec(container(), true), Allowlist::default(), &rig.home, rig.port, rig.net.clone()).await;
    assert!(matches!(taken, Err(Error::Tool { stderr, .. }) if stderr.contains("taken")), "a port in use is said, not shared");
    std::fs::OpenOptions::new().write(true).open(&log).and_then(|f| f.set_len(17 << 20)).expect("a full log");
    let full = Egress::open_with(here(), &spec(container(), true), Allowlist::default(), &rig.home, 0, rig.net.clone()).await;
    assert!(matches!(full, Err(Error::Io { .. })), "a full log opens no route");
    assert!(tokio::time::timeout(Duration::from_millis(200), rig.route.closed()).await.is_err(), "the open one goes on");
}

/// `/dev/full` takes no byte.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_that_cannot_be_put_on_record_closes_the_route() {
    let home = std::env::temp_dir().join(format!("adytum-egress-full-{}", std::process::id()));
    std::fs::create_dir_all(home.join("egress")).expect("a folder");
    std::os::unix::fs::symlink("/dev/full", Egress::denials_path(&home, &CELL.parse().expect("a name"))).expect("a link");
    let port = TcpListener::bind("127.0.0.1:0").await.expect("a free port").local_addr().expect("its address").port();
    let mut route = Egress::open(here(), &spec(container(), true), Allowlist::default(), &home, port).await.expect("a route");
    let mut socket = TcpStream::connect(("127.0.0.1", port)).await.expect("the proxy listens");
    socket.write_all(b"CONNECT good.example.com:443 HTTP/1.1\r\n\r\n").await.expect("it reads");
    let why = tokio::time::timeout(Duration::from_secs(20), route.closed()).await.expect("it closes");
    assert!(matches!(why, Error::Io { .. }), "{why}");
    let mut said = Vec::new();
    let _ = socket.read_to_end(&mut said).await;
    assert_eq!(said, b"", "nothing was carried");
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_cell_with_a_network_or_without_python_gets_no_route() {
    let home = std::env::temp_dir().join(format!("adytum-egress-none-{}", std::process::id()));
    let driver = Arc::new(FakeDriver::new());
    driver.add_cell(&CELL.parse().expect("a name"), CellState::Running);
    let open = Egress::open(driver.clone(), &spec(container(), false), Allowlist::default(), &home, 3128).await;
    assert!(matches!(open, Err(e) if e.code() == "egress_open_cell"));
    assert!(driver.calls().is_empty() && !home.exists(), "refused before anything ran");
    driver.on_stream(|_| {
        let (ours, theirs) = duplex_ending(failed(127, "python3: not found"));
        drop(theirs);
        Ok(ours)
    });
    let none = Egress::open(driver, &spec(container(), true), Allowlist::default(), &home, 3128).await;
    assert!(matches!(none, Err(Error::Tool { status: Some(127), stderr, .. }) if stderr.contains("python3")));
    let _ = std::fs::remove_dir_all(&home);
}

/// A stream's end that notes whether its stderr was taken to be read.
struct Loud {
    said: Option<tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>>,
    taken: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl adytum::exec::DuplexControl for Loud {
    async fn finish(self: Box<Self>) -> Result<adytum::exec::Output, Error> {
        Ok(adytum::exec::Output::default())
    }

    fn kill(&mut self) {}

    fn take_stderr(&mut self) -> Option<tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>> {
        self.taken.store(true, std::sync::atomic::Ordering::SeqCst);
        self.said.take()
    }
}

/// Anything that runs as the cell's user can write to the program's stderr,
/// and what nobody reads is held in this machine's memory.
#[tokio::test]
async fn what_the_cell_says_on_stderr_is_read_while_the_route_is_open() {
    let home = std::env::temp_dir().join(format!("adytum-egress-loud-{}", std::process::id()));
    let driver = Arc::new(FakeDriver::new());
    driver.add_cell(&CELL.parse().expect("a name"), CellState::Running);
    let taken = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (say, said) = tokio::sync::mpsc::unbounded_channel();
    let (parts, far) = (Mutex::new(Some(said)), Arc::new(Mutex::new(None)));
    let (flag, keep) = (taken.clone(), far.clone());
    driver.on_stream(move |_| {
        let (ours, mut theirs) = tokio::io::duplex(1 << 16);
        let (read, write) = tokio::io::split(ours);
        let control = Loud { said: parts.lock().expect("no panic").take(), taken: flag.clone() };
        // The frame that says it listens.
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let wrote = std::pin::Pin::new(&mut theirs).poll_write(&mut cx, &[0; 9]);
        assert!(matches!(wrote, std::task::Poll::Ready(Ok(9))));
        *keep.lock().expect("no panic") = Some(theirs);
        Ok(adytum::exec::Duplex::from_parts(Box::new(read), Box::new(write), Box::new(control)))
    });
    let mut route = Egress::open(driver, &spec(container(), true), Allowlist::default(), &home, 3128).await.expect("a route");
    assert!(taken.load(std::sync::atomic::Ordering::SeqCst), "nobody reads it");
    say.send(vec![b'x'; 1 << 20]).expect("still read");
    assert!(tokio::time::timeout(Duration::from_millis(100), route.closed()).await.is_err(), "and it closes nothing");
    assert!(!say.is_closed(), "it is read, not cut: a tool with a broken stderr may die");
    drop(route);
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_answers_with_something_else_and_stays_is_not_waited_for() {
    let home = std::env::temp_dir().join(format!("adytum-egress-junk-{}", std::process::id()));
    let driver = FakeDriver::new();
    driver.add_cell(&CELL.parse().expect("a name"), CellState::Running);
    driver.on_stream(|_| {
        let cmd = Command::new("sh").args(["-c", "echo not the program >&2; echo not the program at all; exec sleep 60"]).pass_env(&["PATH"]);
        tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(SystemRunner::new().duplex(&cmd)))
    });
    let cell = spec(container(), true);
    let open = Egress::open(Arc::new(driver), &cell, Allowlist::default(), &home, 3128);
    let refused = tokio::time::timeout(Duration::from_secs(20), open).await.expect("it gives up");
    assert!(matches!(refused, Err(Error::Tool { stderr, .. }) if stderr.contains("not the program")));
    let _ = std::fs::remove_dir_all(&home);
}
