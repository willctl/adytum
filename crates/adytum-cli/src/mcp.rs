//! `adytum mcp <name>`: an MCP server on stdin and stdout for one desktop
//! cell, so an agent drives its screen, clipboard, files and Firefox with the
//! same rules as `adytum screen`, `adytum clipboard`, `adytum cp` and
//! `adytum browser`. Every screen action answers with a screenshot taken
//! after it, so the agent sees what it did without asking again. Nothing listens: the client starts this
//! process and talks over its pipes.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use adytum::lima::desktop::{Button, Desktop, Direction, Point, CLIPBOARD_PASTES, CLIPBOARD_SECONDS};
use adytum::CellName;
use serde_json::{json, Map, Value};
use tokio::io::AsyncBufReadExt;

use crate::commands::{desktop_of, Session};
use crate::{Context, Done, Failure};

/// The protocol versions this server speaks, newest first.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
/// How long a page gets to react before the screenshot an action returns.
const SETTLE: Duration = Duration::from_millis(500);
/// How long a handoff waits for the person to connect.
const CONNECT_WAIT: Duration = Duration::from_secs(300);

const INSTRUCTIONS: &str = "This server drives one desktop cell's 1280x800 screen. Coordinates are pixels from the top left of the screenshot. \
Every action returns a screenshot: look at it before the next action. \
While the owner views the screen, input is refused; pass shared only when the owner asked you to work alongside them. \
Never type a password, a code or a secret, and never put one on the clipboard: call handoff and let the owner do it. \
Files go in with put_file (they land in ~/Inbox; in a file dialog press ctrl+l and type the path put_file gave) and come out of ~/Downloads with list_downloads and get_file. \
Firefox in the cell runs as a normal browser; the browser_* tools reach it through the Adytum hand, an extension the owner sees at work (its toolbar button shows SI and its popup lists each action). \
Start with browser_snapshot: it lists the page's elements with refs such as e12 (f3:e12 in a frame). browser_click, browser_hover and browser_type act at the screen as a person would; \
browser_fill and browser_select set a field from inside the page; browser_eval runs JavaScript in the extension's world (sees the whole page, safe from it) or the page's own. \
Take a new snapshot after the page changes: refs from an old one go stale.";

fn tools() -> Vec<Value> {
    let shared = json!({ "type": "boolean", "description": "Drive while the owner views the screen, only when they asked you to work together." });
    let coord = |what: &str| json!({ "type": "integer", "minimum": 0, "description": what });
    let object = |props: Value, required: &[&str]| json!({ "type": "object", "properties": props, "required": required, "additionalProperties": false });
    json!([
        { "name": "screenshot", "description": "The whole screen now.", "inputSchema": object(json!({}), &[]) },
        { "name": "click", "description": "Click at a point.", "inputSchema": object(json!({
            "x": coord("pixels from the left, below 1280"), "y": coord("pixels from the top, below 800"),
            "button": { "type": "string", "enum": ["left", "middle", "right"] }, "double": { "type": "boolean" }, "shared": shared }), &["x", "y"]) },
        { "name": "move", "description": "Move the pointer, for a hover.", "inputSchema": object(json!({ "x": coord("x"), "y": coord("y"), "shared": shared }), &["x", "y"]) },
        { "name": "drag", "description": "Press the left button at one point, move to another and let go.", "inputSchema": object(json!({
            "from_x": coord("x"), "from_y": coord("y"), "to_x": coord("x"), "to_y": coord("y"), "shared": shared }), &["from_x", "from_y", "to_x", "to_y"]) },
        { "name": "scroll", "description": "Turn the wheel at a point.", "inputSchema": object(json!({
            "x": coord("x"), "y": coord("y"), "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
            "ticks": { "type": "integer", "minimum": 1, "maximum": 50 }, "shared": shared }), &["x", "y", "direction"]) },
        { "name": "key", "description": "Press keys in turn, as xdotool names them: ctrl+l, Return, Tab, shift+Tab, Escape, BackSpace, alt+Left.",
          "inputSchema": object(json!({ "keys": { "type": "array", "items": { "type": "string" }, "minItems": 1 }, "shared": shared }), &["keys"]) },
        { "name": "type", "description": "Type text into whatever has the keyboard, one key at a time. Never a secret.",
          "inputSchema": object(json!({ "text": { "type": "string" }, "shared": shared }), &["text"]) },
        { "name": "wait", "description": "Wait until the screen stops changing, such as after a page load.",
          "inputSchema": object(json!({ "timeout_seconds": { "type": "integer", "minimum": 1, "maximum": 120 } }), &[]) },
        { "name": "clipboard_set", "description": "Put plain text on the cell's clipboard for a few pastes, for long text a page takes faster by ctrl+v than by typing. Never a secret.",
          "inputSchema": object(json!({ "text": { "type": "string" }, "pastes": { "type": "integer", "minimum": 1, "maximum": 20 },
              "seconds": { "type": "integer", "minimum": 1, "maximum": 600 } }), &["text"]) },
        { "name": "put_file", "description": "Copy a file from this machine into the cell's ~/Inbox; answers its path there.",
          "inputSchema": object(json!({ "path": { "type": "string", "description": "absolute path on this machine" } }), &["path"]) },
        { "name": "list_downloads", "description": "The finished files in the cell's ~/Downloads.", "inputSchema": object(json!({}), &[]) },
        { "name": "get_file", "description": "Copy a file out of the cell's ~/Downloads to this machine.",
          "inputSchema": object(json!({ "name": { "type": "string" }, "to": { "type": "string", "description": "absolute path of a folder or file on this machine" } }), &["name", "to"]) },
        { "name": "status", "description": "Whether the owner is viewing the screen now.", "inputSchema": object(json!({}), &[]) },
        { "name": "verify", "description": "Test the cell's wall from inside and outside: its kernel, the host's files, egress, container sockets, credentials (names only) and privileges. Answers {ok, checks}, each check with pass, fail or not_applicable and what was seen; one that could not be made is a fail with checked false.",
          "inputSchema": object(json!({}), &[]) },
        { "name": "handoff", "description": "Give the screen to the owner, for a sign-in, a password, a code or a choice that is theirs: opens the view on their Mac and waits until they close it. Tell them what to do first.",
          "inputSchema": object(json!({ "timeout_minutes": { "type": "integer", "minimum": 1, "maximum": 120 } }), &[]) }
    ])
    .as_array()
    .cloned()
    .unwrap_or_default()
    .into_iter()
    .chain(browser_tools())
    .collect()
}

fn browser_tools() -> Vec<Value> {
    let object = |props: Value, required: &[&str]| json!({ "type": "object", "properties": props, "required": required, "additionalProperties": false });
    let tab = json!({ "type": "integer", "description": "a tab id from browser_tabs; the front tab when left out" });
    let element = json!({ "type": "string", "description": "a ref from the latest browser_snapshot, such as e12 or f3:e12" });
    let shared = json!({ "type": "boolean", "description": "Act while the owner views the screen, only when they asked you to work together." });
    let seconds = json!({ "type": "integer", "minimum": 1, "maximum": 300 });
    let on = |mut props: Value| {
        props["tab"] = tab.clone();
        props["shared"] = shared.clone();
        props
    };
    [
        ("tabs", "Every open tab: id, url, title, whether it is loading and in front.", json!({}), &[][..]),
        ("open", "Load a url in a tab, or in a new tab, and wait for it.", on(json!({ "url": { "type": "string" }, "new_tab": { "type": "boolean" }, "timeout_seconds": seconds })), &["url"][..]),
        ("go", "Back, forward or reload, and wait for the page.", on(json!({ "go": { "type": "string", "enum": ["back", "forward", "reload"] }, "timeout_seconds": seconds })), &["go"][..]),
        ("activate", "Bring a tab to the front.", on(json!({})), &[][..]),
        ("close", "Close a tab.", on(json!({})), &[][..]),
        ("snapshot", "The page as lines, each element that takes input with a ref: [e12] role \"name\" (state). Passwords show only filled or empty.",
            json!({ "tab": tab, "max_lines": { "type": "integer", "minimum": 10, "maximum": 5000 } }), &[][..]),
        ("text", "The page's visible text.", json!({ "tab": tab, "max_chars": { "type": "integer", "minimum": 100, "maximum": 500_000 } }), &[][..]),
        ("wait", "Wait until a CSS selector or some text is on the page, or gone from it.",
            json!({ "tab": tab, "selector": { "type": "string" }, "text": { "type": "string" }, "gone": { "type": "boolean" }, "timeout_seconds": seconds }), &[][..]),
        ("click", "Click an element at its place on the screen, as a person would; dom: true clicks it from inside the page instead. Answers a screenshot.",
            on(json!({ "ref": element, "button": { "type": "string", "enum": ["left", "middle", "right"] }, "count": { "type": "integer", "minimum": 1, "maximum": 3 }, "dom": { "type": "boolean" } })), &["ref"][..]),
        ("hover", "Move the pointer onto an element. Answers a screenshot.", on(json!({ "ref": element })), &["ref"][..]),
        ("type", "Click into a field and type, key by key, as a person would; submit presses Return after. Never a secret. Answers a screenshot.",
            on(json!({ "ref": element, "text": { "type": "string" }, "submit": { "type": "boolean" } })), &["ref", "text"][..]),
        ("fill", "Set a field's value from inside the page, firing input and change. Never a secret.", on(json!({ "ref": element, "value": { "type": "string" } })), &["ref", "value"][..]),
        ("select", "Choose an option in a list by its value or its text.", on(json!({ "ref": element, "value": { "type": "string" } })), &["ref", "value"][..]),
        ("focus", "Give an element the keyboard.", on(json!({ "ref": element })), &["ref"][..]),
        ("scroll", "Scroll an element into view, or the page by dy pixels.", on(json!({ "ref": element, "dy": { "type": "integer" } })), &[][..]),
        ("eval", "Run JavaScript as the body of an async function and answer its value as JSON. world extension (the default) sees the whole page and is safe from it; world page runs among the page's own scripts, where a page's policy may forbid it.",
            on(json!({ "code": { "type": "string" }, "world": { "type": "string", "enum": ["extension", "page"] }, "frame": { "type": "integer" } })), &["code"][..]),
        ("screenshot", "The tab as an image, brought to the front first.", on(json!({})), &[][..]),
        ("log", "What the hand has done, newest last, as the owner sees it in its popup.", json!({}), &[][..]),
    ]
    .into_iter()
    .map(|(action, description, props, required)| json!({ "name": format!("browser_{action}"), "description": description, "inputSchema": object(props, required) }))
    .collect()
}

/// Standard base64 with padding, for the screenshots.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(char::from(ABC[((n >> shift) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

struct Call<'a>(&'a Map<String, Value>);

impl Call<'_> {
    fn number(&self, key: &str) -> Result<u32, String> {
        self.0.get(key).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).ok_or_else(|| format!("{key} must be a whole number"))
    }

    fn number_or(&self, key: &str, default: u32) -> Result<u32, String> {
        if self.0.contains_key(key) {
            self.number(key)
        } else {
            Ok(default)
        }
    }

    fn text(&self, key: &str) -> Result<&str, String> {
        self.0.get(key).and_then(Value::as_str).ok_or_else(|| format!("{key} must be text"))
    }

    fn flag(&self, key: &str) -> bool {
        self.0.get(key).and_then(Value::as_bool).unwrap_or(false)
    }

    fn point(&self, x: &str, y: &str) -> Result<Point, String> {
        Point::new(self.number(x)?, self.number(y)?).map_err(|e| e.to_string())
    }
}

fn said(e: &adytum::Error) -> String {
    format!("{e} {}", e.fix())
}

struct Server {
    desktop: Desktop,
    session: Session,
    name: CellName,
}

impl Server {
    async fn shot(&self, text: String) -> Value {
        match self.desktop.shot().await {
            Ok(png) => json!({ "content": [{ "type": "text", "text": text }, { "type": "image", "data": base64(&png), "mimeType": "image/png" }] }),
            Err(e) => json!({ "content": [{ "type": "text", "text": format!("{text} The screenshot failed: {}", said(&e)) }] }),
        }
    }

    async fn after(&self, done: Result<(), adytum::Error>, text: String) -> Result<Value, String> {
        done.map_err(|e| said(&e))?;
        tokio::time::sleep(SETTLE).await;
        Ok(self.shot(text).await)
    }

    async fn call(&self, tool: &str, args: &Map<String, Value>) -> Result<Value, String> {
        let a = Call(args);
        let shared = a.flag("shared");
        let d = &self.desktop;
        match tool {
            "screenshot" => Ok(self.shot("The screen now.".to_owned()).await),
            "click" => {
                let button: Button = args.get("button").and_then(Value::as_str).unwrap_or("left").parse().map_err(|e: adytum::Error| e.to_string())?;
                let at = a.point("x", "y")?;
                self.after(d.click(at, button, if a.flag("double") { 2 } else { 1 }, shared).await, format!("Clicked {},{}.", at.x, at.y)).await
            }
            "move" => {
                let at = a.point("x", "y")?;
                self.after(d.move_to(at, shared).await, format!("Moved to {},{}.", at.x, at.y)).await
            }
            "drag" => {
                let (from, to) = (a.point("from_x", "from_y")?, a.point("to_x", "to_y")?);
                self.after(d.drag(from, to, shared).await, "Dragged.".to_owned()).await
            }
            "scroll" => {
                let direction: Direction = a.text("direction")?.parse().map_err(|e: adytum::Error| e.to_string())?;
                let ticks = u8::try_from(a.number_or("ticks", 5)?).map_err(|_| "ticks must be below 256".to_owned())?;
                self.after(d.scroll(a.point("x", "y")?, direction, ticks, shared).await, format!("Scrolled {ticks}.")).await
            }
            "key" => {
                let keys: Vec<String> = args.get("keys").and_then(Value::as_array).map(|k| k.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
                self.after(d.key(&keys, shared).await, format!("Pressed {}.", keys.join(" "))).await
            }
            "type" => {
                let text = a.text("text")?;
                self.after(d.type_text(text, shared).await, format!("Typed {} characters.", text.chars().count())).await
            }
            "wait" => {
                let timeout = Duration::from_secs(u64::from(a.number_or("timeout_seconds", 10)?));
                let settled = d.wait(Duration::from_secs(1), timeout).await.map_err(|e| said(&e))?;
                Ok(self.shot(if settled { "The screen is still.".to_owned() } else { format!("Still changing after {} s.", timeout.as_secs()) }).await)
            }
            "clipboard_set" => {
                let text = a.text("text")?.as_bytes().to_vec();
                let (pastes, seconds) = (a.number_or("pastes", CLIPBOARD_PASTES)?, a.number_or("seconds", CLIPBOARD_SECONDS)?);
                let desktop = d.clone();
                tokio::spawn(async move {
                    let _ = desktop.serve_clipboard(text, pastes, seconds).await;
                });
                // Give xclip a moment to take the clipboard before the agent pastes.
                tokio::time::sleep(Duration::from_millis(700)).await;
                Ok(json!({ "content": [{ "type": "text", "text": format!("The clipboard holds the text for {pastes} paste(s) or {seconds} s. Paste with ctrl+v.") }] }))
            }
            "put_file" => {
                let path = PathBuf::from(a.text("path")?);
                if !path.is_absolute() {
                    return Err("path must be absolute".to_owned());
                }
                let guest = d.put_file(&path).await.map_err(|e| said(&e))?;
                Ok(json!({ "content": [{ "type": "text", "text": format!("In the cell at {guest}. In a file dialog, press ctrl+l and type that path.") }] }))
            }
            "list_downloads" => {
                let files = d.downloads().await.map_err(|e| said(&e))?;
                Ok(json!({ "content": [{ "type": "text", "text": serde_json::to_string(&files).unwrap_or_default() }] }))
            }
            "get_file" => {
                let name = a.text("name")?;
                let to = Path::new(a.text("to")?);
                if !to.is_absolute() {
                    return Err("to must be an absolute path".to_owned());
                }
                let target = if to.is_dir() { to.join(name) } else { to.to_path_buf() };
                d.take_download(name, &target).await.map_err(|e| said(&e))?;
                Ok(json!({ "content": [{ "type": "text", "text": format!("Saved {}.", target.display()) }] }))
            }
            "status" => {
                let viewers = d.viewers().await.map_err(|e| said(&e))?;
                let text = if viewers == 0 { "No one is viewing the screen." } else { "The owner is viewing the screen: input is refused unless shared." };
                Ok(json!({ "content": [{ "type": "text", "text": text }] }))
            }
            "verify" => {
                let found = self.session.cells.verify(&self.name).await.map_err(|e| said(&e))?;
                Ok(json!({ "content": [{ "type": "text", "text": serde_json::to_string(&found).unwrap_or_default() }], "isError": !found.ok }))
            }
            browser if browser.starts_with("browser_") => self.browser(&browser["browser_".len()..], args).await,
            "handoff" => self.handoff(Duration::from_secs(60 * u64::from(a.number_or("timeout_minutes", 30)?))).await,
            other => Err(format!("There is no tool named {other}.")),
        }
    }

    async fn browser(&self, action: &str, args: &Map<String, Value>) -> Result<Value, String> {
        let shared = Call(args).flag("shared");
        let mut args = Value::Object(args.clone());
        if let Some(map) = args.as_object_mut() {
            map.remove("shared");
        }
        let timeout = Duration::from_secs(args["timeout_seconds"].as_u64().unwrap_or(30).clamp(1, 300));
        let result = self.desktop.browser(action, &args, timeout, shared).await.map_err(|e| said(&e))?;
        match action {
            "click" | "hover" | "type" => {
                tokio::time::sleep(SETTLE).await;
                Ok(self.shot(result.to_string()).await)
            }
            "screenshot" => {
                let data = result["png"].as_str().and_then(|u| u.strip_prefix("data:image/png;base64,")).unwrap_or_default().to_owned();
                let about = json!({ "tab": result["tab"], "url": result["url"], "title": result["title"] });
                Ok(json!({ "content": [{ "type": "text", "text": about.to_string() }, { "type": "image", "data": data, "mimeType": "image/png" }] }))
            }
            "snapshot" => {
                let head = format!("{} {}", result["url"].as_str().unwrap_or_default(), result["title"].as_str().unwrap_or_default());
                let lines: Vec<&str> = result["lines"].as_array().map(|l| l.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                Ok(json!({ "content": [{ "type": "text", "text": format!("tab {} {head}\n{}", result["tab"], lines.join("\n")) }] }))
            }
            _ => Ok(json!({ "content": [{ "type": "text", "text": result.to_string() }] })),
        }
    }

    /// Opens the view on the owner's Mac, waits until they connect and then
    /// close it, and closes the view. The password never reaches the agent.
    async fn handoff(&self, timeout: Duration) -> Result<Value, String> {
        let driver = self.session.cells.driver_of(&self.name).map_err(|e| said(&e))?;
        let view = adytum::lima::View::open(driver, self.name.clone()).await.map_err(|e| said(&e))?;
        let outcome = self.hold(&view, timeout).await;
        let closed = view.close().await;
        let text = outcome?;
        closed.map_err(|e| said(&e))?;
        Ok(self.shot(text).await)
    }

    async fn hold(&self, view: &adytum::lima::View, timeout: Duration) -> Result<String, String> {
        view.show().await.map_err(|e| said(&e))?;
        let started = Instant::now();
        loop {
            if self.desktop.viewers().await.map_err(|e| said(&e))? > 0 {
                break;
            }
            if started.elapsed() > CONNECT_WAIT {
                return Ok("The owner did not connect within 5 minutes; the view is closed.".to_owned());
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if self.desktop.viewers().await.map_err(|e| said(&e))? == 0 {
                return Ok(format!("The owner closed the view after {} s. The screen is yours again.", started.elapsed().as_secs()));
            }
            if started.elapsed() > timeout {
                return Ok(format!("The owner was still viewing after {} min; the view is closed.", timeout.as_secs() / 60));
            }
        }
    }

    async fn answer(&self, request: &Value) -> Option<Value> {
        let id = request.get("id").cloned()?;
        let method = request.get("method").and_then(Value::as_str).unwrap_or_default();
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(VERSIONS[0]);
                let version = VERSIONS.iter().find(|v| **v == asked).copied().unwrap_or(VERSIONS[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "adytum", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" => json!({}),
            "tools/list" => json!({ "tools": tools() }),
            "tools/call" => {
                let tool = params.get("name").and_then(Value::as_str).unwrap_or_default();
                let empty = Map::new();
                let args = params.get("arguments").and_then(Value::as_object).unwrap_or(&empty);
                match self.call(tool, args).await {
                    Ok(value) => value,
                    Err(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": true }),
                }
            }
            other => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("no method {other}") } })),
        };
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }
}

pub(crate) async fn serve(ctx: &Context, name: &str, err: &mut dyn Write) -> Result<Done, Failure> {
    let name = name.parse::<CellName>()?;
    let input = ctx.input.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    let Some(input) = input else {
        return Err(Failure::from(crate::args::Usage {
            message: "`adytum mcp` speaks MCP on stdin and stdout.".to_owned(),
            fix: "Start it from an MCP client: the command is adytum, the arguments mcp <name>.".to_owned(),
        }));
    };
    let session = Session::open(ctx, err).await?;
    let desktop = desktop_of(&session, &name).await?;
    let server = Server { desktop, session, name };
    let mut lines = tokio::io::BufReader::new(input).lines();
    let mut stdout = std::io::stdout();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(request) => server.answer(&request).await,
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } })),
        };
        if let Some(reply) = reply {
            let mut text = reply.to_string();
            text.push('\n');
            if stdout.write_all(text.as_bytes()).and_then(|()| stdout.flush()).is_err() {
                break;
            }
        }
    }
    Ok(Done { json: Value::Null, text: String::new(), exit: 0 })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use adytum::testing::{ok, FakeDriver};
    use adytum::Driver as _;
    use serde_json::{json, Value};

    use super::{base64, Server};
    use crate::commands::{desktop_of, Session};
    use crate::Context;

    #[tokio::test]
    async fn verify_is_a_tool_whose_failure_is_an_error_to_the_agent() -> Result<(), Box<dyn std::error::Error>> {
        let home = std::env::temp_dir().join(format!("adytum-mcp-verify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let driver = Arc::new(FakeDriver::new());
        let ctx = Context { drivers: driver.clone(), home: home.clone(), input: std::sync::Mutex::new(None) };
        let mut err = Vec::new();
        for line in ["create adytum-test-d --desktop", "start adytum-test-d"] {
            let tokens: Vec<String> = line.split(' ').map(str::to_owned).collect();
            assert_eq!(crate::run(&tokens, &ctx, &mut Vec::new(), &mut err).await, 0);
        }
        driver.on_exec(|_| ok(""));
        let name: adytum::CellName = "adytum-test-d".parse()?;
        let Ok(session) = Session::open(&ctx, &mut err).await else { return Err("no session".into()) };
        let Ok(desktop) = desktop_of(&session, &name).await else { return Err("no desktop".into()) };
        let server = Server { desktop, session, name: name.clone() };
        let ask = json!({ "id": 1, "method": "tools/call", "params": { "name": "verify" } });
        let reply = server.answer(&ask).await.ok_or("no reply")?;
        assert_eq!(reply["result"]["isError"], true);
        let found: Value = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().ok_or("no text")?)?;
        assert_eq!((found["ok"].as_bool(), found["name"].as_str()), (Some(false), Some("adytum-test-d")));
        driver.stop(&name).await?;
        let reply = server.answer(&ask).await.ok_or("no reply")?;
        assert_eq!(reply["result"]["isError"], true);
        assert!(reply["result"]["content"][0]["text"].as_str().is_some_and(|t| t.contains("is not running")), "{reply}");
        let listed = server.answer(&json!({ "id": 2, "method": "tools/list" })).await.ok_or("no reply")?;
        assert!(listed["result"]["tools"].as_array().is_some_and(|all| all.iter().any(|t| t["name"] == "verify")));
        // Windows deletes no folder with a file open in it: the ledger is the server's.
        drop(server);
        std::fs::remove_dir_all(&home)?;
        Ok(())
    }

    #[test]
    fn base64_matches_the_standard() {
        for (input, want) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(input.as_bytes()), want);
        }
    }
}
