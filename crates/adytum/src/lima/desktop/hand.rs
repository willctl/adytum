//! The Adytum hand: a Firefox extension, force-installed in a desktop cell's
//! Firefox, that lets an agent read and act on any page: tabs, navigation,
//! a snapshot of the page with refs for its elements, fills, scripts in the
//! page's own world or the extension's, and screenshots of a tab. Firefox
//! stays a normal browser, with no Marionette and no remote debugging port.
//!
//! The extension talks to a native messaging host, which serves a Unix
//! socket in a folder only the cell's user can open; `adytum browser` and
//! `adytum mcp` reach it through `adytum exec`, so nothing listens anywhere.
//! A click or typing goes through the screen by default: the hand says where
//! the element is, and `xdotool` clicks and types there, so the page sees a
//! person's input.
//!
//! The owner sees the work: the extension's toolbar button shows SI while an
//! agent acts, and its popup lists every action, never a typed value.

use std::fmt::Write as _;
use std::time::Duration;

use serde_json::{json, Value};

use super::{strings, Button, Desktop, Point};
use crate::{Error, ExecOpts, Refusal, RefusalCode};

/// The extension's id, as Firefox and the native host know it.
pub const EXTENSION_ID: &str = "hand@adytum";
/// Where the hand's files live in the guest.
const HOME: &str = "/usr/local/lib/adytum/hand";
/// What `adytum exec` runs to reach the host.
const HOST: &str = "/usr/local/lib/adytum/hand/host.py";
/// Ends each file in the setup script; no file may contain it.
const END: &str = "ADYTUM_HAND_FILE_END";

const FILES: [(&str, &str); 6] = [
    ("extension/manifest.json", include_str!("hand/manifest.json")),
    ("extension/background.js", include_str!("hand/background.js")),
    ("extension/page.js", include_str!("hand/page.js")),
    ("extension/popup.html", include_str!("hand/popup.html")),
    ("extension/popup.js", include_str!("hand/popup.js")),
    ("host.py", include_str!("hand/host.py")),
];

/// Actions that only read: they run while the owner views the screen.
const READS: [&str; 5] = ["tabs", "snapshot", "text", "wait", "log"];

/// The root script that installs the hand: its files, the extension packed
/// as an .xpi with a version newer than the last, the native messaging
/// manifest, Firefox's policy that force-installs it, and the preference
/// that lets Firefox Developer Edition load an extension Mozilla has not
/// signed. Release Firefox loads only signed extensions, so the hand needs
/// Developer Edition.
pub(super) fn setup_script() -> String {
    let mut s = String::from("set -eu\n");
    s.push_str(
        "dir=''\nfor d in /usr/lib/firefox-devedition /opt/firefox-devedition; do [ -d \"$d\" ] && dir=\"$d\"; done\n\
         if [ -z \"$dir\" ]; then echo 'The Adytum hand needs Firefox Developer Edition (firefox-devedition from Mozilla'\"'\"'s APT repository): release Firefox loads only extensions Mozilla signed. docs/recipes/firefox.sh installs it.' >&2; exit 3; fi\n",
    );
    let _ = writeln!(s, "install -d -m 0755 {HOME}/extension");
    for (path, body) in FILES {
        let _ = write!(s, "cat > {HOME}/{path} <<'{END}'\n{body}");
        if !body.ends_with('\n') {
            s.push('\n');
        }
        let _ = writeln!(s, "{END}");
    }
    let _ = write!(
        s,
        "chmod 0755 {HOME}/host.py\n\
         stamp=$(date +%s)\n\
         sed -i \"s/\\\"version\\\": \\\"0.0.0\\\"/\\\"version\\\": \\\"1.0.$stamp\\\"/\" {HOME}/extension/manifest.json\n\
         rm -f {HOME}/hand-*.xpi\n\
         python3 - \"{HOME}/extension\" \"{HOME}/hand-$stamp.xpi\" <<'{END}'\n\
         import os, sys, zipfile\n\
         src, dst = sys.argv[1], sys.argv[2]\n\
         with zipfile.ZipFile(dst, 'w', zipfile.ZIP_DEFLATED) as z:\n\
         \x20   for name in sorted(os.listdir(src)):\n\
         \x20       z.write(os.path.join(src, name), name)\n\
         {END}\n\
         chmod 0644 {HOME}/hand-$stamp.xpi\n\
         install -d -m 0755 /usr/lib/mozilla/native-messaging-hosts\n\
         printf '%s\\n' '{{\"name\": \"adytum_browser\", \"description\": \"The Adytum hand: this cell'\"'\"'s agents in its browser\", \"path\": \"{HOST}\", \"type\": \"stdio\", \"allowed_extensions\": [\"{EXTENSION_ID}\"]}}' > /usr/lib/mozilla/native-messaging-hosts/adytum_browser.json\n\
         install -d -m 0755 \"$dir/browser/defaults/preferences\"\n\
         printf '%s\\n' 'pref(\"xpinstall.signatures.required\", false);' > \"$dir/browser/defaults/preferences/adytum-hand.js\"\n\
         install -d -m 0755 /etc/firefox/policies\n\
         python3 - \"{HOME}/hand-$stamp.xpi\" <<'{END}'\n\
         import json, sys\n\
         path = '/etc/firefox/policies/policies.json'\n\
         try:\n\
         \x20   data = json.load(open(path))\n\
         except (FileNotFoundError, ValueError):\n\
         \x20   data = {{}}\n\
         settings = data.setdefault('policies', {{}}).setdefault('ExtensionSettings', {{}})\n\
         settings['{EXTENSION_ID}'] = {{'installation_mode': 'force_installed', 'install_url': 'file://' + sys.argv[1]}}\n\
         with open(path, 'w') as f:\n\
         \x20   json.dump(data, f, indent=2)\n\
         {END}\n\
         chmod 0644 /etc/firefox/policies/policies.json\n"
    );
    s
}

impl Desktop {
    /// Installs or updates the hand. Firefox picks it up when it next starts.
    pub async fn hand_setup(&self) -> Result<(), Error> {
        let opts = ExecOpts { stdin: Some(setup_script().into_bytes()), deadline: Some(Duration::from_secs(120)), ..ExecOpts::root() };
        let out = self.driver.exec(&self.name, &strings(["sh", "-eu", "-s"]), opts).await?;
        if out.success() {
            return Ok(());
        }
        let stderr = crate::exec::tail(&out.stderr_lossy());
        if out.status == Some(3) {
            return Err(Error::Unsupported { what: stderr });
        }
        Err(Error::Tool { what: "set up the Adytum hand".to_owned(), status: out.status, stderr })
    }

    /// Asks the hand to do `action` with `args` and gives back its answer.
    /// Anything but a read is refused while the owner views the screen,
    /// unless `shared`.
    pub async fn hand(&self, action: &str, args: Value, timeout: Duration, shared: bool) -> Result<Value, Error> {
        if !READS.contains(&action) {
            self.take_the_wheel(shared).await?;
        }
        let request = json!({ "action": action, "args": args, "timeout": timeout.as_secs().max(1) });
        let out = self.as_user("ask the browser", strings(["python3", HOST, "call"]), Some(request.to_string().into_bytes()), timeout + Duration::from_secs(20)).await?;
        if !out.success() {
            let stderr = out.stderr_lossy();
            if stderr.contains("No such file") {
                return Err(Error::Unsupported {
                    what: format!(
                        "the Adytum hand in {}, which does not have it yet; run docs/recipes/firefox.sh on it, or `adytum browser {} setup` and restart Firefox",
                        self.name, self.name
                    ),
                });
            }
            return Err(Error::Tool { what: "ask the browser".to_owned(), status: out.status, stderr: crate::exec::tail(&stderr) });
        }
        let answer: Value = serde_json::from_slice(&out.stdout).map_err(|e| Error::Tool {
            what: "read the browser's answer".to_owned(),
            status: out.status,
            stderr: format!("{e}: {}", crate::exec::tail(&out.stdout_lossy())),
        })?;
        if answer["ok"] == json!(true) {
            return Ok(answer["result"].clone());
        }
        let said = answer["error"].as_str().unwrap_or("no reason given").to_owned();
        if answer["code"] == json!("no_browser") {
            return Err(Refusal::new(
                RefusalCode::NoBrowser,
                format!("No Firefox with the Adytum hand is running in {}.", self.name),
                "Start it with docs/recipes/firefox.sh (CELL=<name>), which installs the hand and starts Firefox.",
            )
            .into());
        }
        Err(Error::Tool { what: format!("the browser's {action}"), status: None, stderr: said })
    }

    /// Where an element is on the screen, with its tab in front.
    async fn hand_point(&self, target: &Value, shared: bool) -> Result<Point, Error> {
        let at = self.hand("point", target.clone(), Duration::from_secs(15), shared).await?;
        let coord = |key: &str| at[key].as_i64().and_then(|n| u32::try_from(n).ok());
        match (coord("x"), coord("y")) {
            (Some(x), Some(y)) => Point::new(x, y),
            _ => Err(Error::Tool { what: "find the element on the screen".to_owned(), status: None, stderr: format!("it is off the screen: {at}") }),
        }
    }

    /// Clicks an element as a person would, at its place on the screen.
    pub async fn hand_click(&self, target: &Value, button: Button, count: u8, shared: bool) -> Result<Point, Error> {
        let at = self.hand_point(target, shared).await?;
        self.click(at, button, count, shared).await?;
        Ok(at)
    }

    /// Moves the pointer onto an element, for a hover.
    pub async fn hand_hover(&self, target: &Value, shared: bool) -> Result<Point, Error> {
        let at = self.hand_point(target, shared).await?;
        self.move_to(at, shared).await?;
        Ok(at)
    }

    /// Clicks into a field and types, as a person would; the text goes in
    /// on stdin, never as an argument.
    pub async fn hand_type(&self, target: &Value, text: &str, shared: bool) -> Result<Point, Error> {
        let at = self.hand_click(target, Button::Left, 1, shared).await?;
        self.type_text(text, shared).await?;
        Ok(at)
    }

    /// One browser action, as `adytum browser` and `adytum mcp` name them:
    /// click, hover and type act at the screen (click with `"dom": true`
    /// clicks inside the page instead); every other action goes to the hand.
    pub async fn browser(&self, action: &str, args: &Value, timeout: Duration, shared: bool) -> Result<Value, Error> {
        let at = |p: Point| json!([p.x, p.y]);
        match action {
            "click" if args["dom"] != json!(true) => {
                let button: Button = args["button"].as_str().unwrap_or("left").parse()?;
                let count = args["count"].as_u64().and_then(|n| u8::try_from(n).ok()).unwrap_or(1).clamp(1, 3);
                let p = self.hand_click(args, button, count, shared).await?;
                Ok(json!({ "clicked": args["ref"], "at": at(p) }))
            }
            "hover" => {
                let p = self.hand_hover(args, shared).await?;
                Ok(json!({ "hovered": args["ref"], "at": at(p) }))
            }
            "type" => {
                let text = args["text"].as_str().ok_or(Error::Invalid { what: "type", rule: "it needs text, and a ref to type into" })?;
                let p = self.hand_type(args, text, shared).await?;
                if args["submit"] == json!(true) {
                    self.key(&["Return".to_owned()], shared).await?;
                }
                Ok(json!({ "typed": text.chars().count(), "into": args["ref"], "at": at(p) }))
            }
            _ => self.hand(action, args.clone(), timeout, shared).await,
        }
    }
}

/// The PNG in a screenshot the hand took: it answers a data URL.
pub fn png_of(result: &Value) -> Result<Vec<u8>, Error> {
    let bad = || Error::Tool { what: "read the browser's screenshot".to_owned(), status: None, stderr: "it is not a PNG data URL".to_owned() };
    let data = result["png"].as_str().and_then(|u| u.strip_prefix("data:image/png;base64,")).ok_or_else(bad)?;
    let mut out = Vec::with_capacity(data.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in data.bytes().filter(|c| *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(bad()),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_file_of_the_hand_holds_the_end_marker_of_the_setup_script() {
        for (path, body) in FILES {
            assert!(!body.contains(END), "{path}");
        }
        let script = setup_script();
        assert!(script.contains("force_installed") && script.contains("adytum_browser.json"));
    }

    #[test]
    fn a_screenshot_data_url_decodes() {
        assert_eq!(png_of(&json!({ "png": "data:image/png;base64,Zm9vYmE=" })).unwrap(), b"fooba");
        assert_eq!(png_of(&json!({ "png": "data:image/png;base64,Zm9vYmFy" })).unwrap(), b"foobar");
        assert!(png_of(&json!({ "png": "nope" })).is_err());
    }

    #[test]
    fn the_extension_and_the_host_agree_on_names() {
        let manifest: Value = serde_json::from_str(FILES[0].1).unwrap();
        assert_eq!(manifest["browser_specific_settings"]["gecko"]["id"], EXTENSION_ID);
        assert_eq!(manifest["version"], "0.0.0", "setup stamps the version");
        assert!(FILES[1].1.contains("const HOST = \"adytum_browser\";"));
        let permissions: Vec<&str> = manifest["permissions"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(!permissions.contains(&"cookies"), "the hand never reads cookies: they are sign-ins");
    }
}
