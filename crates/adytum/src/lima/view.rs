//! A person's view of a desktop cell's screen. The screen share listens
//! on the guest's loopback only, and this machine listens on its own
//! loopback only: each connection is carried through the cell's stream,
//! so no port is ever forwarded. VNC's own authentication is weak, so its
//! password is made for one view and removed when the view closes.
//!
//! A view shown to a person takes their pastes from this machine: when the
//! keys for a paste come by, what they last copied here goes on the cell's
//! clipboard first, and then the keys go on. Nothing else copied while the
//! view is open leaves this machine, and nothing copied in the cell comes
//! to it.

mod host;
mod rfb;

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Mutex};
use tokio::task::{JoinHandle, JoinSet};

use crate::exec::{Command, Output, Runner, SystemRunner};
use crate::lima::desktop::Desktop;
use crate::lima::guest::{EXEC_USER, VNC_PASSWORD, VNC_PORT, VNC_UNIT};
use crate::{CellName, Driver, Error, ExecOpts, Refusal, RefusalCode};
use host::checked;
pub use host::{HostClipboard, MacClipboard};
use rfb::{Reader, Step};

pub const SECRET_LEN: usize = 8;
const READY_ASKS: u32 = 40;
const READY_GAP: Duration = Duration::from_millis(250);
/// A viewer that drops and comes back within this long never left.
const GONE_AFTER: Duration = Duration::from_secs(3);

pub struct View {
    addr: SocketAddr,
    task: Option<JoinHandle<()>>,
    driver: Arc<dyn Driver>,
    name: CellName,
    shared: Arc<Shared>,
}

/// How a view a person was shown came to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watched {
    NeverConnected,
    Closed,
    StillOpen,
}

/// What a view's connections have in common.
struct Shared {
    secret: String,
    /// People who gave the password and are connected now.
    viewers: watch::Sender<usize>,
    desktop: Desktop,
    pastes: OnceLock<Pastes>,
}

/// Where a view takes pastes from.
struct Pastes {
    from: Arc<dyn HostClipboard>,
    /// The last change of this machine's clipboard the cell has, or that a
    /// newer copy in the cell came after.
    seen: Mutex<Option<i64>>,
}

impl Shared {
    fn pastes(&self) -> Option<&Pastes> {
        self.pastes.get()
    }

    /// A copy in the cell is newer than anything copied here so far.
    async fn copied_in_the_cell(&self) {
        let Some(pastes) = self.pastes() else { return };
        let mut seen = pastes.seen.lock().await;
        if let Ok(now) = pastes.from.change().await {
            *seen = Some(now);
        }
    }

    /// Gives the cell what was last copied here, unless it has it already.
    async fn give(&self) {
        let Some(pastes) = self.pastes() else { return };
        let mut seen = pastes.seen.lock().await;
        let given = async {
            let now = pastes.from.change().await?;
            if *seen == Some(now) {
                return Ok(());
            }
            let text = pastes.from.read().await?;
            if !text.is_empty() {
                self.desktop.hold_clipboard(text).await?;
            }
            *seen = Some(now);
            Ok::<(), Error>(())
        };
        if let Err(e) = given.await {
            pastes.from.tell(&format!("The paste did not reach the cell: {e}")).await;
        }
    }
}

/// One person in the view, for as long as this lives.
struct Present(Arc<Shared>);

impl Present {
    fn enter(shared: &Arc<Shared>) -> Present {
        shared.viewers.send_modify(|n| *n += 1);
        Present(shared.clone())
    }
}

impl Drop for Present {
    fn drop(&mut self) {
        self.0.viewers.send_modify(|n| *n = n.saturating_sub(1));
    }
}

impl fmt::Debug for View {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("View").field("address", &self.addr).field("cell", &self.name).finish_non_exhaustive()
    }
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

async fn root(driver: &dyn Driver, name: &CellName, what: &str, argv: &[&str], stdin: Option<Vec<u8>>) -> Result<Output, Error> {
    let out = driver.exec(name, &strings(argv), ExecOpts { stdin, ..ExecOpts::root() }).await?;
    if out.success() {
        return Ok(out);
    }
    Err(Error::Tool { what: what.to_owned(), status: out.status, stderr: crate::exec::tail(&out.stderr_lossy()) })
}

/// The command whose stdin and stdout reach `port` on the guest's loopback.
pub fn stream_argv(port: u16) -> Vec<String> {
    vec!["socat".to_owned(), "-".to_owned(), format!("TCP:127.0.0.1:{port}")]
}

impl View {
    /// Starts the screen share with a new password and listens on this
    /// machine's loopback. `driver` is the cell's own, from
    /// [`Cells::driver_of`](crate::Cells::driver_of). Refused while a person
    /// views the screen, since a new password would cut them off.
    pub async fn open(driver: Arc<dyn Driver>, name: CellName) -> Result<View, Error> {
        let unit = driver.exec(&name, &strings(&["systemctl", "cat", VNC_UNIT]), ExecOpts::root()).await?;
        if !unit.success() {
            return Err(Error::Unsupported { what: format!("a view of {name}, which was made without a desktop") });
        }
        let desktop = Desktop::known(driver.clone(), name.clone());
        if desktop.viewers().await? > 0 {
            return Err(Refusal::new(RefusalCode::ScreenInUse, format!("The screen of {name} is already open in a window."), "Use that window, or close it first.").into());
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.map_err(|source| Error::Io { what: "listen on this machine's loopback", source })?;
        let addr = listener.local_addr().map_err(|source| Error::Io { what: "read the view's address", source })?;
        let secret = make_secret()?;
        let folder = VNC_PASSWORD.rsplit_once('/').map_or("/run/adytum/vnc", |(f, _)| f);
        root(&*driver, &name, "make the screen share's folder", &["install", "-d", "-o", EXEC_USER, "-g", EXEC_USER, "-m", "0700", folder], None).await?;
        // dd, not tee: tee would print the password back.
        let of = format!("of={VNC_PASSWORD}");
        root(&*driver, &name, "give the screen share its password", &["runuser", "-u", EXEC_USER, "--", "dd", &of, "status=none"], Some(secret.clone().into_bytes())).await?;
        root(&*driver, &name, "keep the password private", &["chmod", "0600", VNC_PASSWORD], None).await?;
        root(&*driver, &name, "start the screen share", &["systemctl", "restart", VNC_UNIT], None).await?;
        let listening = format!("sport = :{VNC_PORT}");
        for ask in 1..=READY_ASKS {
            let out = root(&*driver, &name, "look for the screen share", &["ss", "-H", "-ltn", &listening], None).await?;
            if !out.stdout.is_empty() {
                break;
            }
            if ask == READY_ASKS {
                return Err(Error::Tool { what: "the screen share".to_owned(), status: None, stderr: "It did not start listening.".to_owned() });
            }
            tokio::time::sleep(READY_GAP).await;
        }
        let shared = Arc::new(Shared { secret, viewers: watch::Sender::new(0), desktop, pastes: OnceLock::new() });
        let task = tokio::spawn(accept_loop(listener, driver.clone(), name.clone(), shared.clone()));
        Ok(View { addr, task: Some(task), driver, name, shared })
    }

    pub fn address(&self) -> SocketAddr {
        self.addr
    }

    pub fn url(&self) -> String {
        format!("vnc://{}", self.addr)
    }

    /// The password for this view alone.
    pub fn secret(&self) -> &str {
        &self.shared.secret
    }

    /// Opens the view in this Mac's Screen Sharing, signed in: the person is
    /// asked for no password. Pastes in the view come from this Mac's
    /// clipboard.
    pub async fn show(&self) -> Result<(), Error> {
        if std::env::consts::OS != "macos" {
            return Err(Error::Unsupported { what: format!("opening a viewer on {}; open {} in a VNC viewer", std::env::consts::OS, self.url()) });
        }
        self.paste_from(Arc::new(MacClipboard::new()))?;
        checked(SystemRunner::new().run(&self.opener()).await?, "open Screen Sharing").map(drop)
    }

    /// The command that hands Screen Sharing the address with the password in
    /// it. It is a script on stdin, not `open <url>`, so the password is in
    /// no argument, file or clipboard.
    fn opener(&self) -> Command {
        let script =
            format!("ObjC.import('AppKit'); if (!$.NSWorkspace.sharedWorkspace.openURL($.NSURL.URLWithString('vnc://:{}@{}'))) throw 'no app opened it'", self.secret(), self.addr);
        Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-"]).pass_env(&["HOME"]).stdin_bytes(script.into_bytes()).deadline(Duration::from_secs(30))
    }

    /// Brings Screen Sharing to the front, for a view already open there;
    /// whether it could.
    pub async fn front() -> bool {
        let front = Command::new("/usr/bin/open").args(["-b", "com.apple.ScreenSharing"]).pass_env(&["HOME"]).deadline(Duration::from_secs(30));
        std::env::consts::OS == "macos" && SystemRunner::new().run(&front).await.is_ok_and(|out| out.success())
    }

    /// Takes the pastes of every viewer that connects from now on from
    /// `clipboard`, with a Mac's Command key as Control. Once per view.
    pub fn paste_from(&self, clipboard: Arc<dyn HostClipboard>) -> Result<(), Error> {
        self.shared.pastes.set(Pastes { from: clipboard, seen: Mutex::new(None) }).map_err(|_| Error::Unsupported { what: "showing one view twice".to_owned() })
    }

    /// Waits for a person to connect, and then for them to leave.
    pub async fn watch(&self, connect: Duration, stay: Option<Duration>) -> Watched {
        let mut viewers = self.shared.viewers.subscribe();
        if tokio::time::timeout(connect, viewers.wait_for(|n| *n > 0)).await.is_err() {
            return Watched::NeverConnected;
        }
        let left = async {
            loop {
                let _ = viewers.wait_for(|n| *n == 0).await;
                if tokio::time::timeout(GONE_AFTER, viewers.wait_for(|n| *n > 0)).await.is_err() {
                    return;
                }
            }
        };
        match stay {
            None => left.await,
            Some(limit) => {
                if tokio::time::timeout(limit, left).await.is_err() {
                    return Watched::StillOpen;
                }
            }
        }
        Watched::Closed
    }

    /// Stops listening and stops the screen share; the password goes with it,
    /// and so does what was pasted.
    pub async fn close(mut self) -> Result<(), Error> {
        if self.shared.pastes().is_some() {
            let _ = self.shared.desktop.clear_clipboard().await;
        }
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        root(&*self.driver, &self.name, "stop the screen share", &["systemctl", "stop", VNC_UNIT], None).await?;
        root(&*self.driver, &self.name, "remove the password", &["rm", "-f", "--", VNC_PASSWORD], None).await.map(drop)
    }
}

impl Drop for View {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Eight random letters and digits. Bytes of 248 and over are thrown away
/// so every character is equally likely.
fn make_secret() -> Result<String, Error> {
    const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = String::with_capacity(SECRET_LEN);
    while out.len() < SECRET_LEN {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| Error::Io { what: "get random bytes for a password", source: std::io::Error::other(e.to_string()) })?;
        for b in bytes.into_iter().filter(|b| *b < 248) {
            if out.len() < SECRET_LEN {
                out.push(char::from(ALPHABET[usize::from(b) % ALPHABET.len()]));
            }
        }
    }
    Ok(out)
}

async fn accept_loop(listener: TcpListener, driver: Arc<dyn Driver>, name: CellName, shared: Arc<Shared>) {
    // Dropping the set, when this task is aborted, ends every connection.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                if let Ok((socket, _)) = accepted {
                    connections.spawn(serve(socket, driver.clone(), name.clone(), shared.clone()));
                } else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

async fn serve(mut socket: TcpStream, driver: Arc<dyn Driver>, name: CellName, shared: Arc<Shared>) {
    let Ok(mut stream) = driver.stream(&name, &stream_argv(VNC_PORT), ExecOpts::default()).await else { return };
    let (mut from_viewer, mut to_viewer) = socket.split();
    let (mut from_cell, mut to_cell) = tokio::io::split(&mut stream);
    let up = async {
        let mut reader = Reader::new(shared.pastes().is_some());
        // Dropped, and so counted out, with the connection.
        let mut present = None;
        let mut bytes = vec![0; 16 * 1024];
        loop {
            let n = from_viewer.read(&mut bytes).await?;
            if n == 0 {
                drop(present);
                return to_cell.shutdown().await;
            }
            for step in reader.push(&bytes[..n]) {
                match step {
                    Step::Send(message) => to_cell.write_all(&message).await?,
                    Step::Entered => present = Some(Present::enter(&shared)),
                    Step::Copy => shared.copied_in_the_cell().await,
                    Step::Paste => shared.give().await,
                }
            }
            to_cell.flush().await?;
        }
    };
    let down = async {
        tokio::io::copy(&mut from_cell, &mut to_viewer).await?;
        to_viewer.shutdown().await
    };
    let _ = tokio::try_join!(up, down);
    let _ = stream.finish().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{duplex, failed, ok, FakeDriver};
    use crate::CellState;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn a_secret_is_eight_letters_and_digits_and_differs_each_time() {
        let (a, b) = (make_secret().unwrap(), make_secret().unwrap());
        assert_eq!(a.len(), SECRET_LEN);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn a_view_listens_on_loopback_and_carries_each_connection_through_the_stream() {
        let name: CellName = "adytum-test-desk".parse().unwrap();
        let fake = FakeDriver::new();
        fake.add_cell(&name, CellState::Running);
        fake.on_exec(listening);
        fake.on_stream(|argv| {
            assert_eq!(argv, ["socat", "-", "TCP:127.0.0.1:5900"]);
            let (ours, mut theirs) = duplex();
            tokio::spawn(async move { theirs.write_all(b"RFB 003.008\n").await });
            Ok(ours)
        });
        let driver: Arc<dyn Driver> = Arc::new(fake.clone());
        let view = View::open(driver, name.clone()).await.unwrap();
        assert!(view.address().ip().is_loopback());
        assert_eq!(view.url(), format!("vnc://{}", view.address()));
        let mut socket = TcpStream::connect(view.address()).await.unwrap();
        let mut banner = [0u8; 12];
        socket.read_exact(&mut banner).await.unwrap();
        assert_eq!(&banner, b"RFB 003.008\n");
        let secret = view.secret().to_owned();
        let password = fake.calls().into_iter().find_map(|c| match c {
            crate::testing::DriverCall::Exec(e) if e.argv.iter().any(|a| a.starts_with("of=")) => Some(e),
            _ => None,
        });
        let password = password.unwrap();
        assert_eq!(password.stdin, secret.as_bytes(), "the password goes in as stdin, never as an argument");
        assert!(password.root && password.argv.iter().all(|a| !a.contains(&secret)));
        view.close().await.unwrap();
        let lines: Vec<String> = fake.calls().iter().map(ToString::to_string).collect();
        assert!(!lines.iter().any(|l| l.contains("xclip")), "a view no one was shown leaves the cell's clipboard alone");
        assert!(lines.ends_with(&[format!("exec {name} (root) systemctl stop adytum-vnc.service"), format!("exec {name} (root) rm -f -- /run/adytum/vnc/pass")]), "{lines:?}");
    }

    fn listening(e: &crate::testing::Exec) -> Output {
        if e.argv[0] == "ss" && e.argv.contains(&"-ltn".to_owned()) {
            ok("LISTEN 0 32 127.0.0.1:5900 0.0.0.0:*\n")
        } else {
            ok("")
        }
    }

    /// A clipboard in memory, and what it held after each copy.
    #[derive(Default)]
    struct Copies(std::sync::Mutex<Vec<Vec<u8>>>);

    impl Copies {
        fn copy(&self, text: &str) {
            self.0.lock().unwrap().push(text.as_bytes().to_vec());
        }
        fn now(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().last().cloned().unwrap_or_default()).unwrap()
        }
    }

    #[async_trait::async_trait]
    impl HostClipboard for Copies {
        async fn change(&self) -> Result<i64, Error> {
            Ok(self.0.lock().unwrap().len() as i64)
        }
        async fn read(&self) -> Result<Vec<u8>, Error> {
            Ok(self.now().into_bytes())
        }
    }

    fn held(fake: &FakeDriver) -> Vec<String> {
        let texts = fake.calls().into_iter().filter_map(|c| match c {
            crate::testing::DriverCall::Exec(e) if e.argv.iter().any(|a| a.contains("exec setsid -w xclip")) => Some(String::from_utf8(e.stdin).unwrap()),
            _ => None,
        });
        texts.collect()
    }

    const COMMAND_DOWN: [u8; 8] = [4, 1, 0, 0, 0, 0, 0xff, 0xeb];
    const COMMAND_UP: [u8; 8] = [4, 0, 0, 0, 0, 0, 0xff, 0xeb];
    const V: [u8; 8] = [4, 1, 0, 0, 0, 0, 0, 0x76];
    const C: [u8; 8] = [4, 1, 0, 0, 0, 0, 0, 0x63];

    #[tokio::test]
    async fn a_shown_view_gives_the_cell_what_was_last_copied_here_at_each_paste_and_nothing_else() {
        let name: CellName = "adytum-test-desk".parse().unwrap();
        let fake = FakeDriver::new();
        fake.add_cell(&name, CellState::Running);
        fake.on_exec(listening);
        let (far, mut cell) = tokio::sync::mpsc::unbounded_channel();
        fake.on_stream(move |_| {
            let (ours, theirs) = duplex();
            far.send(theirs).unwrap();
            Ok(ours)
        });
        let view = View::open(Arc::new(fake.clone()), name).await.unwrap();
        let copies = Arc::new(Copies::default());
        copies.copy("copied before");
        view.paste_from(copies.clone()).unwrap();

        let mut viewer = TcpStream::connect(view.address()).await.unwrap();
        let mut cell = cell.recv().await.unwrap();
        let mut got = [0u8; 8];
        viewer.write_all(&[&b"RFB 003.003\n"[..], &[7; 16]].concat()).await.unwrap();
        cell.read_exact(&mut [0; 28]).await.unwrap();
        viewer.write_all(&[1]).await.unwrap();
        cell.read_exact(&mut [0; 1]).await.unwrap();

        let press = |keys: &'static [&'static [u8]]| keys.concat();
        let control: [u8; 8] = [4, 1, 0, 0, 0, 0, 0xff, 0xe3];
        let steps: [(Option<&str>, Vec<u8>, &[&str]); 5] = [
            (None, press(&[&COMMAND_DOWN, &V]), &["copied before"]),
            // The cell has it: the same paste again, any number of times.
            (None, press(&[&COMMAND_DOWN, &V]), &["copied before"]),
            (Some("næste ✓"), press(&[&COMMAND_DOWN, &V]), &["copied before", "næste ✓"]),
            // Copied here, but then something newer was copied in the cell.
            (Some("older"), press(&[&COMMAND_DOWN, &C]), &["copied before", "næste ✓"]),
            (None, press(&[&COMMAND_DOWN, &V]), &["copied before", "næste ✓"]),
        ];
        for (copy, keys, want) in steps {
            if let Some(text) = copy {
                copies.copy(text);
            }
            viewer.write_all(&keys).await.unwrap();
            cell.read_exact(&mut got).await.unwrap();
            assert_eq!(got, control, "Command goes on as Control");
            cell.read_exact(&mut got).await.unwrap();
            // The letter arrives only once the clipboard is there.
            assert_eq!(held(&fake), want);
            viewer.write_all(&COMMAND_UP).await.unwrap();
            cell.read_exact(&mut got).await.unwrap();
        }
        copies.copy("never pasted");
        drop(viewer);
        assert_eq!(view.watch(Duration::ZERO, None).await, Watched::Closed);
        view.close().await.unwrap();
        assert_eq!(held(&fake).len(), 2, "what was not pasted never left");
        assert!(fake.calls().iter().any(|c| c.to_string().contains("pkill -x xclip")), "the cell's clipboard is emptied with the view");
    }

    #[tokio::test]
    async fn the_viewer_is_handed_the_password_on_stdin_and_never_as_an_argument() {
        let name: CellName = "adytum-test-desk".parse().unwrap();
        let fake = FakeDriver::new();
        fake.add_cell(&name, CellState::Running);
        fake.on_exec(listening);
        let view = View::open(Arc::new(fake), name).await.unwrap();
        let opener = view.opener();
        assert!(opener.argv().iter().all(|a| !a.contains(view.secret())), "{:?}", opener.argv());
        assert!(String::from_utf8_lossy(opener.stdin().unwrap()).contains(&format!("vnc://:{}@{}", view.secret(), view.address())));
        assert!(!format!("{view:?}").contains(view.secret()));
    }

    #[tokio::test]
    async fn a_screen_open_in_a_window_is_not_opened_again() {
        let name: CellName = "adytum-test-desk".parse().unwrap();
        let fake = FakeDriver::new();
        fake.add_cell(&name, CellState::Running);
        fake.on_exec(|e| if e.argv[0] == "ss" { ok("0 0 127.0.0.1:5900 127.0.0.1:41234\n") } else { ok("") });
        match View::open(Arc::new(fake.clone()), name).await {
            Err(Error::Refused(r)) => assert_eq!(r.code, RefusalCode::ScreenInUse),
            other => panic!("{other:?}"),
        }
        assert!(!fake.calls().iter().any(|c| c.to_string().contains("restart")), "the window that is open stays");
    }

    #[tokio::test]
    async fn a_cell_without_a_desktop_has_no_view() {
        let name: CellName = "adytum-test-plain".parse().unwrap();
        let fake = FakeDriver::new();
        fake.add_cell(&name, CellState::Running);
        fake.on_exec(|_| failed(1, "No files found for adytum-vnc.service."));
        assert!(matches!(View::open(Arc::new(fake), name).await, Err(Error::Unsupported { .. })));
    }
}
