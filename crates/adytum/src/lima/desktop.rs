//! The screen, keyboard, clipboard and file folders of a desktop cell, for
//! a person at a terminal and for an agent: `adytum screen`, `adytum
//! clipboard`, the Inbox and Downloads folders, and `adytum mcp`. Every
//! action is a command run in the cell as its user, through the cell's own
//! driver, so nothing listens anywhere.
//!
//! Only one hand drives a screen at a time: while a person is connected
//! through `adytum view`, input is refused unless the caller says the two
//! are working together.

pub mod hand;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::exec::Output;
use crate::lima::guest::{desktop_tools_script, CELL_HOME, DISPLAY, DOWNLOADS, INBOX, VNC_PORT};
use crate::{CellName, Driver, Error, ExecOpts, Refusal, RefusalCode};

/// The display's size in pixels; coordinates are in this space, from the
/// top left.
pub const SCREEN: (u32, u32) = (1280, 800);
const DISPLAY_UNIT: &str = "adytum-display.service";
/// Between keys: fast enough for a sentence, slow enough that a page's
/// scripts see every key.
const KEY_DELAY_MS: u32 = 25;
/// How long a clipboard is served unless the caller says otherwise.
pub const CLIPBOARD_SECONDS: u32 = 60;
/// How many pastes a clipboard serves unless the caller says otherwise.
pub const CLIPBOARD_PASTES: u32 = 3;
const QUICK: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

impl Button {
    fn number(self) -> &'static str {
        match self {
            Self::Left => "1",
            Self::Middle => "2",
            Self::Right => "3",
        }
    }
}

impl std::str::FromStr for Button {
    type Err = Error;
    fn from_str(text: &str) -> Result<Button, Error> {
        match text {
            "left" => Ok(Self::Left),
            "middle" => Ok(Self::Middle),
            "right" => Ok(Self::Right),
            _ => Err(Error::Invalid { what: "mouse button", rule: "left, middle or right" }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    /// X11 gives the wheel buttons 4 to 7.
    fn button(self) -> &'static str {
        match self {
            Self::Up => "4",
            Self::Down => "5",
            Self::Left => "6",
            Self::Right => "7",
        }
    }
}

impl std::str::FromStr for Direction {
    type Err = Error;
    fn from_str(text: &str) -> Result<Direction, Error> {
        match text {
            "up" => Ok(Self::Up),
            "down" => Ok(Self::Down),
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            _ => Err(Error::Invalid { what: "scroll direction", rule: "up, down, left or right" }),
        }
    }
}

/// A point on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub x: u32,
    pub y: u32,
}

impl Point {
    pub fn new(x: u32, y: u32) -> Result<Point, Error> {
        if x >= SCREEN.0 || y >= SCREEN.1 {
            return Err(Error::Invalid { what: "point on the screen", rule: "x below 1280 and y below 800" });
        }
        Ok(Point { x, y })
    }

    fn args(self) -> [String; 2] {
        [self.x.to_string(), self.y.to_string()]
    }
}

/// A file in the cell's Downloads folder.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Download {
    pub name: String,
    pub bytes: u64,
}

/// A file name with no folder in it, so a copy stays in its folder.
fn file_name(name: &str) -> Result<&str, Error> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err(Error::Invalid { what: "file name", rule: "a name with no / in it, not . or .." });
    }
    Ok(name)
}

/// xdotool's key names, joined with `+`: letters, digits and `_`.
fn key_chord(chord: &str) -> Result<&str, Error> {
    let fine = !chord.is_empty() && chord.split('+').all(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    if !fine {
        return Err(Error::Invalid { what: "key", rule: "xdotool key names joined with +, such as ctrl+l, Return or shift+Tab" });
    }
    Ok(chord)
}

fn strings<const N: usize>(parts: [&str; N]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_owned()).collect()
}

/// A desktop cell's screen, clipboard and folders.
#[derive(Clone)]
pub struct Desktop {
    driver: Arc<dyn Driver>,
    name: CellName,
}

impl std::fmt::Debug for Desktop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Desktop").field("cell", &self.name).finish_non_exhaustive()
    }
}

impl Desktop {
    /// `driver` is the cell's own, from [`Cells::driver_of`](crate::Cells::driver_of).
    pub async fn open(driver: Arc<dyn Driver>, name: CellName) -> Result<Desktop, Error> {
        let unit = driver.exec(&name, &strings(["systemctl", "cat", DISPLAY_UNIT]), ExecOpts::root()).await?;
        if !unit.success() {
            return Err(Error::Unsupported { what: format!("a screen of {name}, which was made without a desktop") });
        }
        Ok(Desktop { driver, name })
    }

    /// A desktop already known to be one.
    pub(crate) fn known(driver: Arc<dyn Driver>, name: CellName) -> Desktop {
        Desktop { driver, name }
    }

    pub fn name(&self) -> &CellName {
        &self.name
    }

    async fn as_user(&self, what: &str, argv: Vec<String>, stdin: Option<Vec<u8>>, deadline: Duration) -> Result<Output, Error> {
        let opts = ExecOpts { env: vec![("DISPLAY".to_owned(), DISPLAY.to_owned())], stdin, deadline: Some(deadline), root: false };
        let out = self.driver.exec(&self.name, &argv, opts).await?;
        if out.status == Some(127) {
            return Err(Error::Tool {
                what: format!("{what}: this desktop has no screen tools yet; run `adytum screen {} setup` once", self.name),
                status: out.status,
                stderr: crate::exec::tail(&out.stderr_lossy()),
            });
        }
        Ok(out)
    }

    async fn ok(&self, what: &str, argv: Vec<String>, stdin: Option<Vec<u8>>, deadline: Duration) -> Result<Output, Error> {
        let out = self.as_user(what, argv, stdin, deadline).await?;
        if out.success() {
            return Ok(out);
        }
        Err(Error::Tool { what: what.to_owned(), status: out.status, stderr: crate::exec::tail(&out.stderr_lossy()) })
    }

    /// Installs the window manager and the screen tools, and makes the
    /// Inbox and Downloads folders, in a desktop cell made before they were
    /// part of the desktop. A cell made now has them from its first boot.
    pub async fn setup(&self) -> Result<(), Error> {
        let opts = ExecOpts { stdin: Some(desktop_tools_script().into_bytes()), deadline: Some(Duration::from_secs(600)), ..ExecOpts::root() };
        let out = self.driver.exec(&self.name, &strings(["sh", "-eu", "-s"]), opts).await?;
        if out.success() {
            return Ok(());
        }
        Err(Error::Tool { what: "set up the desktop's tools".to_owned(), status: out.status, stderr: crate::exec::tail(&out.stderr_lossy()) })
    }

    /// How many people are connected through `adytum view` now.
    pub async fn viewers(&self) -> Result<usize, Error> {
        let sport = format!("sport = :{VNC_PORT}");
        let argv = vec!["ss".to_owned(), "-H".to_owned(), "-tn".to_owned(), "state".to_owned(), "established".to_owned(), sport];
        let out = self.driver.exec(&self.name, &argv, ExecOpts::root()).await?;
        if !out.success() {
            return Err(Error::Tool { what: "look for viewers".to_owned(), status: out.status, stderr: crate::exec::tail(&out.stderr_lossy()) });
        }
        Ok(out.stdout_lossy().lines().filter(|l| !l.trim().is_empty()).count())
    }

    /// Refuses input while a person views the screen, unless `shared`.
    async fn take_the_wheel(&self, shared: bool) -> Result<(), Error> {
        if shared || self.viewers().await? == 0 {
            return Ok(());
        }
        Err(Refusal::new(
            RefusalCode::ScreenInUse,
            format!("A person is using the screen of {} through `adytum view`.", self.name),
            "Wait until they close the view, or pass --shared when you are working on it together.",
        )
        .into())
    }

    /// The whole screen as a PNG. scrot refuses a stdout it cannot `access`,
    /// as under sudo, so it writes into the user's home (mode 0700), picking
    /// a free name, and its `--exec` prints the file and removes it.
    pub async fn shot(&self) -> Result<Vec<u8>, Error> {
        let file = format!("{CELL_HOME}/.adytum-shot.png");
        let argv = vec!["scrot".to_owned(), "--silent".to_owned(), "--exec".to_owned(), "cat \"$f\"; rm -f \"$f\"".to_owned(), file];
        let out = self.ok("take a screenshot", argv, None, QUICK).await?;
        if !out.stdout.starts_with(b"\x89PNG") {
            return Err(Error::Tool { what: "take a screenshot".to_owned(), status: out.status, stderr: "scrot did not write a PNG.".to_owned() });
        }
        Ok(out.stdout)
    }

    pub async fn click(&self, at: Point, button: Button, count: u8, shared: bool) -> Result<(), Error> {
        self.take_the_wheel(shared).await?;
        let [x, y] = at.args();
        let argv = vec!["xdotool".into(), "mousemove".into(), x, y, "click".into(), "--repeat".into(), count.max(1).to_string(), button.number().into()];
        self.ok("click", argv, None, QUICK).await.map(drop)
    }

    pub async fn move_to(&self, at: Point, shared: bool) -> Result<(), Error> {
        self.take_the_wheel(shared).await?;
        let [x, y] = at.args();
        self.ok("move the pointer", vec!["xdotool".into(), "mousemove".into(), x, y], None, QUICK).await.map(drop)
    }

    /// Presses the left button at `from`, moves to `to` and lets go.
    pub async fn drag(&self, from: Point, to: Point, shared: bool) -> Result<(), Error> {
        self.take_the_wheel(shared).await?;
        let ([x1, y1], [x2, y2]) = (from.args(), to.args());
        let argv: Vec<String> =
            ["xdotool", "mousemove", &x1, &y1, "mousedown", "1", "sleep", "0.2", "mousemove", &x2, &y2, "sleep", "0.2", "mouseup", "1"].iter().map(|s| (*s).to_owned()).collect();
        self.ok("drag", argv, None, QUICK).await.map(drop)
    }

    pub async fn scroll(&self, at: Point, direction: Direction, ticks: u8, shared: bool) -> Result<(), Error> {
        self.take_the_wheel(shared).await?;
        let [x, y] = at.args();
        let argv = vec!["xdotool".into(), "mousemove".into(), x, y, "click".into(), "--repeat".into(), ticks.max(1).to_string(), direction.button().into()];
        self.ok("scroll", argv, None, QUICK).await.map(drop)
    }

    /// Presses each chord in turn, such as `ctrl+l` or `Return`.
    pub async fn key(&self, chords: &[String], shared: bool) -> Result<(), Error> {
        if chords.is_empty() {
            return Err(Error::Invalid { what: "key", rule: "at least one key, such as Return" });
        }
        let mut argv = strings(["xdotool", "key", "--clearmodifiers", "--"]);
        for chord in chords {
            argv.push(key_chord(chord)?.to_owned());
        }
        self.take_the_wheel(shared).await?;
        self.ok("press keys", argv, None, QUICK).await.map(drop)
    }

    /// Types `text` into whatever has the keyboard. The text goes in on
    /// stdin, never as an argument, and one key at a time with a pause, so
    /// none is dropped.
    pub async fn type_text(&self, text: &str, shared: bool) -> Result<(), Error> {
        self.take_the_wheel(shared).await?;
        let keys = u64::try_from(text.chars().count()).unwrap_or(u64::MAX);
        let deadline = QUICK + Duration::from_millis(keys.saturating_mul(u64::from(KEY_DELAY_MS) * 2));
        let argv = vec!["xdotool".into(), "type".into(), "--clearmodifiers".into(), "--delay".into(), KEY_DELAY_MS.to_string(), "--file".into(), "-".into()];
        self.ok("type", argv, Some(text.as_bytes().to_vec()), deadline).await.map(drop)
    }

    /// Waits until the screen stops changing for `quiet`, or `timeout`
    /// passes: `true` when it settled.
    pub async fn wait(&self, quiet: Duration, timeout: Duration) -> Result<bool, Error> {
        let started = Instant::now();
        let mut last = Sha256::digest(self.shot().await?);
        let mut still_since = Instant::now();
        loop {
            if still_since.elapsed() >= quiet {
                return Ok(true);
            }
            if started.elapsed() >= timeout {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            let now = Sha256::digest(self.shot().await?);
            if now != last {
                last = now;
                still_since = Instant::now();
            }
        }
    }

    /// Puts `text` on the cell's clipboard and serves it for `pastes`
    /// pastes or `seconds`, whichever comes first; then the clipboard is
    /// empty. Returns when it is empty again. The text goes in on stdin and
    /// lives only in the serving program's memory.
    pub async fn serve_clipboard(&self, text: Vec<u8>, pastes: u32, seconds: u32) -> Result<(), Error> {
        self.clear_clipboard().await?;
        let argv = vec![
            "timeout".to_owned(),
            seconds.max(1).to_string(),
            "xclip".to_owned(),
            "-quiet".to_owned(),
            "-selection".to_owned(),
            "clipboard".to_owned(),
            "-loops".to_owned(),
            pastes.max(1).to_string(),
        ];
        let deadline = Duration::from_secs(u64::from(seconds.max(1)) + 30);
        let out = self.as_user("serve the clipboard", argv, Some(text), deadline).await?;
        // 124 is timeout's code once the time is up: the clipboard is cleared, as asked.
        if out.success() || out.status == Some(124) || out.status == Some(143) {
            return Ok(());
        }
        Err(Error::Tool { what: "serve the clipboard".to_owned(), status: out.status, stderr: crate::exec::tail(&out.stderr_lossy()) })
    }

    /// Puts `text` on the cell's clipboard and returns once it is there, for
    /// any number of pastes, until something else is copied or
    /// [`Desktop::clear_clipboard`]. The text goes in on stdin and lives only
    /// in the serving program's memory.
    pub(crate) async fn hold_clipboard(&self, text: Vec<u8>) -> Result<(), Error> {
        // xclip goes to the background once it has the clipboard; its output
        // is closed, or this call would wait for it to end.
        let hold = "pkill -x xclip; exec setsid -w xclip -selection clipboard >/dev/null 2>&1";
        self.ok("put a paste on the clipboard", strings(["sh", "-c", hold]), Some(text), QUICK).await.map(drop)
    }

    /// What the clipboard holds now; reading it counts as a paste.
    pub async fn clipboard(&self) -> Result<Vec<u8>, Error> {
        let out = self.as_user("read the clipboard", strings(["xclip", "-selection", "clipboard", "-o"]), None, QUICK).await?;
        // xclip says so and exits 1 when no program holds the clipboard.
        Ok(if out.success() { out.stdout } else { Vec::new() })
    }

    /// Stops serving the clipboard Adytum put text on.
    pub async fn clear_clipboard(&self) -> Result<(), Error> {
        let out = self.as_user("clear the clipboard", strings(["pkill", "-x", "xclip"]), None, QUICK).await?;
        // pkill exits 1 when there was nothing to stop.
        if out.success() || out.status == Some(1) {
            return Ok(());
        }
        Err(Error::Tool { what: "clear the clipboard".to_owned(), status: out.status, stderr: crate::exec::tail(&out.stderr_lossy()) })
    }

    /// Copies a file into the cell's Inbox and gives its path there, for a
    /// file dialog or a program in the cell.
    pub async fn put_file(&self, host: &Path) -> Result<String, Error> {
        let name = host.file_name().and_then(|n| n.to_str()).ok_or(Error::Invalid { what: "file to put in the Inbox", rule: "a file whose name is text" })?;
        let guest = format!("{INBOX}/{}", file_name(name)?);
        self.driver.copy_in(&self.name, host, &guest, None).await?;
        Ok(guest)
    }

    /// The files in the cell's Downloads folder, a download still under way
    /// (`.part`) left out.
    pub async fn downloads(&self) -> Result<Vec<Download>, Error> {
        let argv = strings(["find", DOWNLOADS, "-maxdepth", "1", "-type", "f", "-printf", "%s\\t%f\\n"]);
        let out = self.ok("list the downloads", argv, None, QUICK).await?;
        Ok(out
            .stdout_lossy()
            .lines()
            .filter_map(|line| {
                let (bytes, name) = line.split_once('\t')?;
                (!Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("part"))).then(|| Download { name: name.to_owned(), bytes: bytes.parse().unwrap_or(0) })
            })
            .collect())
    }

    /// Copies a file out of the Downloads folder to `host`.
    pub async fn take_download(&self, name: &str, host: &Path) -> Result<(), Error> {
        let guest = format!("{DOWNLOADS}/{}", file_name(name)?);
        self.driver.copy_out(&self.name, &guest, host).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{failed, ok, DriverCall, FakeDriver};
    use crate::CellState;

    fn desk(answer: impl FnMut(&crate::testing::Exec) -> Output + Send + 'static) -> (FakeDriver, CellName) {
        let name: CellName = "adytum-test-desk".parse().unwrap();
        let fake = FakeDriver::new();
        fake.add_cell(&name, CellState::Running);
        fake.on_exec(answer);
        (fake, name)
    }

    fn execs(fake: &FakeDriver) -> Vec<crate::testing::Exec> {
        fake.calls()
            .into_iter()
            .filter_map(|c| match c {
                DriverCall::Exec(e) => Some(e),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn input_is_refused_while_a_person_views_the_screen_unless_shared() {
        let (fake, name) = desk(|e| if e.argv[0] == "ss" { ok("0 0 127.0.0.1:5900 127.0.0.1:41234\n") } else { ok("") });
        let desktop = Desktop::open(Arc::new(fake.clone()), name).await.unwrap();
        let at = Point::new(10, 20).unwrap();
        match desktop.click(at, Button::Left, 1, false).await {
            Err(Error::Refused(r)) => assert_eq!(r.code, RefusalCode::ScreenInUse),
            other => panic!("{other:?}"),
        }
        assert!(!execs(&fake).iter().any(|e| e.argv[0] == "xdotool"), "nothing was clicked");
        desktop.click(at, Button::Left, 2, true).await.unwrap();
        let click = execs(&fake).into_iter().find(|e| e.argv[0] == "xdotool").unwrap();
        assert_eq!(click.argv, ["xdotool", "mousemove", "10", "20", "click", "--repeat", "2", "1"]);
        assert!(!click.root, "input runs as the cell's user");
        assert_eq!(click.env.get("DISPLAY").map(String::as_str), Some(":99"));
    }

    #[tokio::test]
    async fn typed_text_goes_in_on_stdin_and_never_as_an_argument() {
        let (fake, name) = desk(|_| ok(""));
        let desktop = Desktop::open(Arc::new(fake.clone()), name).await.unwrap();
        desktop.type_text("hunter2 $(x) 'a b'", false).await.unwrap();
        let typed = execs(&fake).into_iter().find(|e| e.argv[0] == "xdotool").unwrap();
        assert_eq!(typed.stdin, b"hunter2 $(x) 'a b'");
        assert!(typed.argv.iter().all(|a| !a.contains("hunter2")), "{:?}", typed.argv);
        assert!(typed.argv.windows(2).any(|w| w == ["--file", "-"]));
    }

    #[tokio::test]
    async fn the_clipboard_is_served_for_a_few_pastes_then_cleared_and_its_text_is_never_an_argument() {
        let (fake, name) = desk(|e| match e.argv[0].as_str() {
            "pkill" => failed(1, ""),
            "timeout" => failed(124, ""),
            _ => ok(""),
        });
        let desktop = Desktop::open(Arc::new(fake.clone()), name).await.unwrap();
        desktop.serve_clipboard(b"s3cret".to_vec(), 3, 60).await.unwrap();
        let served = execs(&fake).into_iter().find(|e| e.argv[0] == "timeout").unwrap();
        assert_eq!(served.argv, ["timeout", "60", "xclip", "-quiet", "-selection", "clipboard", "-loops", "3"]);
        assert_eq!(served.stdin, b"s3cret");
        let all = execs(&fake);
        assert!(all.iter().position(|e| e.argv[0] == "pkill") < all.iter().position(|e| e.argv[0] == "timeout"), "the last clipboard goes first");
    }

    #[tokio::test]
    async fn keys_are_xdotool_names_and_nothing_else() {
        let (fake, name) = desk(|_| ok(""));
        let desktop = Desktop::open(Arc::new(fake.clone()), name).await.unwrap();
        desktop.key(&["ctrl+l".to_owned(), "Return".to_owned()], false).await.unwrap();
        for bad in ["", "ctrl+", "a b", "$(x)", "--help"] {
            assert!(desktop.key(&[bad.to_owned()], false).await.is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn files_go_in_through_the_inbox_and_out_of_downloads_by_name_only() {
        let (fake, name) = desk(|e| if e.argv[0] == "find" { ok("12\treport.pdf\n7\tbig.zip.part\n") } else { ok("") });
        let desktop = Desktop::open(Arc::new(fake.clone()), name).await.unwrap();
        assert_eq!(desktop.downloads().await.unwrap(), [Download { name: "report.pdf".to_owned(), bytes: 12 }]);
        for bad in ["../x", "a/b", "..", ""] {
            assert!(desktop.take_download(bad, Path::new("/tmp/x")).await.is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_cell_without_a_desktop_has_no_screen() {
        let (fake, name) = desk(|_| failed(1, "No files found for adytum-display.service."));
        assert!(matches!(Desktop::open(Arc::new(fake), name).await, Err(Error::Unsupported { .. })));
    }

    #[test]
    fn a_point_is_on_the_screen() {
        assert!(Point::new(1279, 799).is_ok());
        assert!(Point::new(1280, 0).is_err() && Point::new(0, 800).is_err());
    }
}
