use std::fmt;

#[derive(Debug, PartialEq, Eq)]
pub struct Usage {
    pub message: String,
    pub fix: String,
}

impl Usage {
    fn new(message: impl Into<String>, fix: impl Into<String>) -> Usage {
        Usage { message: message.into(), fix: fix.into() }
    }
}

impl fmt::Display for Usage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.message, self.fix)
    }
}

#[derive(Debug, PartialEq, Eq, Default)]
pub struct CreateArgs {
    pub name: String,
    /// `lima` unless given.
    pub kind: Option<String>,
    pub parent: Option<String>,
    /// `gvisor` unless given.
    pub runtime: Option<String>,
    pub sealed: bool,
    pub containers: bool,
    pub nested_virtualization: bool,
    pub desktop: bool,
    pub bubblewrap: bool,
    pub microsandbox: bool,
    pub firecracker: bool,
    pub wall: Option<String>,
    pub network: Option<String>,
    pub cpus: Option<u8>,
    pub memory_mib: Option<u32>,
    /// Lima cells only; Adytum's default unless given.
    pub disk_gib: Option<u32>,
    pub image: Option<String>,
    /// `(host, guest)`
    pub ports: Vec<(u16, u16)>,
}

/// What `adytum screen <name> <action>` does.
#[derive(Debug, PartialEq, Eq)]
pub enum ScreenAction {
    /// A file path, or `-` for stdout.
    Shot(String),
    Click {
        x: u32,
        y: u32,
        button: String,
        double: bool,
    },
    Move {
        x: u32,
        y: u32,
    },
    Drag {
        from: (u32, u32),
        to: (u32, u32),
    },
    Scroll {
        x: u32,
        y: u32,
        direction: String,
        ticks: u8,
    },
    Key(Vec<String>),
    /// The text comes on stdin.
    Type,
    Wait {
        timeout_s: u32,
    },
    Status,
    Setup,
}

/// What `adytum clipboard <name> <action>` does.
#[derive(Debug, PartialEq, Eq)]
pub enum ClipboardAction {
    /// The text comes on stdin.
    Set {
        pastes: u32,
        seconds: u32,
    },
    Get,
    Clear,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Create(CreateArgs),
    Start(String),
    Stop(String),
    Rm(String),
    Clone {
        from: String,
        to: String,
        wall: Option<String>,
        ports: Vec<(u16, u16)>,
    },
    Doctor,
    Verify(String),
    Exec {
        name: String,
        argv: Vec<String>,
        root: bool,
        detach: bool,
        /// Seconds from the start; then the cell is stopped.
        limit_s: Option<u32>,
    },
    View {
        name: String,
        open: bool,
    },
    /// `adytum egress <name> --allow host:port...`: the sealed cell's one
    /// way out, until interrupted.
    Egress {
        name: String,
        allow: Vec<String>,
        allow_model_api: bool,
        proxy_port: Option<u16>,
    },
    App {
        name: String,
        label: Option<String>,
    },
    Screen {
        name: String,
        action: ScreenAction,
        shared: bool,
    },
    Clipboard {
        name: String,
        action: ClipboardAction,
    },
    /// `adytum browser <name> <action> [json]`: the action, its arguments as
    /// JSON (from stdin when not given, so a typed value stays out of the
    /// process list), and how long to wait for the browser.
    Browser {
        name: String,
        action: String,
        args: Option<String>,
        shared: bool,
        timeout_s: u32,
    },
    Mcp(String),
    Cp {
        src: String,
        dst: String,
        owner: Option<String>,
    },
    Ls,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Parsed {
    pub json: bool,
    pub command: Command,
}

pub const USAGE: &str = "\
adytum: cells on this machine

Usage:
  adytum create <name> [--sealed] [--wall wall_x] [--network net-x]
                       [--cpus N] [--memory MiB] [--disk GiB]
                       [--image ubuntu-24.04] [--port host:guest]...
                       [--containers] [--nested-virtualization] [--desktop]
                       [--bubblewrap] [--microsandbox] [--firecracker]
                                         (a Lima VM; --containers lets it hold
                                          container cells, --bubblewrap,
                                          --microsandbox and --firecracker (both
                                          with --nested-virtualization) those
                                          cells,
                                          --desktop gives it a display at
                                          DISPLAY=:99)
  adytum create <name> --kind microsandbox --image <ref>@sha256:<digest>
                       [--parent <cell>] [--sealed] [--cpus N] [--memory MiB]
                                         (a microVM through msb here, or in
                                          <cell>; an open one reaches the
                                          public internet only)
  adytum create <name> --kind firecracker --parent <cell> [--sealed]
                       [--cpus N] [--memory MiB] [--disk GiB]
                                         (a Firecracker microVM under its
                                          jailer in <cell>, a Lima cell made
                                          with --firecracker; an open one
                                          reaches the internet only)
  adytum create <name> --kind bubblewrap [--parent <cell>]
                                         (a folder whose commands run in
                                          bubblewrap namespaces: no network,
                                          writes only in its folder; on Linux,
                                          or in a Lima cell made with
                                          --bubblewrap)
  adytum create <name> --kind wsl [--sealed] [--image ubuntu-24.04]
                                         (a WSL 2 distro of its own, on
                                          Windows; an open one reaches the
                                          internet, not this machine or the
                                          LAN, behind a guard root in any
                                          WSL distro can lift)
  adytum create <name> --kind container --image <ref>@sha256:<digest>
                       [--parent <cell>] [--sealed] [--cpus N] [--memory MiB]
                       [--runtime gvisor|runc] [--network net-x]
                                         (a container, in <cell> or through
                                          docker here, under gVisor unless
                                          an open one asks for runc; in a
                                          cell it keeps the cell's wall and
                                          size, and is sealed if the cell is)
                                         (--network: cells behind one wall with one
                                          network name share a LAN; Lima cells
                                          on this machine, containers in one
                                          Lima cell)
  adytum start <name>
  adytum stop <name>
  adytum rm <name>
  adytum clone <from> <to> [--wall wall_x] [--port host:guest]...
                                         (<from> must be stopped; the copy
                                          keeps its wall unless you give one)
  adytum exec [--root] [--detach] [--timeout S] <name> -- <command> [args...]
                                         (stdin that is not a terminal goes to
                                          the command; exits with its code;
                                          --detach starts it as a systemd unit
                                          in a Lima cell and returns;
                                          --timeout stops the cell, and all
                                          that runs in it, if the command is
                                          still running after S seconds; with
                                          --detach it ends that unit alone)
  adytum cp [--owner user] <source> <destination>
                                         (one side is <name>:<path>; an absolute
                                          path, or one under the cell's home in
                                          a Lima cell, such as Downloads/a.pdf;
                                          <file> <name>: puts it in ~/Inbox;
                                          --owner writes a copy into a cell
                                          as that guest user, such as root)
  adytum view <name> [--open]            (a desktop cell's screen on this machine's
                                          127.0.0.1 with a password for this view;
                                          until Ctrl-C; --open starts the cell
                                          if it is stopped, opens Screen Sharing
                                          signed in, takes pastes from this Mac's
                                          clipboard, and ends when its window is
                                          closed)
  adytum app <name> [--label TEXT]       (makes a Mac app in ~/Applications that
                                          does `adytum view <name> --open`)
  adytum egress <name> [--allow host:port]... [--proxy-port N]
                                         (a sealed container, microsandbox or
                                          Firecracker cell reaches the hosts
                                          named, through a proxy on its own
                                          127.0.0.1, port 3128, until Ctrl-C;
                                          this machine connects, and writes what
                                          it refused under ADYTUM_HOME/egress;
                                          a model provider's API needs
                                          --allow-model-api too)
  adytum screen <name> shot <file.png|->
  adytum screen <name> click X Y [--button left|middle|right] [--double]
  adytum screen <name> move X Y
  adytum screen <name> drag X1 Y1 X2 Y2
  adytum screen <name> scroll X Y up|down|left|right [ticks]
  adytum screen <name> key <chord>...     (xdotool names: ctrl+l, Return, Tab)
  adytum screen <name> type              (types stdin, one key at a time)
  adytum screen <name> wait [--timeout S] (until the screen stops changing)
  adytum screen <name> status            (whether a person is viewing it)
  adytum screen <name> setup             (adds the window manager and screen
                                          tools to a desktop made before them)
                                         (a desktop cell's 1280x800 screen; input
                                          is refused while a person views it,
                                          unless --shared)
  adytum clipboard <name> set [--pastes N] [--seconds S]
                                         (serves stdin for N pastes (3) or S
                                          seconds (60), then empties it)
  adytum clipboard <name> get|clear
  adytum browser <name> setup            (installs the Adytum hand, the extension
                                          that drives Firefox; it loads when
                                          Firefox next starts)
  adytum browser <name> <action> [json] [--timeout S] [--shared]
                                         (asks the hand in the cell's Firefox,
                                          which runs as a normal browser:
                                          tabs, open, go, activate, close,
                                          snapshot, text, wait, eval,
                                          screenshot, fill, select, focus,
                                          scroll, log; click, hover and type
                                          act at the screen, as a person
                                          would. The arguments are a JSON
                                          object, such as '{\"ref\":\"e12\"}',
                                          read from stdin when not given)
  adytum mcp <name>                      (an MCP server on stdin and stdout for
                                          the desktop cell <name>)
  adytum ls                              (cells inside a cell are indented under it)
  adytum verify <name>                   (tests a running cell's wall from inside
                                          and outside and says what it saw: its
                                          kernel, this machine's files, egress,
                                          container sockets, credentials,
                                          privileges; exit 1 unless every check
                                          that applies was made and passed)
  adytum doctor                          (what is wrong with the setup; exit 1 on a failure)
  adytum --version

Every command takes --json: one JSON object on stdout, and errors as
{\"error\": {\"code\", \"message\", \"fix\"}}.
Exit codes: 0 done, 1 refused or failed, 2 usage error; exec exits with the
command's own code.
Cells are named adytum-<lowercase letters, digits, dashes>.
";

const VALUE_FLAGS: [&str; 18] =
    ["wall", "network", "cpus", "memory", "disk", "image", "port", "owner", "kind", "parent", "runtime", "button", "pastes", "seconds", "timeout", "allow", "proxy-port", "label"];
const SWITCHES: [&str; 13] =
    ["sealed", "containers", "nested-virtualization", "desktop", "bubblewrap", "microsandbox", "firecracker", "root", "shared", "double", "open", "detach", "allow-model-api"];

#[derive(Default)]
struct Raw {
    json: bool,
    help: bool,
    switches: Vec<String>,
    positional: Vec<String>,
    values: Vec<(String, String)>,
    rest: Option<Vec<String>>,
}

fn tokenize(tokens: &[String]) -> Result<Raw, Usage> {
    let mut raw = Raw::default();
    let mut iter = tokens.iter();
    while let Some(token) = iter.next() {
        if token == "--" {
            raw.rest = Some(iter.by_ref().cloned().collect());
            break;
        }
        if token == "-h" {
            raw.help = true;
        } else if let Some(flag) = token.strip_prefix("--") {
            let (name, inline) = match flag.split_once('=') {
                Some((n, v)) => (n, Some(v.to_owned())),
                None => (flag, None),
            };
            match name {
                "json" => raw.json = true,
                "help" => raw.help = true,
                n if SWITCHES.contains(&n) => raw.switches.push(n.to_owned()),
                n if VALUE_FLAGS.contains(&n) => {
                    let value = match inline {
                        Some(v) => v,
                        None => iter.next().cloned().ok_or_else(|| Usage::new(format!("--{n} needs a value."), format!("Write --{n} <value>.")))?,
                    };
                    raw.values.push((n.to_owned(), value));
                }
                _ => return Err(Usage::new(format!("{token} is not an option."), "Run `adytum --help` to see them.")),
            }
        } else {
            raw.positional.push(token.clone());
        }
    }
    Ok(raw)
}

fn number<T: std::str::FromStr>(flag: &str, value: &str) -> Result<T, Usage> {
    value.parse().map_err(|_| Usage::new(format!("--{flag} wants a number, not {value:?}."), format!("Write --{flag} <number>.")))
}

fn port_pair(value: &str) -> Result<(u16, u16), Usage> {
    let bad = || Usage::new(format!("--port wants host:guest, such as 18080:80, not {value:?}."), "Write --port <host port>:<guest port>.");
    let (host, guest) = value.split_once(':').ok_or_else(bad)?;
    Ok((host.parse().map_err(|_| bad())?, guest.parse().map_err(|_| bad())?))
}

/// Looks for `--json` before the first `--`, so an error can be shaped right
/// even when the rest of the line is wrong.
pub fn wants_json(tokens: &[String]) -> bool {
    tokens.iter().take_while(|t| *t != "--").any(|t| t == "--json")
}

fn one_name(command: &str, raw: &Raw) -> Result<String, Usage> {
    match raw.positional.as_slice() {
        [name] => Ok(name.clone()),
        [] => Err(Usage::new(format!("`adytum {command}` needs a cell name."), format!("Write adytum {command} <name>."))),
        _ => Err(Usage::new(format!("`adytum {command}` takes one cell name."), format!("Write adytum {command} <name>."))),
    }
}

fn only_json(command: &str, raw: &Raw) -> Result<(), Usage> {
    if !raw.switches.is_empty() || !raw.values.is_empty() || raw.rest.is_some() {
        return Err(Usage::new(format!("`adytum {command}` does not take that option."), "Run `adytum --help` to see which commands take which."));
    }
    Ok(())
}

fn coordinate(value: &str) -> Result<u32, Usage> {
    value.parse().map_err(|_| Usage::new(format!("{value:?} is not a coordinate."), "Give X and Y as whole numbers on the 1280x800 screen, from its top left."))
}

fn screen(raw: &Raw) -> Result<Command, Usage> {
    let shape = "Write adytum screen <name> <action> ...; `adytum --help` lists the actions.";
    if raw.rest.is_some() {
        return Err(Usage::new("`adytum screen` takes nothing after --.", shape));
    }
    let [name, action, args @ ..] = raw.positional.as_slice() else {
        return Err(Usage::new("`adytum screen` needs a cell name and an action.", shape));
    };
    let shared = raw.switches.iter().any(|s| s == "shared");
    let double = raw.switches.iter().any(|s| s == "double");
    let allowed_switches: &[&str] = if action == "click" { &["shared", "double"] } else { &["shared"] };
    let allowed_values: &[&str] = match action.as_str() {
        "click" => &["button"],
        "wait" => &["timeout"],
        _ => &[],
    };
    if raw.switches.iter().any(|s| !allowed_switches.contains(&s.as_str())) || raw.values.iter().any(|(f, _)| !allowed_values.contains(&f.as_str())) {
        return Err(Usage::new(format!("`adytum screen {action}` does not take that option."), shape));
    }
    let value = |flag: &str| raw.values.iter().find(|(f, _)| f == flag).map(|(_, v)| v.clone());
    let wrong = |want: &str| Usage::new(format!("`adytum screen {action}` takes {want}."), shape);
    let at = |pair: &[String]| -> Result<(u32, u32), Usage> { Ok((coordinate(&pair[0])?, coordinate(&pair[1])?)) };
    let action = match (action.as_str(), args) {
        ("shot", [file]) => ScreenAction::Shot(file.clone()),
        ("shot", _) => return Err(wrong("a file to save the PNG in, or - for stdout")),
        ("click", [x, y]) => ScreenAction::Click { x: coordinate(x)?, y: coordinate(y)?, button: value("button").unwrap_or_else(|| "left".to_owned()), double },
        ("move", [x, y]) => ScreenAction::Move { x: coordinate(x)?, y: coordinate(y)? },
        ("click" | "move", _) => return Err(wrong("X and Y")),
        ("drag", [a, b, c, d]) => ScreenAction::Drag { from: at(&[a.clone(), b.clone()])?, to: at(&[c.clone(), d.clone()])? },
        ("drag", _) => return Err(wrong("X1 Y1 X2 Y2")),
        ("scroll", [x, y, direction, rest @ ..]) if rest.len() <= 1 => {
            let ticks = match rest.first() {
                Some(t) => t.parse().map_err(|_| Usage::new(format!("{t:?} is not a number of ticks."), "Give a whole number from 1 to 255."))?,
                None => 5,
            };
            ScreenAction::Scroll { x: coordinate(x)?, y: coordinate(y)?, direction: direction.clone(), ticks }
        }
        ("scroll", _) => return Err(wrong("X Y up|down|left|right [ticks]")),
        ("key", chords) if !chords.is_empty() => ScreenAction::Key(chords.to_vec()),
        ("key", _) => return Err(wrong("one or more keys, such as ctrl+l Return")),
        ("type", []) => ScreenAction::Type,
        ("type", _) => return Err(wrong("its text on stdin, not as arguments, so it stays out of the process list")),
        ("wait", []) => ScreenAction::Wait { timeout_s: value("timeout").map(|t| number("timeout", &t)).transpose()?.unwrap_or(10) },
        ("status", []) => ScreenAction::Status,
        ("setup", []) => ScreenAction::Setup,
        ("wait" | "status" | "setup", _) => return Err(wrong("no arguments")),
        (other, _) => return Err(Usage::new(format!("There is no screen action {other:?}."), "Use shot, click, move, drag, scroll, key, type, wait, status or setup.")),
    };
    Ok(Command::Screen { name: name.clone(), action, shared })
}

fn clipboard(raw: &Raw) -> Result<Command, Usage> {
    let shape = "Write adytum clipboard <name> set|get|clear.";
    let [name, action] = raw.positional.as_slice() else {
        return Err(Usage::new("`adytum clipboard` needs a cell name and set, get or clear.", shape));
    };
    if !raw.switches.is_empty() || raw.rest.is_some() || (action != "set" && !raw.values.is_empty()) || raw.values.iter().any(|(f, _)| f != "pastes" && f != "seconds") {
        return Err(Usage::new("`adytum clipboard` takes only --pastes and --seconds, with set.", shape));
    }
    let value = |flag: &str, default: u32| -> Result<u32, Usage> { raw.values.iter().find(|(f, _)| f == flag).map_or(Ok(default), |(_, v)| number(flag, v)) };
    let action = match action.as_str() {
        "set" => ClipboardAction::Set { pastes: value("pastes", 3)?, seconds: value("seconds", 60)? },
        "get" => ClipboardAction::Get,
        "clear" => ClipboardAction::Clear,
        other => return Err(Usage::new(format!("There is no clipboard action {other:?}."), shape)),
    };
    Ok(Command::Clipboard { name: name.clone(), action })
}

/// The browser actions, with the screen's own three: click, hover and type.
pub const BROWSER_ACTIONS: [&str; 19] =
    ["setup", "tabs", "open", "go", "activate", "close", "snapshot", "text", "wait", "eval", "screenshot", "fill", "select", "focus", "scroll", "log", "click", "hover", "type"];

fn browser(raw: &Raw) -> Result<Command, Usage> {
    let shape = "Write adytum browser <name> <action> ['{json arguments}'] [--timeout S] [--shared]; `adytum --help` lists the actions.";
    if raw.rest.is_some() || raw.switches.iter().any(|s| s != "shared") || raw.values.iter().any(|(f, _)| f != "timeout") {
        return Err(Usage::new("`adytum browser` takes only --timeout and --shared.", shape));
    }
    let (name, action, args) = match raw.positional.as_slice() {
        [name, action] => (name, action, None),
        [name, action, args] => (name, action, Some(args.clone())),
        _ => return Err(Usage::new("`adytum browser` needs a cell name, an action and, for some actions, its arguments as one JSON object.", shape)),
    };
    if !BROWSER_ACTIONS.contains(&action.as_str()) {
        return Err(Usage::new(format!("There is no browser action {action:?}."), format!("Use one of {}.", BROWSER_ACTIONS.join(", "))));
    }
    if action == "setup" && args.is_some() {
        return Err(Usage::new("`adytum browser setup` takes no arguments.", "Write adytum browser <name> setup."));
    }
    let timeout_s = raw.values.iter().find(|(f, _)| f == "timeout").map(|(_, v)| number("timeout", v)).transpose()?.unwrap_or(30);
    Ok(Command::Browser { name: name.clone(), action: action.clone(), args, shared: raw.switches.iter().any(|s| s == "shared"), timeout_s })
}

pub fn parse(tokens: &[String]) -> Result<Parsed, Usage> {
    let Some(first) = tokens.first() else {
        return Ok(Parsed { json: false, command: Command::Help });
    };
    if matches!(first.as_str(), "-h" | "--help" | "help") {
        return Ok(Parsed { json: wants_json(tokens), command: Command::Help });
    }
    if matches!(first.as_str(), "-V" | "--version") {
        return Ok(Parsed { json: wants_json(tokens), command: Command::Version });
    }
    let raw = tokenize(&tokens[1..])?;
    let json = raw.json;
    if raw.help {
        return Ok(Parsed { json, command: Command::Help });
    }
    let command = match first.as_str() {
        "create" => {
            if raw.rest.is_some() {
                return Err(Usage::new("`adytum create` takes no command after --.", "Use `adytum exec` to run something."));
            }
            if let Some(other) = raw.switches.iter().find(|s| ["root", "shared", "double", "open", "detach", "allow-model-api"].contains(&s.as_str())) {
                return Err(Usage::new(format!("`adytum create` does not take --{other}."), "Run `adytum --help` to see which commands take which."));
            }
            let has = |s: &str| raw.switches.iter().any(|w| w == s);
            let mut args = CreateArgs {
                name: one_name("create", &raw)?,
                sealed: has("sealed"),
                containers: has("containers"),
                nested_virtualization: has("nested-virtualization"),
                desktop: has("desktop"),
                bubblewrap: has("bubblewrap"),
                microsandbox: has("microsandbox"),
                firecracker: has("firecracker"),
                ..CreateArgs::default()
            };
            for (flag, value) in &raw.values {
                match flag.as_str() {
                    "kind" => args.kind = Some(value.clone()),
                    "parent" => args.parent = Some(value.clone()),
                    "runtime" => args.runtime = Some(value.clone()),
                    "wall" => args.wall = Some(value.clone()),
                    "network" => args.network = Some(value.clone()),
                    "image" => args.image = Some(value.clone()),
                    "cpus" => args.cpus = Some(number(flag, value)?),
                    "memory" => args.memory_mib = Some(number(flag, value)?),
                    "disk" => args.disk_gib = Some(number(flag, value)?),
                    "port" => args.ports.push(port_pair(value)?),
                    other => return Err(Usage::new(format!("`adytum create` does not take --{other}."), "Run `adytum --help` to see which commands take which.")),
                }
            }
            Command::Create(args)
        }
        "start" | "stop" | "rm" => {
            only_json(first, &raw)?;
            let name = one_name(first, &raw)?;
            match first.as_str() {
                "start" => Command::Start(name),
                "stop" => Command::Stop(name),
                _ => Command::Rm(name),
            }
        }
        "clone" => {
            if !raw.switches.is_empty() || raw.rest.is_some() || raw.values.iter().any(|(f, _)| f != "wall" && f != "port") {
                return Err(Usage::new("`adytum clone` takes only --wall and --port.", "Write adytum clone <from> <to> [--wall wall_x] [--port host:guest]."));
            }
            let [from, to] = raw.positional.as_slice() else {
                return Err(Usage::new("`adytum clone` needs the cell to copy and a name for the copy.", "Write adytum clone <from> <to>."));
            };
            let mut wall = None;
            let mut ports = Vec::new();
            for (flag, value) in &raw.values {
                if flag == "wall" {
                    wall = Some(value.clone());
                } else {
                    ports.push(port_pair(value)?);
                }
            }
            Command::Clone { from: from.clone(), to: to.clone(), wall, ports }
        }
        "doctor" => {
            only_json("doctor", &raw)?;
            if !raw.positional.is_empty() {
                return Err(Usage::new("`adytum doctor` takes no arguments.", "Write adytum doctor."));
            }
            Command::Doctor
        }
        "verify" => {
            only_json("verify", &raw)?;
            Command::Verify(one_name("verify", &raw)?)
        }
        "exec" => {
            const SHAPE: &str = "Write adytum exec [--root] [--detach] [--timeout S] <name> -- <command> [args...].";
            if raw.switches.iter().any(|s| s != "root" && s != "detach") || raw.values.iter().any(|(f, _)| f != "timeout") {
                return Err(Usage::new("`adytum exec` does not take that option.", SHAPE));
            }
            // A limit that cannot be read is an error, never no limit.
            let limit_s = match raw.values.as_slice() {
                [] => None,
                [(flag, value)] => Some(number::<u32>(flag, value)?),
                _ => return Err(Usage::new("`adytum exec` takes --timeout once.", SHAPE)),
            };
            if limit_s == Some(0) {
                return Err(Usage::new("--timeout 0 would give the command no time.", "Give --timeout at least 1 second, or leave it out for no limit."));
            }
            let name = one_name("exec", &raw)?;
            let root = raw.switches.iter().any(|s| s == "root");
            let detach = raw.switches.iter().any(|s| s == "detach");
            match raw.rest {
                Some(argv) if !argv.is_empty() => Command::Exec { name, argv, root, detach, limit_s },
                _ => return Err(Usage::new("`adytum exec` needs a command after --.", "Write adytum exec <name> -- <command> [args...].")),
            }
        }
        "cp" => {
            let owner = match (!raw.switches.is_empty() || raw.rest.is_some(), raw.values.as_slice()) {
                (false, []) => None,
                (false, [(flag, user)]) if flag == "owner" => Some(user.clone()),
                _ => return Err(Usage::new("`adytum cp` takes only --owner, once.", "Write adytum cp [--owner user] <source> <destination>.")),
            };
            match raw.positional.as_slice() {
                [src, dst] => Command::Cp { src: src.clone(), dst: dst.clone(), owner },
                _ => return Err(Usage::new("`adytum cp` needs a source and a destination.", "Write adytum cp <source> <destination>, one of them <name>:<absolute path>.")),
            }
        }
        "view" => {
            if raw.switches.iter().any(|s| s != "open") || !raw.values.is_empty() || raw.rest.is_some() {
                return Err(Usage::new("`adytum view` takes only --open.", "Write adytum view <name> [--open]."));
            }
            Command::View { name: one_name("view", &raw)?, open: !raw.switches.is_empty() }
        }
        "egress" => {
            let shape = "Write adytum egress <name> [--allow host:port]... [--allow-model-api] [--proxy-port N].";
            if raw.rest.is_some() || raw.switches.iter().any(|s| s != "allow-model-api") || raw.values.iter().any(|(f, _)| f != "allow" && f != "proxy-port") {
                return Err(Usage::new("`adytum egress` takes only --allow, --allow-model-api and --proxy-port.", shape));
            }
            let mut allow = Vec::new();
            let mut proxy_port = None;
            for (flag, value) in &raw.values {
                if flag == "allow" {
                    allow.push(value.clone());
                } else {
                    // Below 1024 only root may listen, and nothing there runs as root.
                    proxy_port = Some(number::<u16>(flag, value)?).filter(|p| *p >= 1024);
                    if proxy_port.is_none() {
                        return Err(Usage::new("--proxy-port is 1024 or more.", shape));
                    }
                }
            }
            Command::Egress { name: one_name("egress", &raw)?, allow, allow_model_api: !raw.switches.is_empty(), proxy_port }
        }
        "app" => {
            let label = match (!raw.switches.is_empty() || raw.rest.is_some(), raw.values.as_slice()) {
                (false, []) => None,
                (false, [(flag, text)]) if flag == "label" => Some(text.clone()),
                _ => return Err(Usage::new("`adytum app` takes only --label, once.", "Write adytum app <name> [--label TEXT].")),
            };
            Command::App { name: one_name("app", &raw)?, label }
        }
        "screen" => screen(&raw)?,
        "clipboard" => clipboard(&raw)?,
        "browser" => browser(&raw)?,
        "mcp" => {
            only_json("mcp", &raw)?;
            Command::Mcp(one_name("mcp", &raw)?)
        }
        "ls" => {
            only_json("ls", &raw)?;
            if !raw.positional.is_empty() {
                return Err(Usage::new("`adytum ls` takes no arguments.", "Write adytum ls."));
            }
            Command::Ls
        }
        other => return Err(Usage::new(format!("There is no command {other:?}."), "Run `adytum --help` to see them.")),
    };
    Ok(Parsed { json, command })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: &str) -> Result<Parsed, Usage> {
        let tokens: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        parse(&tokens)
    }

    #[test]
    fn create_reads_every_option() {
        let parsed =
            p("create adytum-a --sealed --wall wall_x --network net-1 --cpus 4 --memory=4096 --disk 20 --image ubuntu-24.04 --port 18080:80 --port 18443:443 --json").unwrap();
        assert!(parsed.json);
        let Command::Create(a) = parsed.command else { panic!("not create") };
        assert_eq!(a.name, "adytum-a");
        assert!(a.sealed);
        assert_eq!(a.wall.as_deref(), Some("wall_x"));
        assert_eq!(a.network.as_deref(), Some("net-1"));
        assert_eq!((a.cpus, a.memory_mib, a.disk_gib), (Some(4), Some(4096), Some(20)));
        assert_eq!(a.ports, [(18080, 80), (18443, 443)]);
        assert!(!a.containers && !a.nested_virtualization && a.kind.is_none() && a.parent.is_none());
        let Command::Create(a) = p("create adytum-v --containers --nested-virtualization").unwrap().command else { panic!("not create") };
        assert!(a.containers && a.nested_virtualization);
        let Command::Create(a) = p("create adytum-c --kind container --parent adytum-v --image alpine@sha256:00").unwrap().command else { panic!("not create") };
        assert_eq!((a.kind.as_deref(), a.parent.as_deref(), a.image.as_deref()), (Some("container"), Some("adytum-v"), Some("alpine@sha256:00")));
    }

    #[test]
    fn exec_keeps_everything_after_the_dashes_as_it_is() {
        let tokens: Vec<String> = ["exec", "adytum-a", "--json", "--", "echo", "--json", "$(x)", "a b"].iter().map(|s| (*s).to_owned()).collect();
        let parsed = parse(&tokens).unwrap();
        assert!(parsed.json);
        assert_eq!(
            parsed.command,
            Command::Exec { name: "adytum-a".into(), argv: vec!["echo".into(), "--json".into(), "$(x)".into(), "a b".into()], root: false, detach: false, limit_s: None }
        );
        // --json after the dashes belongs to the command, not to adytum.
        assert!(!wants_json(&["exec".into(), "a".into(), "--".into(), "--json".into()]));
    }

    #[test]
    fn mistakes_are_usage_errors_that_say_what_to_type() {
        for bad in [
            "frobnicate",
            "start",
            "start a b",
            "exec adytum-a",
            "exec adytum-a --",
            "cp onlyone",
            "cp --owner root --owner cell ./a adytum-a:/a",
            "cp --wall wall_x ./a adytum-a:/a",
            "ls extra",
            "create adytum-a --cpus many",
            "exec --timeout soon adytum-a -- true",
            "exec --timeout 0 adytum-a -- true",
            "exec --timeout -1 adytum-a -- true",
            "exec --timeout 5 --timeout 50 adytum-a -- true",
            "exec --seconds 5 adytum-a -- true",
            "create adytum-a --disk lots",
            "create adytum-a --port 8080",
            "create adytum-a --port 99999:80",
            "create adytum-a --wall",
            "create adytum-a --bogus",
            "create adytum-a --owner root",
            "start adytum-a --sealed",
            "start adytum-a --containers",
            "ls --parent adytum-a",
            "ls --wall wall_x",
            "clone adytum-a",
            "clone adytum-a adytum-b --sealed",
            "clone adytum-a adytum-b --cpus 2",
            "clone adytum-a adytum-b --disk 20",
            "doctor extra",
            "verify",
            "verify adytum-a adytum-b",
            "verify adytum-a --root",
            "screen adytum-a",
            "screen adytum-a click 10",
            "screen adytum-a click x 10",
            "screen adytum-a type hello",
            "screen adytum-a key",
            "screen adytum-a shot",
            "screen adytum-a dance",
            "screen adytum-a move 1 2 --double",
            "screen adytum-a status --timeout 3",
            "clipboard adytum-a",
            "clipboard adytum-a paste",
            "clipboard adytum-a get --pastes 2",
            "clipboard adytum-a set hunter2",
            "view adytum-a --shared",
            "egress",
            "egress adytum-a --sealed",
            "egress adytum-a --wall wall_x",
            "egress adytum-a --proxy-port 80",
            "egress adytum-a --proxy-port x",
            "egress adytum-a -- curl",
            "create adytum-a --allow example.com:443",
            "create adytum-a --allow-model-api",
            "app",
            "app adytum-a --open",
            "exec --shared adytum-a -- true",
            "mcp",
            "browser adytum-a",
            "browser adytum-a dance",
            "browser adytum-a setup {}",
            "browser adytum-a click {} {}",
            "browser adytum-a tabs --double",
            "browser adytum-a tabs -- x",
        ] {
            let err = p(bad).unwrap_err();
            assert!(!err.message.is_empty() && !err.fix.is_empty(), "{bad}");
        }
    }

    #[test]
    fn clone_doctor_and_cp_read() {
        let Command::Clone { from, to, wall, ports } = p("clone adytum-a adytum-b --wall wall_x --port 1:2").unwrap().command else { panic!("not clone") };
        assert_eq!((from.as_str(), to.as_str(), wall.as_deref(), ports.as_slice()), ("adytum-a", "adytum-b", Some("wall_x"), &[(1, 2)][..]));
        assert_eq!(p("doctor --json").unwrap().command, Command::Doctor);
        assert_eq!(p("cp --owner root ./a adytum-a:/opt/a").unwrap().command, Command::Cp { src: "./a".into(), dst: "adytum-a:/opt/a".into(), owner: Some("root".into()) });
    }

    #[test]
    fn screen_clipboard_view_and_mcp_read() {
        let screen = |line: &str| match p(line).unwrap().command {
            Command::Screen { name, action, shared } => (name, action, shared),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            screen("screen adytum-a click 10 20 --double --button right"),
            ("adytum-a".into(), ScreenAction::Click { x: 10, y: 20, button: "right".into(), double: true }, false)
        );
        assert_eq!(screen("screen adytum-a key ctrl+l Return --shared").1, ScreenAction::Key(vec!["ctrl+l".into(), "Return".into()]));
        assert!(screen("screen adytum-a type --shared").2);
        assert_eq!(screen("screen adytum-a scroll 1 2 down").1, ScreenAction::Scroll { x: 1, y: 2, direction: "down".into(), ticks: 5 });
        assert_eq!(screen("screen adytum-a drag 1 2 3 4").1, ScreenAction::Drag { from: (1, 2), to: (3, 4) });
        assert_eq!(screen("screen adytum-a wait --timeout 3").1, ScreenAction::Wait { timeout_s: 3 });
        assert_eq!(screen("screen adytum-a shot -").1, ScreenAction::Shot("-".into()));
        assert_eq!(
            p("clipboard adytum-a set --pastes 1").unwrap().command,
            Command::Clipboard { name: "adytum-a".into(), action: ClipboardAction::Set { pastes: 1, seconds: 60 } }
        );
        let egress = |allow: &[&str], allow_model_api, proxy_port| Command::Egress {
            name: "adytum-a".into(),
            allow: allow.iter().map(|a| (*a).to_owned()).collect(),
            allow_model_api,
            proxy_port,
        };
        assert_eq!(p("egress adytum-a").unwrap().command, egress(&[], false, None));
        assert_eq!(
            p("egress adytum-a --allow a.example.com:443 --allow=b.example.com:22 --allow-model-api --proxy-port 8080").unwrap().command,
            egress(&["a.example.com:443", "b.example.com:22"], true, Some(8080))
        );
        assert_eq!(p("view adytum-a --open").unwrap().command, Command::View { name: "adytum-a".into(), open: true });
        assert_eq!(p("app adytum-a --label Shop").unwrap().command, Command::App { name: "adytum-a".into(), label: Some("Shop".into()) });
        assert_eq!(p("mcp adytum-a").unwrap().command, Command::Mcp("adytum-a".into()));
        assert_eq!(
            p("browser adytum-a click {\"ref\":\"e3\"} --shared --timeout 9").unwrap().command,
            Command::Browser { name: "adytum-a".into(), action: "click".into(), args: Some("{\"ref\":\"e3\"}".into()), shared: true, timeout_s: 9 }
        );
        assert_eq!(p("browser adytum-a tabs").unwrap().command, Command::Browser { name: "adytum-a".into(), action: "tabs".into(), args: None, shared: false, timeout_s: 30 });
        let Command::Exec { detach, root, .. } = p("exec --detach adytum-a -- sleep 9").unwrap().command else { panic!("not exec") };
        assert!(detach && !root);
        let Command::Exec { limit_s, .. } = p("exec --timeout 90 adytum-a -- sleep 9").unwrap().command else { panic!("not exec") };
        assert_eq!(limit_s, Some(90));
    }

    #[test]
    fn help_is_a_command() {
        assert_eq!(p("").unwrap().command, Command::Help);
        assert_eq!(p("--help").unwrap().command, Command::Help);
        assert_eq!(p("--version").unwrap().command, Command::Version);
        assert_eq!(p("create --help").unwrap().command, Command::Help);
    }
}
