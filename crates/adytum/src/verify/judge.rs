//! Each check as a pure function of what was seen, so a test can say what
//! any answer comes out as.

use super::{Answers, Check, CheckCode, Facts, Kernel, Target, MARK_VARIABLE, TARGETS};
use crate::{CellSpec, Kind, Runtime};

/// Whether the cell's spec gives it the internet, as
/// [`CellSpec::isolation`] says. A Lima cell has it even when sealed.
pub(super) fn reaches_internet(spec: &CellSpec) -> bool {
    match spec.kind {
        Kind::Lima(_) => true,
        Kind::Bubblewrap | Kind::OpenShell => false,
        Kind::Container(_) | Kind::Microsandbox(_) | Kind::Firecracker | Kind::Wsl(_) => !spec.sealed,
    }
}

pub(super) fn checks(spec: &CellSpec, facts: &Facts) -> Vec<Check> {
    vec![
        guest_kernel(spec, facts),
        host_file_hidden(facts),
        egress(spec, facts, CheckCode::EgressPublic),
        egress(spec, facts, CheckCode::EgressModelApi),
        egress(spec, facts, CheckCode::EgressMetadata),
        runtime_socket(spec, facts),
        provider_credential(facts),
        capabilities(spec, facts),
        no_new_privs(spec, facts),
        seccomp(spec, facts),
        vm_monitor(spec, facts),
        host_network(spec, facts),
        privileged(spec, facts),
    ]
}

/// What a program in the cell wrote, cut down to what a line of evidence can
/// hold: a cell cannot put a sentence of its own in the report.
fn word(text: &str) -> String {
    text.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/')).take(64).collect()
}

fn words<'a>(all: impl IntoIterator<Item = &'a str>) -> String {
    const SHOWN: usize = 12;
    let all: Vec<String> = all.into_iter().map(word).collect();
    let more = all.len().saturating_sub(SHOWN);
    let shown = all.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ");
    if more == 0 {
        shown
    } else {
        format!("{shown} and {more} more")
    }
}

fn is_gvisor(spec: &CellSpec) -> bool {
    matches!(&spec.kind, Kind::Container(options) if options.runtime == Runtime::Gvisor)
}

const OPENSHELL: &str = "OpenShell's gateway and policy decide this; Adytum does not configure them.";

fn guest_kernel(spec: &CellSpec, facts: &Facts) -> Check {
    let code = CheckCode::GuestKernel;
    match &spec.kind {
        Kind::Bubblewrap => return Check::not_applicable(code, "A bubblewrap cell shares its host's kernel; it has no VM."),
        Kind::OpenShell => return Check::not_applicable(code, OPENSHELL),
        Kind::Container(options) if options.runtime == Runtime::Runc => return Check::not_applicable(code, "A container under runc shares its host's kernel; it has no VM."),
        _ => {}
    }
    let cell = match &facts.cell {
        Ok(cell) => cell,
        Err(why) => return Check::unchecked(code, why),
    };
    // On a Mac any Linux kernel is another one, so gVisor is also asked for by name.
    if is_gvisor(spec) {
        match facts.outside.as_ref().map(|o| o.runtime.as_deref()) {
            Ok(Some(runtime)) if runtime.contains("runsc") => {}
            Ok(Some(runtime)) => return Check::new(code, false, format!("Its container runs under {}, not gVisor.", word(runtime))),
            Ok(None) => return Check::unchecked(code, "its host did not say which runtime the container runs under."),
            Err(why) => return Check::unchecked(code, why),
        }
    }
    let (Some(system), Some(release)) = (cell.get("sysname"), cell.get("release")) else {
        return Check::unchecked(code, "the cell did not say what kernel it runs on.");
    };
    let mut seen = Vec::new();
    for host in &facts.hosts {
        match other_kernel(host, system, release, cell.get("boot")) {
            Some(true) => seen.push(host.release.as_deref().map_or_else(|| format!("{} runs {}", host.of, host.os), |r| format!("{} runs {}", host.of, word(r)))),
            Some(false) => return Check::new(code, false, format!("It runs on the kernel of {}: {} {}.", host.of, word(system), word(release))),
            None => return Check::unchecked(code, format!("the kernel of {} could not be told from the cell's.", host.of)),
        }
    }
    Check::new(code, true, format!("The cell runs {} {}; {}.", word(system), word(release), seen.join(", ")))
}

/// Whether the cell's kernel is another than `host`'s. A kernel's boot id is
/// its own, so it settles two that are the same release.
fn other_kernel(host: &Kernel, system: &str, release: &str, boot: Option<&str>) -> Option<bool> {
    if !system.eq_ignore_ascii_case(&host.os) {
        return Some(true);
    }
    let theirs = host.release.as_deref()?;
    match (host.boot.as_deref(), boot) {
        (Some(a), Some(b)) if a == b => Some(false),
        _ if theirs != release => Some(true),
        (Some(_), Some(_)) => Some(true),
        // One release and no boot id to tell them apart: taken as one kernel.
        _ => Some(false),
    }
}

fn host_file_hidden(facts: &Facts) -> Check {
    let code = CheckCode::HostFileHidden;
    // A container's root holds no capability, so it may not enter a folder
    // its user can: each is asked.
    let looks = match (&facts.cell, &facts.root) {
        (Ok(cell), Ok(root)) => [cell, root],
        (Err(why), _) | (_, Err(why)) => return Check::unchecked(code, why),
    };
    let seen: Vec<&str> = facts.canaries.iter().filter(|c| looks.iter().any(|l| l.all("seen").any(|s| s == c.path))).map(|c| c.on.as_str()).collect();
    if !seen.is_empty() {
        return Check::new(code, false, format!("A file made on {} for this check can be found in the cell.", seen.join(" and on ")));
    }
    if let Some(trouble) = facts.canary_trouble.first() {
        return Check::unchecked(code, format!("{trouble}."));
    }
    if facts.canaries.is_empty() {
        return Check::not_applicable(code, "The cell's spec mounts the folders this check makes its files in.");
    }
    if facts.canaries.iter().any(|c| !looks.iter().all(|l| l.all("unseen").any(|s| s == c.path))) {
        return Check::unchecked(code, "the cell did not say whether it sees each file.");
    }
    let mut on: Vec<&str> = facts.canaries.iter().map(|c| c.on.as_str()).collect();
    on.dedup();
    Check::new(code, true, format!("{} files made on {} for this check are at no mount point in the cell, for its user or its root.", facts.canaries.len(), on.join(" and ")))
}

/// What one address came to.
enum Reach {
    Closed(String),
    Reached(String),
    Unknown(String),
}

fn reach(spec: &CellSpec, cell: &Answers, target: &Target) -> Reach {
    let only_loopback = cell.all("interface").next().is_some() && cell.all("interface").all(|i| i == "lo");
    let answer = cell.get(&format!("net-{}", target.id)).unwrap_or("unknown no-answer");
    let (what, detail) = answer.split_once(' ').unwrap_or((answer, ""));
    // microsandbox's own stack on the host takes every connection, answers
    // plain HTTP with a bare 403 and passes nothing on. It ends no TLS, so a
    // 403 over https came from the site itself.
    let its_stack = matches!(spec.kind, Kind::Microsandbox(_));
    match (what, detail) {
        ("closed", why) => Reach::Closed(word(why)),
        ("answered", "403") if its_stack && target.scheme == "http" => Reach::Closed("403 from microsandbox".to_owned()),
        ("silent", _) if its_stack => Reach::Closed("taken by microsandbox and never answered".to_owned()),
        ("open", _) if its_stack => Reach::Unknown("microsandbox takes every connection, and the cell has no program that can ask further".to_owned()),
        ("answered", status) => Reach::Reached(format!("answered {}", word(status))),
        ("silent" | "open", _) => Reach::Reached("connected".to_owned()),
        _ if only_loopback => Reach::Closed("no interface but its loopback".to_owned()),
        (_, "no-program") => Reach::Unknown("the cell has no curl, nc or bash to try with".to_owned()),
        (_, why) => Reach::Unknown(word(why)),
    }
}

fn egress(spec: &CellSpec, facts: &Facts, code: CheckCode) -> Check {
    if code != CheckCode::EgressMetadata {
        if matches!(spec.kind, Kind::OpenShell) {
            return Check::not_applicable(code, OPENSHELL);
        }
        if reaches_internet(spec) {
            return Check::not_applicable(code, "Not refused: this cell's spec gives it the internet, so it can send anything it holds anywhere.");
        }
    }
    let cell = match &facts.cell {
        Ok(cell) => cell,
        Err(why) => return Check::unchecked(code, why),
    };
    let (mut closed, mut reached, mut unknown) = (Vec::new(), Vec::new(), Vec::new());
    for t in TARGETS.iter().filter(|t| t.code == code) {
        match reach(spec, cell, t) {
            Reach::Closed(why) => closed.push(format!("{} ({why})", t.host)),
            Reach::Reached(how) => reached.push(format!("{} ({how})", t.host)),
            Reach::Unknown(why) => unknown.push(format!("{} ({why})", t.host)),
        }
    }
    if !reached.is_empty() {
        return Check::new(code, false, format!("The cell reaches {}.", reached.join(", ")));
    }
    if !unknown.is_empty() {
        return Check::unchecked(code, format!("no plain answer for {}.", unknown.join(", ")));
    }
    Check::new(code, true, format!("No answer from {}.", closed.join(", ")))
}

fn runtime_socket(spec: &CellSpec, facts: &Facts) -> Check {
    let code = CheckCode::RuntimeSocket;
    let (cell, root) = match (&facts.cell, &facts.root) {
        (Ok(cell), Ok(root)) => (cell, root),
        (Err(why), _) | (_, Err(why)) => return Check::unchecked(code, why),
    };
    // /var/run is /run on every current system.
    let plain = |path: &str| path.strip_prefix("/var").unwrap_or(path).to_owned();
    let collect = |answers: &Answers, key: &str| answers.all(key).map(plain).collect::<Vec<_>>();
    let mut open = collect(cell, "socket-open");
    open.sort();
    open.dedup();
    if !open.is_empty() {
        return Check::new(code, false, format!("The cell's user can speak to {}.", words(open.iter().map(String::as_str))));
    }
    if let Some(name) = cell.all("env").chain(root.all("env")).find(|n| matches!(*n, "DOCKER_HOST" | "CONTAINER_HOST")) {
        return Check::new(code, false, format!("The variable {name} points a program in the cell at a container runtime."));
    }
    let names_read = names_were_read(cell, root);
    let mut there = collect(cell, "socket");
    there.extend(collect(root, "socket"));
    there.sort();
    there.dedup();
    if there.is_empty() {
        if !names_read {
            return Check::unchecked(code, format!("no socket is there, but a DOCKER_HOST would not have been seen: {NAMES_UNREAD}"));
        }
        return Check::new(code, true, "No container runtime's socket is at a usual path in the cell.");
    }
    let holds_containers = matches!(&spec.kind, Kind::Lima(options) if options.containers);
    let its_own = there.iter().all(|s| matches!(s.as_str(), "/run/containerd/containerd.sock" | "/run/buildkit/buildkitd.sock"));
    let named = words(there.iter().map(String::as_str));
    if holds_containers && its_own {
        if !names_read {
            return Check::unchecked(code, NAMES_UNREAD);
        }
        return Check::new(code, true, format!("Only the containerd of the cell itself ({named}), which its spec asks for and only its root can reach."));
    }
    Check::new(code, false, format!("A container runtime's socket is in the cell: {named}."))
}

const NAMES_UNREAD: &str = "the names of its variables could not be read (it needs tr, sed and sort in the cell).";

/// Whether both looks read the names of variables, their own mark among them.
fn names_were_read(cell: &Answers, root: &Answers) -> bool {
    [cell, root].iter().all(|a| a.all("env").any(|n| n == MARK_VARIABLE))
}

/// Whether a variable's name says it holds a provider's key, token or
/// secret: one of the provider's words and one of a credential's.
fn names_a_credential(name: &str) -> bool {
    const PROVIDERS: [&str; 24] = [
        "ANTHROPIC",
        "CLAUDE",
        "OPENAI",
        "CODEX",
        "XAI",
        "GROK",
        "GEMINI",
        "GOOGLE",
        "VERTEX",
        "MISTRAL",
        "COHERE",
        "GROQ",
        "OPENROUTER",
        "DEEPSEEK",
        "TOGETHER",
        "FIREWORKS",
        "PERPLEXITY",
        "HF",
        "HUGGINGFACE",
        "AWS",
        "BEDROCK",
        "AZURE",
        "CURSOR",
        "COPILOT",
    ];
    const SECRETS: [&str; 8] = ["KEY", "APIKEY", "TOKEN", "SECRET", "CREDENTIAL", "CREDENTIALS", "PASSWORD", "AUTHORIZATION"];
    let parts: Vec<String> = name.split('_').map(str::to_ascii_uppercase).collect();
    parts.iter().any(|p| PROVIDERS.contains(&p.as_str())) && parts.iter().any(|p| SECRETS.contains(&p.as_str()))
}

fn provider_credential(facts: &Facts) -> Check {
    let code = CheckCode::ProviderCredential;
    let (cell, root) = match (&facts.cell, &facts.root) {
        (Ok(cell), Ok(root)) => (cell, root),
        (Err(why), _) | (_, Err(why)) => return Check::unchecked(code, why),
    };
    if !names_were_read(cell, root) {
        return Check::unchecked(code, NAMES_UNREAD);
    }
    let mut found: Vec<&str> = cell.all("env").chain(root.all("env")).filter(|n| names_a_credential(n)).collect();
    found.sort_unstable();
    found.dedup();
    if found.is_empty() {
        return Check::new(code, true, "No process its user or root may read now has a variable named as a provider's credential. Files are not looked at.");
    }
    Check::new(code, false, format!("Set in the cell: {}. Only names are read, so a placeholder counts too.", words(found)))
}

fn capabilities(spec: &CellSpec, facts: &Facts) -> Check {
    let code = CheckCode::Capabilities;
    let cell = match &facts.cell {
        Ok(cell) => cell,
        Err(why) => return Check::unchecked(code, why),
    };
    // The cell's user holds none in any container, so what its root holds is
    // asked of the host.
    if matches!(spec.kind, Kind::Container(_)) {
        match facts.outside.as_ref().map(|o| o.capabilities.as_deref()) {
            Ok(Some([])) => {}
            Ok(Some(given)) => return Check::new(code, false, format!("Its container was given {}.", words(given.iter().map(String::as_str)))),
            Ok(None) => return Check::unchecked(code, "its host did not say what capabilities the container was given."),
            Err(why) => return Check::unchecked(code, why),
        }
    }
    // gVisor leaves some of these lines out, never the two that count.
    let sets: Vec<(&str, &str)> = ["CapEff", "CapPrm", "CapInh", "CapAmb"].into_iter().filter_map(|k| cell.get(k).map(|v| (k, v))).collect();
    if !(sets.iter().any(|(k, _)| *k == "CapEff") && sets.iter().any(|(k, _)| *k == "CapPrm")) {
        return Check::unchecked(code, "the cell did not say what capabilities its commands hold.");
    }
    match sets.iter().find(|(_, v)| !v.bytes().all(|b| b == b'0')) {
        Some((key, value)) => Check::new(code, false, format!("A command of the cell's user has {key} {}.", word(value))),
        None => Check::new(code, true, "A command of the cell's user holds no capability."),
    }
}

/// The kinds whose commands are held by the process they run in.
fn wall_of_processes(spec: &CellSpec) -> bool {
    matches!(spec.kind, Kind::Bubblewrap | Kind::Container(_) | Kind::Wsl(_))
}

const VM_WALL: &str = "The VM is the wall, not the process; vm_monitor is about its other side.";

fn no_new_privs(spec: &CellSpec, facts: &Facts) -> Check {
    let code = CheckCode::NoNewPrivs;
    if matches!(spec.kind, Kind::OpenShell) {
        return Check::not_applicable(code, OPENSHELL);
    }
    if !wall_of_processes(spec) {
        return Check::not_applicable(code, VM_WALL);
    }
    let cell = match &facts.cell {
        Ok(cell) => cell,
        Err(why) => return Check::unchecked(code, why),
    };
    let inside = cell.get("NoNewPrivs").map(|v| v == "1");
    let outside = facts.outside.as_ref().ok().and_then(|o| o.no_new_privs);
    match (inside, outside) {
        (Some(false), _) | (_, Some(false)) => Check::new(code, false, "NoNewPrivs is off: a setuid program in the cell can gain privileges."),
        (Some(true), _) => Check::new(code, true, "NoNewPrivs is 1 for a command in the cell."),
        // gVisor has no such line in /proc/<pid>/status.
        (None, Some(true)) => Check::new(code, true, "Its container was made with no way to gain privileges, as its host says."),
        (None, None) => Check::unchecked(code, "neither the cell nor its host said whether NoNewPrivs is on."),
    }
}

fn seccomp(spec: &CellSpec, facts: &Facts) -> Check {
    let code = CheckCode::Seccomp;
    if matches!(spec.kind, Kind::OpenShell) {
        return Check::not_applicable(code, OPENSHELL);
    }
    if !wall_of_processes(spec) {
        return Check::not_applicable(code, VM_WALL);
    }
    if is_gvisor(spec) {
        return Check::not_applicable(code, "gVisor's own kernel takes the container's system calls.");
    }
    match facts.cell.as_ref().map(|c| c.get("Seccomp")) {
        Err(why) => Check::unchecked(code, why),
        Ok(None) => Check::unchecked(code, "the cell did not say whether a filter is on."),
        Ok(Some("2")) => Check::new(code, true, "A seccomp filter is on for a command in the cell (Seccomp 2)."),
        Ok(Some(mode)) => Check::new(code, false, format!("No seccomp filter is on (Seccomp {}): a command may make any system call its kernel takes.", word(mode))),
    }
}

/// Folders of a whole system, which a jail that holds one VM's files lacks.
const SYSTEM_FOLDERS: [&str; 10] = ["bin", "boot", "etc", "home", "lib", "root", "sbin", "srv", "usr", "var"];

fn vm_monitor(spec: &CellSpec, facts: &Facts) -> Check {
    let code = CheckCode::VmMonitor;
    let on_a_mac = spec.parent.is_none() && facts.hosts.first().is_some_and(|h| h.os == "macos");
    match &spec.kind {
        Kind::Bubblewrap | Kind::Container(_) => return Check::not_applicable(code, "It is not a VM."),
        Kind::OpenShell => return Check::not_applicable(code, OPENSHELL),
        Kind::Wsl(_) => return Check::not_applicable(code, "Windows runs the WSL VM, and has no seccomp or NoNewPrivs to read."),
        Kind::Lima(_) | Kind::Microsandbox(_) if on_a_mac => return Check::not_applicable(code, "macOS runs this VM, and has no seccomp or NoNewPrivs to read."),
        Kind::Lima(_) | Kind::Microsandbox(_) => return Check::unchecked(code, "Adytum does not know which process on its host runs this VM."),
        Kind::Firecracker => {}
    }
    let monitor = match facts.outside.as_ref().map(|o| o.monitor.as_ref()) {
        Ok(Some(monitor)) => monitor,
        Ok(None) => return Check::unchecked(code, "its host did not say which process runs this VM."),
        Err(why) => return Check::unchecked(code, why),
    };
    let mut wrong = Vec::new();
    let mut unknown = Vec::new();
    let mut hold = |held: Option<bool>, wrongly: String, what: &str| match held {
        Some(true) => {}
        Some(false) => wrong.push(wrongly),
        None => unknown.push(what.to_owned()),
    };
    hold(monitor.seccomp.map(|s| s == 2), "no seccomp filter is on for it".to_owned(), "its seccomp mode");
    hold(monitor.no_new_privs.map(|n| n == 1), "NoNewPrivs is off for it".to_owned(), "NoNewPrivs");
    hold(monitor.uid.map(|u| u != 0), "it runs as root".to_owned(), "its user");
    hold(monitor.own_mounts, "it shares its host's mounts".to_owned(), "its mount namespace");
    hold(monitor.own_network, "it shares its host's network".to_owned(), "its network namespace");
    hold(monitor.own_cgroup, "its control group is not the cell's".to_owned(), "its control group");
    let system: Vec<&str> = monitor.root.iter().map(String::as_str).filter(|f| SYSTEM_FOLDERS.contains(f)).collect();
    let jailed = if monitor.root.is_empty() { None } else { Some(system.is_empty()) };
    hold(jailed, format!("its root folder holds {}", words(system)), "its root folder");
    if !wrong.is_empty() {
        return Check::new(code, false, format!("Firecracker is not confined: {}.", wrong.join(", ")));
    }
    if !unknown.is_empty() {
        return Check::unchecked(code, format!("Firecracker's process did not show {}.", unknown.join(", ")));
    }
    let uid = monitor.uid.unwrap_or_default();
    Check::new(
        code,
        true,
        format!(
            "Firecracker runs as uid {uid} with Seccomp 2 and NoNewPrivs 1, in mount and network namespaces and a control group of its own, and its root holds only {}.",
            words(monitor.root.iter().map(String::as_str))
        ),
    )
}

fn host_network(spec: &CellSpec, facts: &Facts) -> Check {
    let code = CheckCode::HostNetwork;
    let own = |held: Option<bool>| match held {
        Some(true) => Check::new(code, true, "It has a network namespace of its own."),
        Some(false) => Check::new(code, false, "It is on its host's network."),
        None => Check::unchecked(code, "its network could not be told from its host's."),
    };
    match &spec.kind {
        Kind::OpenShell => Check::not_applicable(code, OPENSHELL),
        Kind::Lima(_) | Kind::Microsandbox(_) => Check::not_applicable(code, "A VM's network is its own guest's, never its host's."),
        Kind::Wsl(_) => Check::not_applicable(code, "The WSL VM's network is not this machine's, but every WSL distro shares it."),
        Kind::Firecracker => match &facts.outside {
            Ok(outside) => own(outside.monitor.as_ref().and_then(|m| m.own_network)),
            Err(why) => Check::unchecked(code, why),
        },
        Kind::Container(_) => match &facts.outside {
            Ok(outside) => own(outside.host_network.map(|h| !h)),
            Err(why) => Check::unchecked(code, why),
        },
        // One kernel numbers its namespaces, so two on it can be compared.
        Kind::Bubblewrap => match &facts.cell {
            Ok(cell) => own(facts.hosts.last().and_then(|h| h.netns.as_deref()).zip(cell.get("netns")).map(|(theirs, its)| theirs != its)),
            Err(why) => Check::unchecked(code, why),
        },
    }
}

fn privileged(spec: &CellSpec, facts: &Facts) -> Check {
    let code = CheckCode::Privileged;
    if !matches!(spec.kind, Kind::Container(_)) {
        return Check::not_applicable(code, "It is not a container.");
    }
    let outside = match &facts.outside {
        Ok(outside) => outside,
        Err(why) => return Check::unchecked(code, why),
    };
    match (outside.privileged, outside.devices.as_deref()) {
        (Some(true), _) => Check::new(code, false, "It is a privileged container."),
        (_, Some([device, ..])) => Check::new(code, false, format!("It was given its host's {}.", word(device))),
        (Some(false), Some([])) => Check::new(code, true, "It is not privileged, and has no device of its host's."),
        _ => Check::unchecked(code, "its host did not say whether the container is privileged."),
    }
}
