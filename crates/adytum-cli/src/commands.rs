use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use adytum::{Cell, CellName, CellSpec, CellState, ContainerOptions, GuestUser, Kind, LimaOptions, MicrosandboxOptions, OciImage, Port, Resources, Runtime, Wall, WslOptions};
use adytum::{Cells, ExecOpts, Report};
use serde_json::{json, Value};

use adytum::lima::desktop::{Button, Desktop, Direction, Point};
use adytum::lima::{HostClipboard, MacClipboard, View, Watched};
use adytum::RefusalCode;

use crate::app::App;
use crate::args::{ClipboardAction, Command, CreateArgs, ScreenAction, Usage};
use crate::{Context, Done, Failure};

const DEFAULT_WALL: &str = "wall_default";

pub(crate) struct Session {
    pub(crate) cells: Cells,
    report: Report,
}

impl Session {
    pub(crate) async fn open(ctx: &Context, err: &mut dyn Write) -> Result<Session, Failure> {
        let cells = Cells::open(&ctx.home, ctx.drivers.clone())?;
        let report = cells.reconcile().await?;
        for (what, names) in [("removed the half-made or vanished cell", &report.removed), ("finished removing", &report.finished)] {
            for name in names {
                let _ = writeln!(err, "adytum: reconciled: {what} {name}.");
            }
        }
        for u in &report.unlisted {
            let host = u.host.as_ref().map_or_else(|| "this machine".to_owned(), ToString::to_string);
            let _ = writeln!(err, "adytum: could not list the {:?} cells on {host}, so they are left as recorded: {}", u.kind, u.error);
        }
        Ok(Session { cells, report })
    }

    fn reconciled(&self) -> Value {
        let unlisted: Vec<Value> = self.report.unlisted.iter().map(|u| json!({ "host": u.host, "kind": u.kind, "error": u.error })).collect();
        json!({ "removed": self.report.removed, "finished": self.report.finished, "unrecorded": self.report.unrecorded, "unlisted": unlisted })
    }

    fn done(&self, mut json: Value, text: String) -> Done {
        if let Value::Object(map) = &mut json {
            map.insert("reconciled".to_owned(), self.reconciled());
        }
        Done::new(json, text)
    }

    fn recorded(&self, name: &CellName) -> Result<CellSpec, Failure> {
        Ok(self.cells.get(name)?.spec)
    }
}

pub(crate) async fn execute(command: Command, ctx: &Context, out: &mut dyn Write, err: &mut dyn Write, json: bool) -> Result<Done, Failure> {
    // Names and options are checked before the ledger is opened, so a
    // refused line leaves no trace on disk.
    match command {
        Command::Help => Ok(Done::new(json!({}), String::new())),
        Command::Version => Ok(Done::new(
            json!({ "version": env!("CARGO_PKG_VERSION"), "commit": env!("ADYTUM_COMMIT") }),
            format!("adytum {} ({})", env!("CARGO_PKG_VERSION"), env!("ADYTUM_COMMIT")),
        )),
        Command::Doctor => doctor().await,
        Command::Verify(name) => verify(ctx, err, &name).await,
        Command::Create(args) => create(ctx, err, &args).await,
        Command::Start(name) => {
            let name = name.parse::<CellName>()?;
            let session = Session::open(ctx, err).await?;
            session.cells.start(&name).await?;
            Ok(session.done(json!({ "name": name, "state": CellState::Running }), format!("started {name}")))
        }
        Command::Stop(name) => {
            let name = name.parse::<CellName>()?;
            let session = Session::open(ctx, err).await?;
            session.cells.stop(&name).await?;
            Ok(session.done(json!({ "name": name, "state": CellState::Stopped }), format!("stopped {name}")))
        }
        Command::Rm(name) => {
            let name = name.parse::<CellName>()?;
            let session = Session::open(ctx, err).await?;
            session.cells.remove(&name).await?;
            Ok(session.done(json!({ "name": name, "removed": true }), format!("removed {name}")))
        }
        Command::Clone { from, to, wall, ports } => {
            let (from, to) = (from.parse::<CellName>()?, to.parse::<CellName>()?);
            let wall = wall.map(|w| w.parse::<Wall>().map_err(|e| usage(format!("{e}."), "Write a wall like wall_work."))).transpose()?;
            clone(ctx, err, &from, to, wall, &ports).await
        }
        Command::Exec { name, argv, root, detach: false, limit_s } => exec(ctx, &name, &argv, root, limit(limit_s), out, err, json).await,
        Command::Exec { name, argv, root, detach: true, limit_s } => detached(ctx, &name, &argv, root, limit(limit_s), err).await,
        Command::View { name, open } => view(ctx, &name, open, out, err, json).await,
        Command::Egress { name, allow, allow_model_api, proxy_port } => egress(ctx, &name, &allow, allow_model_api, proxy_port, out, err, json).await,
        Command::App { name, label } => app(&name, label.as_deref()),
        Command::Screen { name, action, shared } => screen(ctx, &name, action, shared, out, err, json).await,
        Command::Clipboard { name, action } => clipboard(ctx, &name, action, out, err, json).await,
        Command::Browser { name, action, args, shared, timeout_s } => browser(ctx, &name, &action, args, shared, timeout_s, err).await,
        Command::Mcp(name) => crate::mcp::serve(ctx, &name, err).await,
        Command::Cp { src, dst, owner } => copy(ctx, err, &src, &dst, owner.as_deref()).await,
        Command::Ls => list(ctx, err).await,
    }
}

/// Which build this is, and whether the `adytum` on PATH is the same one:
/// agents run whatever comes first, so two builds on one machine skew.
fn build_findings() -> Vec<adytum::doctor::Finding> {
    use adytum::doctor::Finding;
    let this = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    let built = Finding::ok("build", format!("This is adytum {} at commit {}.", env!("CARGO_PKG_VERSION"), env!("ADYTUM_COMMIT")));
    let exe = if cfg!(windows) { "adytum.exe" } else { "adytum" };
    let on_path = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|dir| dir.join(exe))
        .find(|p| p.is_file())
        .and_then(|p| p.canonicalize().ok());
    let fix = "Install this checkout with `sh scripts/install.sh`, and put its folder (~/.local/bin) first on PATH.";
    let path = match (on_path, this) {
        (None, _) => Finding::warn("on-path", "There is no adytum on PATH, so agents cannot run it by name.", fix),
        (Some(found), Some(this)) if found == this => Finding::ok("on-path", format!("{} is this build.", found.display())),
        (Some(found), _) => Finding::warn("on-path", format!("The adytum on PATH is {}, another build than this one.", found.display()), fix),
    };
    vec![built, path]
}

async fn doctor() -> Result<Done, Failure> {
    let mut checks = build_findings();
    checks.extend(adytum::doctor::checks(&adytum::doctor::gather().await));
    let failed = adytum::doctor::has_failure(&checks);
    Ok(Done { json: json!({ "ok": !failed, "checks": checks }), text: adytum::doctor::render_human(&checks).trim_end().to_owned(), exit: i32::from(failed) })
}

/// Exit 1 when a check failed or could not be made.
async fn verify(ctx: &Context, err: &mut dyn Write, name: &str) -> Result<Done, Failure> {
    let name = name.parse::<CellName>()?;
    let session = Session::open(ctx, err).await?;
    let found = session.cells.verify(&name).await?;
    let text = adytum::verify::render_human(&found).trim_end().to_owned();
    let mut done = session.done(json!({ "name": found.name, "ok": found.ok, "checks": found.checks }), text);
    done.exit = i32::from(!found.ok);
    Ok(done)
}

fn usage(message: impl Into<String>, fix: impl Into<String>) -> Failure {
    Failure::from(Usage { message: message.into(), fix: fix.into() })
}

fn spec_from(args: &CreateArgs, name: CellName, parent: Option<&Cell>) -> Result<CellSpec, Failure> {
    let kind = match args.kind.as_deref().unwrap_or("lima") {
        "lima" => {
            if args.runtime.is_some() {
                return Err(usage("--runtime is for a container cell.", "Leave --runtime out, or make a container cell."));
            }
            let image_name = args.image.as_deref().unwrap_or(adytum::lima::DEFAULT_IMAGE);
            let image = adytum::lima::image(image_name)
                .ok_or_else(|| usage(format!("There is no image named {image_name:?}."), format!("Use one of: {}.", adytum::lima::image_names().join(", "))))?;
            Kind::Lima(LimaOptions {
                image,
                containers: args.containers,
                nested_virtualization: args.nested_virtualization,
                desktop: args.desktop,
                bubblewrap: args.bubblewrap,
                microsandbox: args.microsandbox,
                firecracker: args.firecracker,
            })
        }
        "container" => {
            lima_flags(args)?;
            let text = args.image.as_deref().ok_or_else(|| usage("A container cell needs an image.", "Give --image <reference>@sha256:<digest>."))?;
            let image: OciImage =
                text.parse().map_err(|e| usage(format!("{e}."), "Give --image <reference>@sha256:<digest>, such as docker.io/library/alpine:3.22@sha256:<64 hex>."))?;
            let runtime = match args.runtime.as_deref() {
                None | Some("gvisor") => Runtime::Gvisor,
                Some("runc") => Runtime::Runc,
                Some(other) => return Err(usage(format!("There is no runtime named {other:?}."), "Use --runtime gvisor or --runtime runc.")),
            };
            Kind::Container(ContainerOptions { image, runtime })
        }
        "microsandbox" => {
            lima_flags(args)?;
            if args.runtime.is_some() {
                return Err(usage("--runtime is for a container cell.", "Leave --runtime out: a microsandbox cell is a microVM."));
            }
            let text = args.image.as_deref().ok_or_else(|| usage("A microsandbox cell needs an image.", "Give --image <reference>@sha256:<digest>."))?;
            let image: OciImage =
                text.parse().map_err(|e| usage(format!("{e}."), "Give --image <reference>@sha256:<digest>, such as docker.io/library/alpine:3.22@sha256:<64 hex>."))?;
            Kind::Microsandbox(MicrosandboxOptions { image })
        }
        "firecracker" => {
            lima_flags(args)?;
            let no = |flag: &str| {
                usage(
                    format!("A Firecracker cell takes no --{flag}."),
                    format!("Leave --{flag} out: its kernel and root file system are pinned, and it has no ports or named networks."),
                )
            };
            for (flag, given) in [("image", args.image.is_some()), ("runtime", args.runtime.is_some()), ("network", args.network.is_some()), ("port", !args.ports.is_empty())] {
                if given {
                    return Err(no(flag));
                }
            }
            if parent.is_none() {
                return Err(usage("A Firecracker cell runs inside a Lima cell.", "Give --parent <cell>, a Lima cell made with --firecracker --nested-virtualization."));
            }
            Kind::Firecracker
        }
        "bubblewrap" => {
            lima_flags(args)?;
            let no =
                |flag: &str| usage(format!("A bubblewrap cell takes no --{flag}."), format!("Leave --{flag} out: a process cell is a folder, with no image, size or network."));
            for (flag, given) in [
                ("image", args.image.is_some()),
                ("runtime", args.runtime.is_some()),
                ("cpus", args.cpus.is_some()),
                ("memory", args.memory_mib.is_some()),
                ("disk", args.disk_gib.is_some()),
                ("network", args.network.is_some()),
                ("port", !args.ports.is_empty()),
            ] {
                if given {
                    return Err(no(flag));
                }
            }
            Kind::Bubblewrap
        }
        "wsl" => {
            lima_flags(args)?;
            let no = |flag: &str| {
                usage(
                    format!("A WSL cell takes no --{flag}."),
                    format!("Leave --{flag} out: every WSL distro shares the WSL VM's CPUs, memory and network, and WSL publishes no ports of Adytum's."),
                )
            };
            for (flag, given) in [
                ("runtime", args.runtime.is_some()),
                ("cpus", args.cpus.is_some()),
                ("memory", args.memory_mib.is_some()),
                ("disk", args.disk_gib.is_some()),
                ("network", args.network.is_some()),
                ("port", !args.ports.is_empty()),
            ] {
                if given {
                    return Err(no(flag));
                }
            }
            let name = args.image.as_deref().unwrap_or(adytum::wsl::DEFAULT_ROOTFS);
            let rootfs = adytum::wsl::rootfs(name)
                .ok_or_else(|| usage(format!("There is no WSL root file system named {name:?}."), format!("Use one of: {}.", adytum::wsl::rootfs_names().join(", "))))?;
            Kind::Wsl(WslOptions { rootfs })
        }
        other => return Err(usage(format!("There is no kind of cell named {other:?}."), "Use --kind lima, container, microsandbox, firecracker, bubblewrap or wsl.")),
    };
    let kind_is_process = kind.name().is_process_cell();
    // A cell in a cell keeps its parent's wall, and is sealed if the parent is.
    let wall = match (&args.wall, parent) {
        (Some(wall), _) => wall.parse::<Wall>().map_err(|e| usage(format!("{e}."), "Write a wall like wall_work."))?,
        (None, Some(parent)) => parent.spec.wall.clone(),
        (None, None) => DEFAULT_WALL.parse::<Wall>().map_err(|e| usage(format!("{e}."), "Write a wall like wall_work."))?,
    };
    // A cell in a cell may use what its parent has, unless told less.
    let defaults = parent.map_or_else(Resources::default, |p| p.spec.resources);
    // A container writes to its parent's disk, so only a Lima cell has a size for one.
    if args.disk_gib.is_some() && matches!(kind, Kind::Container(_) | Kind::Microsandbox(_)) {
        return Err(usage("A container cell has no disk of its own: it uses its parent's.", "Leave out --disk, or give it to the Lima cell."));
    }
    let resources =
        Resources { cpus: args.cpus.unwrap_or(defaults.cpus), memory_mib: args.memory_mib.unwrap_or(defaults.memory_mib), disk_gib: args.disk_gib.unwrap_or(defaults.disk_gib) };
    if resources.cpus == 0 || resources.memory_mib == 0 || resources.disk_gib == 0 {
        return Err(usage("A cell needs at least one CPU, some memory and some disk.", "Give --cpus, --memory and --disk a number above 0."));
    }
    Ok(CellSpec {
        name,
        kind,
        parent: parent.map(|p| p.spec.name.clone()),
        wall,
        resources,
        ports: loopback_ports(&args.ports),
        mounts: Vec::new(),
        // A process cell has no network, so it is always sealed.
        sealed: args.sealed || parent.is_some_and(|p| p.spec.sealed) || kind_is_process,
        network: args.network.as_deref().map(str::parse).transpose().map_err(|e: adytum::Error| usage(format!("{e}."), "Write a network name like net-home: a-z, 0-9 and -."))?,
        clone_from: None,
    })
}

/// The switches only a Lima cell takes.
fn lima_flags(args: &CreateArgs) -> Result<(), Failure> {
    for (flag, given) in [
        ("containers", args.containers),
        ("nested-virtualization", args.nested_virtualization),
        ("desktop", args.desktop),
        ("bubblewrap", args.bubblewrap),
        ("microsandbox", args.microsandbox),
        ("firecracker", args.firecracker),
    ] {
        if given {
            return Err(usage(format!("--{flag} is for a Lima cell."), format!("Leave --{flag} out, or make a Lima cell.")));
        }
    }
    Ok(())
}

fn loopback_ports(ports: &[(u16, u16)]) -> Vec<Port> {
    let loopback = std::net::IpAddr::from([127, 0, 0, 1]);
    ports.iter().map(|&(host, guest)| Port { guest, host, bind: loopback }).collect()
}

fn kind_text(kind: &Kind) -> Value {
    serde_json::to_value(kind.name()).unwrap_or(Value::Null)
}

async fn create(ctx: &Context, err: &mut dyn Write, args: &CreateArgs) -> Result<Done, Failure> {
    let name = args.name.parse::<CellName>()?;
    let parent = args.parent.as_deref().map(str::parse::<CellName>).transpose()?;
    // Checked before the ledger is opened, so a wrong line leaves no trace.
    if parent.is_none() {
        spec_from(args, name.clone(), None)?;
    }
    let session = Session::open(ctx, err).await?;
    let parent = match &parent {
        Some(p) => Some(session.cells.get(p)?),
        None => None,
    };
    let spec = spec_from(args, name, parent.as_ref())?;
    let id = session.cells.create(&spec).await?;
    let sealed = if spec.sealed { ", sealed" } else { "" };
    let inside = spec.parent.as_ref().map(|p| format!(" in {p}")).unwrap_or_default();
    Ok(session.done(
        json!({ "name": spec.name, "id": id.to_string(), "state": CellState::Stopped, "wall": spec.wall, "sealed": spec.sealed, "kind": kind_text(&spec.kind), "parent": spec.parent, "isolation": spec.isolation() }),
        format!("created {}{inside} ({}{sealed}); start it with `adytum start {}`", spec.name, spec.wall, spec.name),
    ))
}

/// A published host port is the source's alone, so the copy gets only the
/// ports asked for.
async fn clone(ctx: &Context, err: &mut dyn Write, from: &CellName, to: CellName, wall: Option<Wall>, ports: &[(u16, u16)]) -> Result<Done, Failure> {
    let session = Session::open(ctx, err).await?;
    let source = session.recorded(from)?;
    let spec = CellSpec { name: to, wall: wall.unwrap_or_else(|| source.wall.clone()), ports: loopback_ports(ports), clone_from: Some(from.clone()), ..source };
    session.cells.create(&spec).await?;
    Ok(session.done(
        json!({ "name": spec.name, "state": CellState::Stopped, "wall": spec.wall, "sealed": spec.sealed, "cloned_from": from }),
        format!("cloned {from} to {} ({}); start it with `adytum start {}`", spec.name, spec.wall, spec.name),
    ))
}

fn limit(seconds: Option<u32>) -> Option<Duration> {
    seconds.map(|s| Duration::from_secs(u64::from(s)))
}

/// Input that is not a terminal is forwarded to the command through a
/// stream, and its output is written as it comes. The exit code is the
/// command's own, or 1 when it did not exit by itself. A command that
/// passes `limit` takes its cell with it: a program it started may have
/// left its process group, and only a stop ends every one.
#[expect(clippy::too_many_arguments, reason = "one command's options, read once")]
async fn exec(ctx: &Context, name: &str, argv: &[String], root: bool, limit: Option<Duration>, out: &mut dyn Write, err: &mut dyn Write, json: bool) -> Result<Done, Failure> {
    let name = name.parse::<CellName>()?;
    let session = Session::open(ctx, err).await?;
    let driver = session.cells.driver_of(&name)?;
    let input = ctx.input.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    let ran = match input {
        Some(input) => forward(&*driver, &name, argv, root, limit, input, if json { None } else { Some((&mut *out, &mut *err)) }).await,
        None => driver.exec(&name, argv, ExecOpts { root, deadline: limit, ..ExecOpts::default() }).await,
    };
    let why = match &ran {
        Ok(output) if output.timed_out => Some("ran past its limit"),
        Err(e) if lost(e) => Some("was lost sight of before its limit"),
        _ => None,
    };
    if let (Some(why), Some(_)) = (why, limit) {
        if let Err(e) = session.cells.stop(&name).await {
            let _ = writeln!(err, "adytum: the command {why}, and {name} could not be stopped, so what the command started may still run.");
            return Err(e.into());
        }
        if ran.is_err() {
            let _ = writeln!(err, "adytum: the command {why}, so {name} was stopped, with everything that ran in it.");
        }
    }
    let output = ran?;
    let over = limit.filter(|_| output.timed_out);
    let exit = match (output.success(), output.status) {
        (true, _) => 0,
        (false, Some(code)) if code != 0 => code,
        _ => 1,
    };
    if json {
        let status = output.status;
        let mut done =
            session.done(json!({ "name": name, "status": status, "timed_out": over.is_some(), "stdout": output.stdout_lossy(), "stderr": output.stderr_lossy() }), String::new());
        done.exit = exit;
        return Ok(done);
    }
    let _ = out.write_all(&output.stdout);
    let _ = err.write_all(&output.stderr);
    if let Some(limit) = over {
        let _ = writeln!(err, "adytum: the command ran past its limit of {} s, so {name} was stopped, with everything that ran in it.", limit.as_secs());
    } else if exit != 0 {
        let how = output.status.map_or_else(|| "was stopped".to_owned(), |s| format!("exited with status {s}"));
        let _ = writeln!(err, "adytum: the command {how}.");
    }
    Ok(Done { json: json!({}), text: String::new(), exit })
}

/// Whether `e` ended only this machine's side of a command, as when its
/// output was too much or its stream broke: nobody would be left to keep its
/// limit. Any other error came before the command started.
fn lost(e: &adytum::Error) -> bool {
    matches!(e, adytum::Error::Tool { status: None, .. } | adytum::Error::Child { .. } | adytum::Error::Io { .. })
}

/// Runs `argv` on a stream: `input` goes to its stdin, and its stdout and
/// stderr go to `shown` as they come, or into the returned output when
/// `shown` is `None`. `limit` counts from the start, whatever the command
/// does with its input and output.
async fn forward(
    driver: &dyn adytum::Driver,
    name: &CellName,
    argv: &[String],
    root: bool,
    limit: Option<Duration>,
    mut input: Box<dyn tokio::io::AsyncRead + Send + Unpin>,
    shown: Option<(&mut dyn Write, &mut dyn Write)>,
) -> Result<adytum::exec::Output, adytum::Error> {
    /// For a command that was killed to be seen to end; the stop of its cell
    /// waits for no more.
    const END: Duration = Duration::from_secs(5);
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let started = tokio::time::Instant::now();
    let mut duplex = driver.stream(name, argv, ExecOpts { root, ..ExecOpts::default() }).await?;
    let (mut out, mut err) = shown.map_or((None, None), |(o, e)| (Some(o), Some(e)));
    let mut errors = if err.is_some() { duplex.take_stderr() } else { None };
    let (mut from, mut to) = tokio::io::split(duplex);
    // A command that stops reading early closes the pipe; that is its business.
    let feed = async {
        let _ = tokio::io::copy(&mut input, &mut to).await;
        let _ = to.shutdown().await;
    };
    let mut kept = Vec::new();
    let drain = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = from.read(&mut buf).await.map_err(|source| adytum::Error::Io { what: "read the command's output", source })?;
            if n == 0 {
                return Ok::<(), adytum::Error>(());
            }
            match out.as_mut() {
                Some(out) => {
                    let _ = out.write_all(&buf[..n]);
                    let _ = out.flush();
                }
                None => kept.extend_from_slice(&buf[..n]),
            }
        }
    };
    let show_errors = async {
        let (Some(chunks), Some(err)) = (errors.as_mut(), err.as_mut()) else { return };
        while let Some(chunk) = chunks.recv().await {
            let _ = err.write_all(&chunk);
            let _ = err.flush();
        }
    };
    // The command's output ending is the end, as with ssh: input that never
    // closes, such as a script's inherited stdin, must not hold it open.
    let mut timed_out = false;
    let drained = {
        let work = async { tokio::join!(drain, show_errors).0 };
        let time_up = async {
            match limit {
                Some(limit) => tokio::time::sleep(limit).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(feed, work, time_up);
        let mut fed = false;
        loop {
            tokio::select! {
                drained = &mut work => break drained,
                () = &mut feed, if !fed => fed = true,
                () = &mut time_up => {
                    timed_out = true;
                    break Ok(());
                }
            }
        }
    };
    let mut duplex = from.unsplit(to);
    // A command may close its output and go on.
    let left = limit.map(|limit| limit.saturating_sub(started.elapsed()));
    let mut output = match left {
        _ if timed_out => {
            duplex.kill();
            tokio::time::timeout(END, duplex.finish()).await.ok().and_then(Result::ok).unwrap_or_default()
        }
        Some(left) => tokio::time::timeout(left, duplex.finish()).await.unwrap_or_else(|_| {
            timed_out = true;
            Ok(adytum::exec::Output::default())
        })?,
        None => duplex.finish().await?,
    };
    output.timed_out |= timed_out;
    drained?;
    output.stdout = kept;
    Ok(output)
}

/// How long an opened window has to connect.
const CONNECT_WAIT: Duration = Duration::from_secs(300);

/// Prints where to connect and the password, then carries connections until
/// interrupted, or with `--open` until the window is closed. With `--json` the one object comes first, so a script can
/// read it while the view runs.
async fn view(ctx: &Context, name: &str, open: bool, out: &mut dyn Write, err: &mut dyn Write, json: bool) -> Result<Done, Failure> {
    let name = name.parse::<CellName>()?;
    let session = Session::open(ctx, err).await?;
    if open && session.cells.get(&name)?.state == CellState::Stopped {
        let _ = writeln!(err, "adytum: starting {name}.");
        MacClipboard::new().tell(&format!("Starting {name}. Its window opens in a moment.")).await;
        session.cells.start(&name).await?;
    }
    let view = match View::open(session.cells.driver_of(&name)?, name.clone()).await {
        Err(adytum::Error::Refused(r)) if open && r.code == RefusalCode::ScreenInUse && View::front().await => {
            return Ok(session.done(json!({ "name": name, "already_open": true }), format!("{name}: its window was already open")));
        }
        other => other?,
    };
    let line = if open {
        if let Err(e) = view.show().await {
            let _ = view.close().await;
            return Err(e.into());
        }
        let opened = json!({ "name": name, "url": view.url(), "address": view.address().to_string(), "signed_in": true });
        if json {
            opened.to_string()
        } else {
            format!("{name}: Screen Sharing is opening {}; close its window or press Ctrl-C to end", view.url())
        }
    } else {
        let opened = json!({ "name": name, "url": view.url(), "address": view.address().to_string(), "secret": view.secret() });
        if json {
            opened.to_string()
        } else {
            format!("{name}: {} (password {}); Ctrl-C to close", view.url(), view.secret())
        }
    };
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
    let watched = if open {
        tokio::select! {
            () = until_interrupted() => Watched::Closed,
            watched = view.watch(CONNECT_WAIT, None) => watched,
        }
    } else {
        until_interrupted().await;
        Watched::Closed
    };
    view.close().await?;
    if watched == Watched::NeverConnected {
        return Err(adytum::Error::Tool { what: "open the window".to_owned(), status: None, stderr: "Screen Sharing did not connect within 5 minutes.".to_owned() }.into());
    }
    Ok(Done { json: Value::Null, text: String::new(), exit: 0 })
}

/// Says where the proxy is and what it lets through, then carries the
/// cell's connections until interrupted. As with a view, `--json`'s one
/// object comes first.
#[expect(clippy::too_many_arguments, reason = "each is one option of the command")]
async fn egress(
    ctx: &Context,
    name: &str,
    allow: &[String],
    allow_model_api: bool,
    proxy_port: Option<u16>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    json: bool,
) -> Result<Done, Failure> {
    use adytum::egress::{Allowlist, Destination, Egress, PORT};
    let name = name.parse::<CellName>()?;
    let entries = allow.iter().map(|a| a.parse::<Destination>()).collect::<Result<Vec<_>, _>>()?;
    let list = Allowlist::new(entries, allow_model_api).map_err(adytum::Error::from)?;
    let session = Session::open(ctx, err).await?;
    let spec = session.recorded(&name)?;
    // Before a driver is asked for, so a refusal never depends on one.
    adytum::egress::check_cell(&spec)?;
    let allowed: Vec<String> = list.entries().iter().map(ToString::to_string).collect();
    let mut route = Egress::open(session.cells.driver_of(&name)?, &spec, list, &ctx.home, proxy_port.unwrap_or(PORT)).await?;
    let log = Egress::denials_path(&ctx.home, &name);
    let line = if json {
        json!({ "name": name, "proxy": route.url(), "allow": allowed, "denials": log }).to_string()
    } else {
        let reach = if allowed.is_empty() { "nothing (no --allow)".to_owned() } else { allowed.join(", ") };
        format!("{name}: HTTPS_PROXY={} reaches {reach}; refusals go to {}; Ctrl-C to close", route.url(), log.display())
    };
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
    tokio::select! {
        () = until_interrupted() => Ok(Done { json: Value::Null, text: String::new(), exit: 0 }),
        why = route.closed() => Err(why.into()),
    }
}

fn app(name: &str, label: Option<&str>) -> Result<Done, Failure> {
    let name = name.parse::<CellName>()?;
    if std::env::consts::OS != "macos" {
        return Err(adytum::Error::Unsupported { what: format!("making an app on {}", std::env::consts::OS) }.into());
    }
    let adytum = std::env::current_exe().map_err(|source| Failure::from(adytum::Error::Io { what: "find the adytum program", source }))?;
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| usage("There is no HOME to put the app in.", "Set HOME."))?;
    let own = std::env::var_os("ADYTUM_HOME").map(PathBuf::from);
    let app = App::new(&name, label, &adytum, own.as_deref())?.write(&home.join("Applications"))?;
    Ok(Done::new(json!({ "name": name, "app": app }), format!("made {}", app.display())))
}

async fn until_interrupted() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// `<name>:<path>` is a path inside a cell; anything else is on the host,
/// a Windows path such as `C:\work` among them, since no cell's name is one
/// letter.
fn guest_side(side: &str) -> Option<(&str, &str)> {
    let (name, path) = side.split_once(':')?;
    let drive = name.len() == 1 && name.chars().all(|c| c.is_ascii_alphabetic());
    (!name.is_empty() && !drive && !name.contains(['/', '\\'])).then_some((name, path))
}

fn absolute(path: &str) -> Result<PathBuf, Failure> {
    let path = Path::new(path);
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let cwd = std::env::current_dir().map_err(|source| Failure::from(adytum::Error::Io { what: "read the current folder", source }))?;
    Ok(cwd.join(path))
}

async fn copy(ctx: &Context, err: &mut dyn Write, src: &str, dst: &str, owner: Option<&str>) -> Result<Done, Failure> {
    let (name, to_cell) = match (guest_side(src), guest_side(dst)) {
        (None, Some((name, _))) => (name.parse::<CellName>()?, true),
        (Some((name, _)), None) => (name.parse::<CellName>()?, false),
        (Some(_), Some(_)) => return Err(usage("Both sides are paths inside cells.", "Copy through the host in two steps.")),
        (None, None) => return Err(usage("Neither side is a path inside a cell.", "Write one side as <name>:<absolute path>; start a host path with ./ if it holds a colon.")),
    };
    if owner.is_some() && !to_cell {
        return Err(usage("--owner is for a copy into a cell.", "Leave --owner out when copying out of a cell."));
    }
    let owner = owner.map(str::parse::<GuestUser>).transpose()?;
    let session = Session::open(ctx, err).await?;
    let lima = matches!(session.recorded(&name)?.kind, Kind::Lima(_));
    let driver = session.cells.driver_of(&name)?;
    if to_cell {
        let given = guest_side(dst).map_or("", |(_, p)| p);
        let path = if given.is_empty() {
            let file = Path::new(src)
                .file_name()
                .and_then(|f| f.to_str())
                .ok_or_else(|| usage(format!("{src} has no file name to keep."), "Give the path in the cell after the colon."))?;
            in_home(lima, &format!("Inbox/{file}"))?
        } else {
            in_home(lima, given)?
        };
        driver.copy_in(&name, &absolute(src)?, &path, owner.as_ref()).await?;
        return Ok(session.done(json!({ "from": src, "to": format!("{name}:{path}") }), format!("copied {src} to {name}:{path}")));
    }
    let path = in_home(lima, guest_side(src).map_or("", |(_, p)| p))?;
    driver.copy_out(&name, &path, &absolute(dst)?).await?;
    Ok(session.done(json!({ "from": format!("{name}:{path}"), "to": dst }), format!("copied {name}:{path} to {dst}")))
}

/// A path in a cell: absolute as given, or in a Lima cell under the cell's
/// user's home, such as `Downloads/a.pdf`.
fn in_home(lima: bool, path: &str) -> Result<String, Failure> {
    if path.starts_with('/') {
        return Ok(path.to_owned());
    }
    if !lima {
        return Err(usage(format!("{path:?} is not an absolute path."), "Give the absolute path in the cell; paths under the home are for Lima cells."));
    }
    if path.is_empty() || path.split('/').any(|part| part == "..") {
        return Err(usage(format!("{path:?} is not a path under the cell's home."), "Give a path such as Downloads/a.pdf, without .. in it."));
    }
    Ok(format!("{}/{path}", adytum::lima::CELL_HOME))
}

/// Starts `argv` in a Lima cell as a systemd unit of its own and returns,
/// for a program that keeps running, such as a browser or a clipboard
/// owner: a plain `exec` waits until every process holding its output ends.
async fn detached(ctx: &Context, name: &str, argv: &[String], root: bool, limit: Option<Duration>, err: &mut dyn Write) -> Result<Done, Failure> {
    let name = name.parse::<CellName>()?;
    let session = Session::open(ctx, err).await?;
    let Kind::Lima(options) = session.recorded(&name)?.kind else {
        return Err(adytum::Error::Unsupported { what: format!("--detach in {name}, which is not a Lima cell") }.into());
    };
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let unit = format!("adytum-run-{:08x}", nanos ^ std::process::id().rotate_left(16));
    let mut line: Vec<String> = ["systemd-run", "--collect", "--quiet", "--unit", &unit].iter().map(|s| (*s).to_owned()).collect();
    if !root {
        let home = format!("HOME={}", adytum::lima::CELL_HOME);
        line.extend(["--uid", "cell", "--gid", "cell", "--working-directory", adytum::lima::CELL_HOME, "--setenv", &home].iter().map(|s| (*s).to_owned()));
    }
    // systemd ends every process of the unit then, those that left the
    // command's process group too.
    if let Some(limit) = limit {
        line.extend(["-p".to_owned(), format!("RuntimeMaxSec={}", limit.as_secs()), "-p".to_owned(), "TimeoutStopSec=5".to_owned()]);
    }
    if options.desktop {
        line.extend(["--setenv".to_owned(), format!("DISPLAY={}", adytum::lima::DISPLAY)]);
    }
    line.push("--".to_owned());
    line.extend(argv.iter().cloned());
    let driver = session.cells.driver_of(&name)?;
    let output = driver.exec(&name, &line, ExecOpts::root()).await?;
    if !output.success() {
        return Err(adytum::Error::Tool { what: "systemd-run".to_owned(), status: output.status, stderr: output.stderr_lossy().trim().to_owned() }.into());
    }
    Ok(session.done(
        json!({ "name": name, "unit": unit }),
        format!("started {unit} in {name}; `adytum exec --root {name} -- journalctl -u {unit}` shows its output, `systemctl stop {unit}` stops it"),
    ))
}

/// What came on stdin, or `None` when stdin is a terminal.
async fn read_input(ctx: &Context) -> Result<Option<Vec<u8>>, Failure> {
    use tokio::io::AsyncReadExt;
    let input = ctx.input.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    let Some(mut input) = input else { return Ok(None) };
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes).await.map_err(|source| adytum::Error::Io { what: "read stdin", source })?;
    Ok(Some(bytes))
}

pub(crate) async fn desktop_of(session: &Session, name: &CellName) -> Result<Desktop, Failure> {
    Ok(Desktop::open(session.cells.driver_of(name)?, name.clone()).await?)
}

fn point(x: u32, y: u32) -> Result<Point, Failure> {
    Ok(Point::new(x, y)?)
}

async fn screen(ctx: &Context, name: &str, action: ScreenAction, shared: bool, out: &mut dyn Write, err: &mut dyn Write, json: bool) -> Result<Done, Failure> {
    let name = name.parse::<CellName>()?;
    let session = Session::open(ctx, err).await?;
    let desktop = desktop_of(&session, &name).await?;
    let (value, text) = match action {
        ScreenAction::Shot(file) => {
            let png = desktop.shot().await?;
            if file == "-" {
                if json {
                    return Err(usage("A screenshot to stdout is the PNG itself.", "Leave --json out, or give a file."));
                }
                let _ = out.write_all(&png);
                return Ok(Done { json: json!({}), text: String::new(), exit: 0 });
            }
            let path = absolute(&file)?;
            std::fs::write(&path, &png).map_err(|source| adytum::Error::Io { what: "write the screenshot", source })?;
            (json!({ "path": path, "bytes": png.len() }), format!("saved {}", path.display()))
        }
        ScreenAction::Click { x, y, button, double } => {
            let button: Button = button.parse()?;
            desktop.click(point(x, y)?, button, if double { 2 } else { 1 }, shared).await?;
            (json!({ "clicked": [x, y] }), format!("clicked {x},{y}"))
        }
        ScreenAction::Move { x, y } => {
            desktop.move_to(point(x, y)?, shared).await?;
            (json!({ "moved": [x, y] }), format!("moved to {x},{y}"))
        }
        ScreenAction::Drag { from, to } => {
            desktop.drag(point(from.0, from.1)?, point(to.0, to.1)?, shared).await?;
            (json!({ "dragged": [from, to] }), format!("dragged {},{} to {},{}", from.0, from.1, to.0, to.1))
        }
        ScreenAction::Scroll { x, y, direction, ticks } => {
            let direction: Direction = direction.parse()?;
            desktop.scroll(point(x, y)?, direction, ticks, shared).await?;
            (json!({ "scrolled": ticks }), format!("scrolled {ticks}"))
        }
        ScreenAction::Key(chords) => {
            desktop.key(&chords, shared).await?;
            (json!({ "keys": chords }), format!("pressed {}", chords.join(" ")))
        }
        ScreenAction::Type => {
            let bytes = read_input(ctx)
                .await?
                .ok_or_else(|| usage("`adytum screen type` types what comes on stdin.", "Pipe the text in: printf %s 'text' | adytum screen <name> type."))?;
            let text = String::from_utf8(bytes).map_err(|_| usage("The text on stdin is not UTF-8.", "Give it UTF-8 text."))?;
            desktop.type_text(&text, shared).await?;
            (json!({ "typed": text.chars().count() }), format!("typed {} characters", text.chars().count()))
        }
        ScreenAction::Wait { timeout_s } => {
            let settled = desktop.wait(Duration::from_secs(1), Duration::from_secs(u64::from(timeout_s))).await?;
            (json!({ "settled": settled }), if settled { "the screen is still".to_owned() } else { format!("the screen was still changing after {timeout_s} s") })
        }
        ScreenAction::Status => {
            let viewers = desktop.viewers().await?;
            let text = if viewers == 0 { "no one is viewing the screen".to_owned() } else { format!("{viewers} viewer(s) connected: a person is using the screen") };
            (json!({ "viewers": viewers }), text)
        }
        ScreenAction::Setup => {
            desktop.setup().await?;
            (json!({ "setup": true }), format!("{name} has its window manager, screen tools, Inbox and Downloads"))
        }
    };
    Ok(session.done(value, text))
}

/// Actions that need arguments: when the line gives none, they come on stdin.
const BROWSER_NEEDS_ARGS: [&str; 10] = ["open", "go", "eval", "fill", "select", "focus", "click", "hover", "type", "wait"];

async fn browser(ctx: &Context, name: &str, action: &str, args: Option<String>, shared: bool, timeout_s: u32, err: &mut dyn Write) -> Result<Done, Failure> {
    let name = name.parse::<CellName>()?;
    let shape = "Give the arguments as one JSON object, such as '{\"ref\":\"e12\"}', after the action or on stdin.";
    let text = match args {
        Some(text) => Some(text),
        None if BROWSER_NEEDS_ARGS.contains(&action) => {
            let bytes = read_input(ctx).await?.ok_or_else(|| usage(format!("`adytum browser {action}` needs its arguments."), shape))?;
            Some(String::from_utf8(bytes).map_err(|_| usage("The arguments on stdin are not UTF-8.", shape))?)
        }
        None => None,
    };
    let args: Value = match text.as_deref().map(str::trim) {
        None | Some("") => json!({}),
        Some(t) => serde_json::from_str(t).map_err(|e| usage(format!("The arguments are not JSON: {e}."), shape))?,
    };
    if !args.is_object() {
        return Err(usage("The arguments must be a JSON object.", shape));
    }
    let session = Session::open(ctx, err).await?;
    let desktop = desktop_of(&session, &name).await?;
    if action == "setup" {
        desktop.hand_setup().await?;
        return Ok(session.done(json!({ "name": name, "setup": true }), format!("{name} has the Adytum hand; it loads when Firefox next starts")));
    }
    let mut result = desktop.browser(action, &args, Duration::from_secs(u64::from(timeout_s)), shared).await?;
    if action == "screenshot" {
        if let Some(file) = args["file"].as_str() {
            let png = adytum::lima::desktop::hand::png_of(&result)?;
            let path = absolute(file)?;
            std::fs::write(&path, &png).map_err(|source| adytum::Error::Io { what: "write the screenshot", source })?;
            result["png"] = json!(path);
        }
    }
    let text = serde_json::to_string_pretty(&result).unwrap_or_default();
    Ok(session.done(json!({ "name": name, "action": action, "result": result }), text))
}

async fn clipboard(ctx: &Context, name: &str, action: ClipboardAction, out: &mut dyn Write, err: &mut dyn Write, json: bool) -> Result<Done, Failure> {
    let name = name.parse::<CellName>()?;
    let session = Session::open(ctx, err).await?;
    let desktop = desktop_of(&session, &name).await?;
    match action {
        ClipboardAction::Set { pastes, seconds } => {
            let text =
                read_input(ctx).await?.ok_or_else(|| usage("`adytum clipboard set` reads the text from stdin.", "Pipe it in, such as pbpaste | adytum clipboard <name> set."))?;
            let _ = writeln!(err, "adytum: the clipboard of {name} holds the text for {pastes} paste(s) or {seconds} s; paste it in the cell now.");
            let _ = err.flush();
            desktop.serve_clipboard(text, pastes, seconds).await?;
            Ok(session.done(json!({ "name": name, "cleared": true }), "the clipboard is empty again".to_owned()))
        }
        ClipboardAction::Get => {
            let text = desktop.clipboard().await?;
            if json {
                return Ok(session.done(json!({ "name": name, "text": String::from_utf8_lossy(&text) }), String::new()));
            }
            let _ = out.write_all(&text);
            Ok(Done { json: json!({}), text: String::new(), exit: 0 })
        }
        ClipboardAction::Clear => {
            desktop.clear_clipboard().await?;
            Ok(session.done(json!({ "name": name, "cleared": true }), "cleared".to_owned()))
        }
    }
}

async fn list(ctx: &Context, err: &mut dyn Write) -> Result<Done, Failure> {
    let session = Session::open(ctx, err).await?;
    let cells = session.cells.list()?;
    let rows: Vec<Value> =
        cells.iter().map(|c| json!({ "name": c.spec.name, "state": c.state, "wall": c.spec.wall, "kind": kind_text(&c.spec.kind), "parent": c.spec.parent, "sealed": c.spec.sealed, "isolation": c.spec.isolation() })).collect();
    let mut lines = Vec::new();
    tree(&cells, None, 0, &mut lines);
    for name in &session.report.unrecorded {
        lines.push(format!("{name}  (not recorded by adytum; left alone)"));
    }
    let text = if lines.is_empty() { "no cells".to_owned() } else { lines.join("\n") };
    Ok(session.done(json!({ "cells": rows }), text))
}

/// Each cell, then the cells inside it two spaces further in.
fn tree(cells: &[Cell], parent: Option<&CellName>, depth: usize, lines: &mut Vec<String>) {
    for cell in cells.iter().filter(|c| c.spec.parent.as_ref() == parent) {
        let text = |v: Value| v.as_str().map(str::to_owned).unwrap_or_default();
        let (state, kind) = (text(serde_json::to_value(cell.state).unwrap_or(Value::Null)), text(kind_text(&cell.spec.kind)));
        let boundary = text(serde_json::to_value(cell.spec.isolation().boundary).unwrap_or(Value::Null));
        lines.push(format!("{}{}  {state}  {}  {kind}  {boundary}", "  ".repeat(depth), cell.spec.name, cell.spec.wall));
        if depth < 8 {
            tree(cells, Some(&cell.spec.name), depth + 1, lines);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::guest_side;

    #[test]
    fn a_side_is_in_a_cell_only_when_it_names_one() {
        assert_eq!(guest_side("adytum-a:/home/cell/x"), Some(("adytum-a", "/home/cell/x")));
        for host in ["C:\\Users\\x\\big.bin", "c:/work/x", "./a:b", "dir/a:b", "dir\\a:b", ":x", "plain"] {
            assert_eq!(guest_side(host), None, "{host}");
        }
    }
}
