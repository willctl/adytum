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

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Create(CreateArgs),
    Start(String),
    Stop(String),
    Rm(String),
    Clone { from: String, to: String, wall: Option<String>, ports: Vec<(u16, u16)> },
    Doctor,
    Exec { name: String, argv: Vec<String>, root: bool },
    View(String),
    Cp { src: String, dst: String, owner: Option<String> },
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
  adytum exec [--root] <name> -- <command> [args...]
                                         (stdin that is not a terminal goes to
                                          the command; exits with its code)
  adytum cp [--owner user] <source> <destination>
                                         (one side is <name>:<absolute path>;
                                          --owner writes a copy into a cell
                                          as that guest user, such as root)
  adytum view <name>                     (a desktop cell's screen on this machine's
                                          127.0.0.1 with a password for this view;
                                          until Ctrl-C)
  adytum ls                              (cells inside a cell are indented under it)
  adytum doctor                          (what is wrong with the setup; exit 1 on a failure)
  adytum --version

Every command takes --json: one JSON object on stdout, and errors as
{\"error\": {\"code\", \"message\", \"fix\"}}.
Exit codes: 0 done, 1 refused or failed, 2 usage error; exec exits with the
command's own code.
Cells are named adytum-<lowercase letters, digits, dashes>.
";

const VALUE_FLAGS: [&str; 11] = ["wall", "network", "cpus", "memory", "disk", "image", "port", "owner", "kind", "parent", "runtime"];
const SWITCHES: [&str; 8] = ["sealed", "containers", "nested-virtualization", "desktop", "bubblewrap", "microsandbox", "firecracker", "root"];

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
        "exec" => {
            if raw.switches.iter().any(|s| s != "root") || !raw.values.is_empty() {
                return Err(Usage::new("`adytum exec` does not take that option.", "Write adytum exec [--root] <name> -- <command> [args...]."));
            }
            let name = one_name("exec", &raw)?;
            let root = !raw.switches.is_empty();
            match raw.rest {
                Some(argv) if !argv.is_empty() => Command::Exec { name, argv, root },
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
            only_json("view", &raw)?;
            Command::View(one_name("view", &raw)?)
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
        assert_eq!(parsed.command, Command::Exec { name: "adytum-a".into(), argv: vec!["echo".into(), "--json".into(), "$(x)".into(), "a b".into()], root: false });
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
    fn help_is_a_command() {
        assert_eq!(p("").unwrap().command, Command::Help);
        assert_eq!(p("--help").unwrap().command, Command::Help);
        assert_eq!(p("--version").unwrap().command, Command::Version);
        assert_eq!(p("create --help").unwrap().command, Command::Help);
    }
}
