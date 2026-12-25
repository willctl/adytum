//! This machine's side of a view: its clipboard, and a word to its person.

use std::time::Duration;

use async_trait::async_trait;

use crate::exec::{Command, Output, Runner, SystemRunner};
use crate::Error;

/// The clipboard a view takes pastes from.
#[async_trait]
pub trait HostClipboard: Send + Sync {
    /// A number that changes each time something is copied.
    async fn change(&self) -> Result<i64, Error>;
    /// The text it holds; empty when it holds none.
    async fn read(&self) -> Result<Vec<u8>, Error>;
    /// Shows the person a short message, if there is a way to.
    async fn tell(&self, _text: &str) {}
}

/// This Mac's clipboard, through the programs macOS ships. Its text
/// comes on a pipe, never as an argument.
pub struct MacClipboard(SystemRunner);

const CHANGE: &str = "ObjC.import('AppKit'); $.NSPasteboard.generalPasteboard.changeCount";
const TELL: [&str; 6] = ["-e", "on run words", "-e", "display notification (item 1 of words) with title \"Adytum\"", "-e", "end run"];

impl MacClipboard {
    pub fn new() -> MacClipboard {
        MacClipboard(SystemRunner::new())
    }

    /// An app opened from the Finder has no locale, and the clipboard's
    /// programs then take text for Mac Roman.
    fn program(path: &str) -> Command {
        Command::new(path).pass_env(&["HOME"]).env("LC_ALL", "en_US.UTF-8").deadline(Duration::from_secs(10))
    }

    async fn run(&self, what: &str, cmd: Command) -> Result<Output, Error> {
        checked(self.0.run(&cmd).await?, what)
    }
}

impl Default for MacClipboard {
    fn default() -> Self {
        Self::new()
    }
}

pub(super) fn checked(out: Output, what: &str) -> Result<Output, Error> {
    if out.success() {
        return Ok(out);
    }
    Err(Error::Tool { what: what.to_owned(), status: out.status, stderr: crate::exec::tail(&out.stderr_lossy()) })
}

#[async_trait]
impl HostClipboard for MacClipboard {
    async fn change(&self) -> Result<i64, Error> {
        let what = "ask whether the clipboard changed";
        let out = self.run(what, Self::program("/usr/bin/osascript").args(["-l", "JavaScript", "-e", CHANGE])).await?;
        out.stdout_lossy().trim().parse().map_err(|_| Error::Tool { what: what.to_owned(), status: out.status, stderr: "It gave no number.".to_owned() })
    }

    async fn read(&self) -> Result<Vec<u8>, Error> {
        Ok(self.run("read the clipboard", Self::program("/usr/bin/pbpaste")).await?.stdout)
    }

    async fn tell(&self, text: &str) {
        let _ = self.0.run(&Self::program("/usr/bin/osascript").args(TELL).arg(text)).await;
    }
}
