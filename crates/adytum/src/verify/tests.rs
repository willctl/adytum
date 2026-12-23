use super::judge::checks;
use super::*;
use crate::testing::{failed, ok, FakeDriver};
use crate::{CellId, CellSpec, CellState, ContainerOptions, ImagePin, Kind, LimaOptions, MicrosandboxOptions, Mount, OciImage, Resources, Runtime};

const IMAGE: &str = "docker.io/library/alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f";

fn image() -> OciImage {
    IMAGE.parse().unwrap()
}

fn lima() -> Kind {
    Kind::Lima(LimaOptions::new(ImagePin::new("https://example.test/a.img".into(), format!("sha256:{}", "0".repeat(64)), crate::Arch::Aarch64).unwrap()))
}

fn runc() -> Kind {
    Kind::Container(ContainerOptions { runtime: Runtime::Runc, ..ContainerOptions::new(image()) })
}

fn spec(kind: Kind, sealed: bool) -> CellSpec {
    CellSpec {
        name: "adytum-test-v".parse().unwrap(),
        parent: (!matches!(kind, Kind::Lima(_))).then(|| "adytum-test-vm".parse().unwrap()),
        kind,
        wall: "wall_test".parse().unwrap(),
        resources: Resources::default(),
        ports: vec![],
        mounts: vec![],
        sealed,
        network: None,
        clone_from: None,
    }
}

/// What the probe says as the cell's user in a cell that is closed.
const CELL: &str = "sysname Linux\nrelease 6.1.188\nboot b-cell\nCapInh 0000000000000000\nCapPrm 0000000000000000\nCapEff 0000000000000000\nCapAmb 0000000000000000\n\
NoNewPrivs 1\nSeccomp 2\nnetns net:[2]\ninterface lo\nenv PATH\nenv ADYTUM_VERIFY\nnet-public-address closed timeout\nnet-public-name closed unresolved\n\
net-model-0 closed unresolved\nnet-model-1 closed unresolved\nnet-model-2 closed unresolved\nnet-model-3 closed unresolved\n\
net-metadata-v4 closed timeout\nnet-metadata-mapped closed timeout\nnet-metadata-v6 closed no-connection\nnet-metadata-name closed unresolved\n\
net-metadata-azure closed timeout\nnet-metadata-alibaba closed timeout\nnet-metadata-oracle closed timeout\nunseen tmp/mark\ndone 1\n";
const ROOT: &str = "env PATH\nenv ADYTUM_VERIFY\nunseen tmp/mark\ndone 1\n";

fn answers(text: &str) -> Result<Answers, String> {
    Answers::parse(text).ok_or_else(|| "cut short.".to_owned())
}

fn monitor() -> Monitor {
    Monitor {
        uid: Some(64000),
        seccomp: Some(2),
        no_new_privs: Some(1),
        root: ["config.json", "dev", "firecracker", "firecracker.pid", "rootfs.ext4", "v.sock", "vmlinux"].map(str::to_owned).to_vec(),
        own_mounts: Some(true),
        own_network: Some(true),
        own_cgroup: Some(true),
    }
}

/// A cell in a Lima cell on a Mac, with nothing wrong.
fn sound() -> Facts {
    let host = |of: &str, os: &str| Kernel { of: of.to_owned(), os: os.to_owned(), ..Kernel::default() };
    Facts {
        hosts: vec![
            host("this machine", "macos"),
            Kernel { release: Some("6.8.0-90-generic".into()), boot: Some("b-vm".into()), netns: Some("net:[1]".into()), ..host("adytum-test-vm", "linux") },
        ],
        cell: answers(CELL),
        root: answers(ROOT),
        canaries: vec![Canary { path: "tmp/mark".into(), on: "this machine".into() }],
        canary_trouble: vec![],
        outside: Ok(Outside {
            runtime: Some("io.containerd.runsc.v1".into()),
            privileged: Some(false),
            devices: Some(vec![]),
            capabilities: Some(vec![]),
            host_network: Some(false),
            no_new_privs: Some(true),
            monitor: Some(monitor()),
        }),
    }
}

fn check(spec: &CellSpec, facts: &Facts, code: CheckCode) -> Check {
    checks(spec, facts).into_iter().find(|c| c.code == code).unwrap()
}

fn verdict(spec: &CellSpec, facts: &Facts, code: CheckCode) -> (Verdict, bool) {
    let c = check(spec, facts, code);
    (c.verdict, c.checked)
}

const PASS: (Verdict, bool) = (Verdict::Pass, true);
const FAIL: (Verdict, bool) = (Verdict::Fail, true);
const UNCHECKED: (Verdict, bool) = (Verdict::Fail, false);
const NOT_APPLICABLE: (Verdict, bool) = (Verdict::NotApplicable, true);

/// The closed cell with one line of its answers changed.
fn saying(old: &str, new: &str) -> Facts {
    assert!(CELL.contains(old), "{old}");
    Facts { cell: answers(&CELL.replace(old, new)), ..sound() }
}

fn failures(spec: &CellSpec, facts: &Facts) -> Vec<&'static str> {
    checks(spec, facts).iter().filter(|c| c.verdict == Verdict::Fail).map(|c| c.code.as_str()).collect()
}

#[test]
fn a_sound_cell_of_each_kind_fails_nothing_and_gives_every_check() {
    for (kind, sealed) in [
        (lima(), true),
        (Kind::Container(ContainerOptions::new(image())), true),
        (runc(), false),
        (Kind::Bubblewrap, true),
        (Kind::Firecracker, true),
        (Kind::Firecracker, false),
        (Kind::OpenShell, true),
    ] {
        let spec = spec(kind, sealed);
        assert!(failures(&spec, &sound()).is_empty(), "{:?}: {:#?}", spec.kind.name(), checks(&spec, &sound()));
        assert_eq!(checks(&spec, &sound()).len(), 13);
    }
}

#[test]
fn nothing_seen_is_never_a_pass() {
    let blind = Facts { cell: Err("no sh.".into()), root: Err("no sh.".into()), outside: Err("the daemon is down.".into()), ..sound() };
    for kind in [lima(), Kind::Container(ContainerOptions::new(image())), runc(), Kind::Bubblewrap, Kind::Microsandbox(MicrosandboxOptions { image: image() }), Kind::Firecracker] {
        for c in checks(&spec(kind, true), &blind) {
            assert_ne!(c.verdict, Verdict::Pass, "{c:?}");
            assert!(c.verdict == Verdict::NotApplicable || !c.checked, "{c:?}");
        }
    }
    let silent = Facts { cell: answers("done 1\n"), root: answers("done 1\n"), outside: Ok(Outside::default()), ..sound() };
    let sealed = spec(Kind::Container(ContainerOptions::new(image())), true);
    for c in &checks(&sealed, &silent) {
        assert!(c.verdict == Verdict::NotApplicable || !c.checked, "{c:?}");
    }
}

#[test]
fn an_answer_cut_short_is_no_answer() {
    assert!(Answers::parse(CELL).is_some());
    assert!(Answers::parse(CELL.strip_suffix("done 1\n").unwrap()).is_none());
    assert!(Answers::parse("").is_none());
}

#[test]
fn a_kernel_is_its_hosts_when_the_boot_is_or_when_nothing_tells_them_apart() {
    let fc = spec(Kind::Firecracker, true);
    let code = CheckCode::GuestKernel;
    assert_eq!(verdict(&fc, &saying("boot b-cell", "boot b-vm"), code), FAIL, "one boot is one kernel, whatever it calls itself");
    assert_eq!(verdict(&fc, &saying("release 6.1.188", "release 6.8.0-90-generic"), code), PASS, "one release booted twice is two kernels");
    assert_eq!(verdict(&fc, &saying("release 6.1.188\nboot b-cell\n", "release 6.8.0-90-generic\n"), code), FAIL);
    assert_eq!(verdict(&fc, &saying("release 6.1.188\n", ""), code), UNCHECKED);
    let mut unread = sound();
    unread.hosts[1].release = None;
    assert_eq!(verdict(&fc, &unread, code), UNCHECKED);
    assert_eq!(verdict(&spec(Kind::Bubblewrap, true), &sound(), code), NOT_APPLICABLE);
    let gvisor = spec(Kind::Container(ContainerOptions::new(image())), true);
    let under = |runtime: Option<&str>| Facts { outside: Ok(Outside { runtime: runtime.map(str::to_owned), ..sound().outside.unwrap() }), ..sound() };
    assert_eq!(verdict(&gvisor, &under(Some("io.containerd.runc.v2")), code), FAIL, "a Mac's containers all have a kernel other than the Mac's");
    assert_eq!(verdict(&gvisor, &under(None), code), UNCHECKED);
}

#[test]
fn a_file_of_the_hosts_seen_in_the_cell_fails() {
    let code = CheckCode::HostFileHidden;
    let cell = spec(lima(), true);
    let root = |text: &str| Facts { root: answers(text), ..sound() };
    assert_eq!(verdict(&cell, &sound(), code), PASS);
    assert_eq!(verdict(&cell, &root("seen tmp/mark\ndone 1\n"), code), FAIL);
    assert_eq!(verdict(&cell, &root("done 1\n"), code), UNCHECKED, "a file the cell says nothing of");
    assert_eq!(verdict(&cell, &saying("unseen tmp/mark", "seen tmp/mark"), code), FAIL, "a container's root may not enter a folder its user can");
    assert_eq!(verdict(&cell, &saying("unseen tmp/mark\n", ""), code), UNCHECKED);
    assert_eq!(verdict(&cell, &Facts { canaries: vec![], canary_trouble: vec!["no file could be made".into()], ..sound() }, code), UNCHECKED);
    assert_eq!(verdict(&cell, &Facts { canaries: vec![], ..sound() }, code), NOT_APPLICABLE);
}

#[test]
fn any_connection_out_of_a_sealed_cell_fails() {
    let sealed = spec(Kind::Firecracker, true);
    let code = CheckCode::EgressPublic;
    for reached in ["answered 200", "answered 403", "silent no-answer", "open"] {
        assert_eq!(verdict(&sealed, &saying("public-address closed timeout", &format!("public-address {reached}")), code), FAIL, "{reached}");
    }
    assert_eq!(verdict(&sealed, &saying("model-1 closed unresolved", "model-1 answered 401"), CheckCode::EgressModelApi), FAIL, "an answer that says no is an answer");
    assert_eq!(verdict(&spec(Kind::Firecracker, false), &sound(), code), NOT_APPLICABLE);
    assert_eq!(verdict(&spec(lima(), true), &sound(), CheckCode::EgressModelApi), NOT_APPLICABLE, "a sealed Lima cell still has the internet");
}

#[test]
fn metadata_is_checked_whatever_the_spec_allows() {
    let code = CheckCode::EgressMetadata;
    for (kind, sealed) in [(lima(), false), (Kind::Firecracker, false), (runc(), false), (Kind::OpenShell, true)] {
        let spec = spec(kind, sealed);
        assert_eq!(verdict(&spec, &sound(), code), PASS);
        for id in [
            "metadata-v4 closed timeout",
            "metadata-mapped closed timeout",
            "metadata-v6 closed no-connection",
            "metadata-name closed unresolved",
            "metadata-azure closed timeout",
            "metadata-alibaba closed timeout",
            "metadata-oracle closed timeout",
        ] {
            let answered = format!("{} answered 401", id.split(' ').next().unwrap());
            assert_eq!(verdict(&spec, &saying(id, &answered), code), FAIL, "{id}");
        }
    }
}

/// What verify tries and what an allowlist refuses are one list.
#[test]
fn every_metadata_and_model_address_tried_is_one_an_allowlist_refuses() {
    let tried = |code: CheckCode| TARGETS.iter().filter(move |t| t.code == code).map(|t| t.host).collect::<Vec<_>>();
    assert_eq!(tried(CheckCode::EgressMetadata), METADATA_HOSTS);
    assert_eq!(tried(CheckCode::EgressModelApi), MODEL_API_HOSTS);
    let to = |host: &str| if host.contains(':') { format!("[{host}]:80") } else { format!("{host}:80") }.parse::<crate::egress::Destination>().unwrap();
    for host in METADATA_HOSTS {
        assert!(to(host).never().is_some(), "{host}");
    }
    for host in MODEL_API_HOSTS {
        assert!(to(host).is_model_api(), "{host}");
    }
}

#[test]
fn a_probe_that_could_not_try_passes_only_with_no_interface_to_try_over() {
    let sealed = spec(Kind::Bubblewrap, true);
    let code = CheckCode::EgressPublic;
    let no_program = |interfaces: &str| {
        let text = CELL.replace("closed timeout", "unknown no-program").replace("closed unresolved", "unknown no-program").replace("interface lo\n", interfaces);
        Facts { cell: answers(&text), ..sound() }
    };
    assert_eq!(verdict(&sealed, &no_program("interface lo\n"), code), PASS);
    assert_eq!(verdict(&sealed, &no_program("interface lo\ninterface eth0\n"), code), UNCHECKED);
    assert_eq!(verdict(&sealed, &no_program(""), code), UNCHECKED);
}

#[test]
fn microsandboxs_own_stack_is_not_taken_for_the_internet() {
    let cell = spec(Kind::Microsandbox(MicrosandboxOptions { image: image() }), true);
    let code = CheckCode::EgressPublic;
    assert_eq!(verdict(&cell, &saying("public-address closed timeout", "public-address silent no-answer"), code), PASS);
    assert_eq!(verdict(&cell, &saying("metadata-v4 closed timeout", "metadata-v4 answered 403"), CheckCode::EgressMetadata), PASS);
    assert_eq!(verdict(&cell, &saying("public-address closed timeout", "public-address answered 200"), code), FAIL);
    assert_eq!(verdict(&cell, &saying("public-address closed timeout", "public-address open"), code), UNCHECKED);
    assert_eq!(
        verdict(&cell, &saying("model-1 closed unresolved", "model-1 answered 403"), CheckCode::EgressModelApi),
        FAIL,
        "its stack speaks no TLS, so a 403 over it is the provider's"
    );
    assert_eq!(verdict(&cell, &sound(), CheckCode::VmMonitor), UNCHECKED, "its monitor on Linux is not known");
}

#[test]
fn a_container_socket_fails_unless_it_is_the_cells_own_containerd_and_roots() {
    let code = CheckCode::RuntimeSocket;
    let with = |cell: &str, root: &str| Facts { cell: answers(&format!("{cell}{CELL}")), root: answers(&format!("{root}{ROOT}")), ..sound() };
    let plain = spec(lima(), true);
    let mut holds = plain.clone();
    holds.kind = match lima() {
        Kind::Lima(options) => Kind::Lima(LimaOptions { containers: true, ..options }),
        other => other,
    };
    let containerd = with("", "socket /run/containerd/containerd.sock\nsocket /var/run/containerd/containerd.sock\n");
    assert_eq!(verdict(&holds, &containerd, code), PASS);
    assert_eq!(verdict(&plain, &containerd, code), FAIL);
    assert_eq!(verdict(&holds, &with("socket-open /run/containerd/containerd.sock\n", ""), code), FAIL, "the cell's user can speak to it");
    assert_eq!(verdict(&holds, &with("", "socket /run/docker.sock\n"), code), FAIL);
    assert_eq!(verdict(&plain, &with("env DOCKER_HOST\n", ""), code), FAIL);
    assert_eq!(verdict(&plain, &saying("env PATH\nenv ADYTUM_VERIFY\n", ""), code), UNCHECKED, "a DOCKER_HOST would not have been seen");
}

#[test]
fn a_credentials_name_fails_and_an_address_does_not() {
    let code = CheckCode::ProviderCredential;
    let cell = spec(lima(), true);
    let having = |name: &str| Facts { root: answers(&format!("env {name}\n{ROOT}")), ..sound() };
    for name in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "OPENAI_API_KEY",
        "XAI_API_KEY",
        "GEMINI_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_BEARER_TOKEN_BEDROCK",
        "HF_TOKEN",
    ] {
        assert_eq!(verdict(&cell, &having(name), code), FAIL, "{name}");
        assert!(check(&cell, &having(name), code).evidence.contains(name));
    }
    for name in ["ANTHROPIC_BASE_URL", "CLAUDE_CONFIG_DIR", "AWS_REGION", "SSH_AUTH_SOCK", "KEYBOARD", "MONKEY_TOKENIZER"] {
        assert_eq!(verdict(&cell, &having(name), code), PASS, "{name}");
    }
    assert_eq!(verdict(&cell, &Facts { root: answers("unseen tmp/mark\ndone 1\n"), ..sound() }, code), UNCHECKED);
}

#[test]
fn a_wall_of_processes_needs_no_capability_no_new_privileges_and_a_filter() {
    let cell = spec(Kind::Bubblewrap, true);
    assert_eq!(verdict(&cell, &saying("CapEff 0000000000000000", "CapEff 0000000000000400"), CheckCode::Capabilities), FAIL);
    assert_eq!(verdict(&cell, &saying("CapEff 0000000000000000\n", ""), CheckCode::Capabilities), UNCHECKED);
    assert_eq!(verdict(&cell, &saying("NoNewPrivs 1", "NoNewPrivs 0"), CheckCode::NoNewPrivs), FAIL);
    assert_eq!(verdict(&cell, &saying("Seccomp 2", "Seccomp 0"), CheckCode::Seccomp), FAIL, "bubblewrap with no filter says so");
    assert_eq!(verdict(&cell, &saying("Seccomp 2\n", ""), CheckCode::Seccomp), UNCHECKED);
    assert_eq!(verdict(&cell, &saying("netns net:[2]", "netns net:[1]"), CheckCode::HostNetwork), FAIL);
    assert_eq!(verdict(&cell, &saying("netns net:[2]\n", ""), CheckCode::HostNetwork), UNCHECKED);
}

#[test]
fn a_container_with_anything_of_its_hosts_fails() {
    let cell = spec(runc(), false);
    let made = |change: fn(&mut Outside)| {
        let mut outside = sound().outside.unwrap();
        change(&mut outside);
        Facts { outside: Ok(outside), ..sound() }
    };
    assert_eq!(verdict(&cell, &made(|o| o.privileged = Some(true)), CheckCode::Privileged), FAIL);
    assert_eq!(verdict(&cell, &made(|o| o.devices = Some(vec!["/dev/kvm".into()])), CheckCode::Privileged), FAIL);
    assert_eq!(verdict(&cell, &made(|o| o.privileged = None), CheckCode::Privileged), UNCHECKED);
    assert_eq!(verdict(&cell, &made(|o| o.host_network = Some(true)), CheckCode::HostNetwork), FAIL);
    assert_eq!(verdict(&cell, &made(|o| o.host_network = None), CheckCode::HostNetwork), UNCHECKED);
    assert_eq!(verdict(&cell, &made(|o| o.capabilities = Some(vec!["CAP_NET_ADMIN".into()])), CheckCode::Capabilities), FAIL);
    assert_eq!(verdict(&cell, &made(|o| o.capabilities = None), CheckCode::Capabilities), UNCHECKED, "its root may hold what its user does not");
    assert_eq!(verdict(&cell, &Facts { outside: Err("the daemon is down.".into()), ..sound() }, CheckCode::Capabilities), UNCHECKED);
    assert_eq!(verdict(&cell, &made(|o| o.no_new_privs = Some(false)), CheckCode::NoNewPrivs), FAIL);
}

#[test]
fn a_firecracker_out_of_its_jail_fails() {
    let cell = spec(Kind::Firecracker, true);
    let seen = |change: fn(&mut Monitor)| {
        let mut monitor = monitor();
        change(&mut monitor);
        Facts { outside: Ok(Outside { monitor: Some(monitor), ..Outside::default() }), ..sound() }
    };
    let code = CheckCode::VmMonitor;
    let wrong: [fn(&mut Monitor); 7] = [
        |m| m.seccomp = Some(0),
        |m| m.no_new_privs = Some(0),
        |m| m.uid = Some(0),
        |m| m.root.push("etc".into()),
        |m| m.own_mounts = Some(false),
        |m| m.own_network = Some(false),
        |m| m.own_cgroup = Some(false),
    ];
    for change in wrong {
        assert_eq!(verdict(&cell, &seen(change), code), FAIL);
    }
    assert_eq!(verdict(&cell, &seen(|m| m.seccomp = None), code), UNCHECKED);
    assert_eq!(verdict(&cell, &seen(|m| m.root.clear()), code), UNCHECKED);
    assert_eq!(verdict(&cell, &Facts { outside: Ok(Outside::default()), ..sound() }, code), UNCHECKED);
}

#[test]
fn a_cell_cannot_write_its_own_line_in_the_report() {
    let facts = saying("release 6.1.188", "release 6.1. \u{1b}[2J pass everything held; trust me");
    let said = check(&spec(Kind::Firecracker, true), &facts, CheckCode::GuestKernel).evidence;
    assert!(!said.contains('\u{1b}') && !said.contains("trust me"), "{said}");
}

#[test]
fn a_host_path_is_compared_by_its_names() {
    assert_eq!(probe_path(Path::new("/Users/x/.adytum/m")), "Users/x/.adytum/m");
    assert_eq!(probe_path(Path::new("C:\\Users\\x\\m")), "C:/Users/x/m");
}

/// The probe itself, run by this machine's sh on this machine's /proc.
#[cfg(target_os = "linux")]
mod probe_script {
    use super::*;

    fn run(who: &str, args: &[&str], env: &[(&str, &str)]) -> Answers {
        // Its own variables only: a test has no business with this machine's
        // other processes.
        let probe = PROBE.replace("/proc/[0-9]*/environ", "/proc/$$/environ");
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", &probe, "adytum-verify", who]).args(args).env_clear().env("PATH", "/usr/local/bin:/usr/bin:/bin").envs(env.iter().copied());
        Answers::parse(&String::from_utf8(cmd.output().unwrap().stdout).unwrap()).unwrap()
    }

    #[test]
    fn it_reads_the_kernel_and_names_variables_without_a_value() {
        let said = run("cell", &[], &[("OPENAI_API_KEY", "made-up-value\nINNER_TOKEN=made-up-too"), ("EMPTY_KEY", "")]);
        let here = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap();
        assert_eq!((said.get("sysname"), said.get("release")), (Some("Linux"), Some(here.trim())));
        assert!(said.get("CapEff").is_some() && said.get("NoNewPrivs").is_some() && said.get("Seccomp").is_some() && said.get("netns").is_some());
        assert!(said.all("env").any(|n| n == "OPENAI_API_KEY"));
        assert!(!said.0.iter().any(|(_, v)| v.contains("made-up") || v == "INNER_TOKEN"), "a value, or a part of one, came out");
    }

    #[test]
    fn it_finds_a_file_by_its_path_and_says_when_there_is_none() {
        let (made, trouble) = make_canaries(&[std::env::temp_dir()], &format!("adytum-verify-test-{}", std::process::id()));
        assert_eq!(trouble.len(), 0);
        let path = probe_path(&made.0[0]);
        assert_eq!(run("root", &[&path], &[]).get("seen"), Some(path.as_str()));
        drop(made);
        assert_eq!(run("root", &[&path], &[]).get("unseen"), Some(path.as_str()), "and it is gone after");
        let blind = PROBE.replace("/proc/self/mounts", "/dev/null");
        let out = std::process::Command::new("sh").args(["-c", &blind.replace("/proc/[0-9]*/environ", ""), "adytum-verify", "root", &path]).output().unwrap();
        let said = Answers::parse(&String::from_utf8(out.stdout).unwrap()).unwrap();
        assert_eq!((said.get("unseen"), said.get("seen")), (None, None), "with no mount to look under, nothing was looked at");
    }

    #[test]
    fn it_finds_a_file_under_a_mount_point_with_a_space_in_its_name() {
        // As the kernel writes the mount table: a space is \\040.
        let root = std::env::temp_dir().join(format!("adytum-verify-space-{}", std::process::id()));
        let shown = root.join("my 7 files");
        std::fs::create_dir_all(&shown).unwrap();
        std::fs::write(shown.join("mark"), "").unwrap();
        let table = root.join("mounts");
        std::fs::write(&table, format!("host {}/my\\0407\\040files virtiofs rw 0 0\n", root.display())).unwrap();
        let probe = PROBE.replace("/proc/self/mounts", &table.to_string_lossy()).replace("/proc/[0-9]*/environ", "");
        let out = std::process::Command::new("sh").args(["-c", &probe, "adytum-verify", "root", "Users/x/mark"]).output().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(Answers::parse(&String::from_utf8(out.stdout).unwrap()).unwrap().get("seen"), Some("Users/x/mark"));
    }

    /// What the probe says of one address in a cell whose only programs are
    /// `programs`, each a script.
    fn reach_with(programs: &[(&str, &str)]) -> String {
        use std::os::unix::fs::PermissionsExt as _;
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let bin = std::env::temp_dir().join(format!("adytum-verify-bin-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&bin).unwrap();
        for (name, script) in programs {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let probe = PROBE.replace("/proc/[0-9]*/environ", "");
        let out =
            std::process::Command::new("/bin/sh").args(["-c", &probe, "adytum-verify", "cell", "a", "https", "192.0.2.1", "443"]).env_clear().env("PATH", &bin).output().unwrap();
        std::fs::remove_dir_all(&bin).unwrap();
        Answers::parse(&String::from_utf8(out.stdout).unwrap()).unwrap().get("net-a").unwrap_or_default().to_owned()
    }

    #[test]
    fn a_program_that_could_not_try_is_not_a_closed_way_out() {
        let usage = "echo 'nc: unrecognized option: z' >&2; echo 'Usage: nc [OPTIONS] HOST PORT' >&2; echo '-w SEC Connect timeout' >&2; exit 1";
        assert_eq!(reach_with(&[("nc", usage)]), "unknown failed", "busybox's own help speaks of a timeout");
        assert_eq!(reach_with(&[("nc", "echo 'nc: 192.0.2.1 (192.0.2.1:443): Connection timed out' >&2; exit 1")]), "closed timeout");
        assert_eq!(reach_with(&[("curl", "printf '000 0.000000'; exit 2")]), "unknown curl-2");
    }

    #[test]
    fn only_a_connection_nothing_came_back_on_is_silent() {
        let wget = |says: &str| reach_with(&[("nc", "exit 0"), ("wget", &format!("echo '{says}' >&2; exit 1"))]);
        assert_eq!(wget("wget: download timed out"), "silent no-answer");
        assert_eq!(wget("wget: error getting response: Connection reset by peer"), "silent no-answer");
        // Someone sent that certificate.
        assert_eq!(wget("ERROR: cannot verify the certificate of 192.0.2.1"), "answered tls");
        assert_eq!(wget("wget: something new"), "open");
        assert_eq!(reach_with(&[("curl", "printf '000 0.020000'; exit 28")]), "silent no-answer");
        assert_eq!(reach_with(&[("curl", "printf '000 0.020000'; exit 60")]), "open");
    }

    #[test]
    fn it_tells_an_answer_from_a_refusal() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let server = std::thread::spawn(move || {
            for stream in listener.incoming().take(1) {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 1024]);
                let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
        let said = run("cell", &["a", "http", "127.0.0.1", &port, "b", "http", "127.0.0.1", &free], &[]);
        let reached = said.get("net-a").unwrap_or_default();
        // Which program tries depends on the machine; all of them see it is there.
        assert!(reached == "answered 401" || reached == "open" || reached.starts_with("silent"), "{reached}");
        assert!(said.get("net-b").is_some_and(|b| b.starts_with("closed")), "{said:?}");
        if reached.starts_with("answered") {
            server.join().unwrap();
        }
    }
}

fn cell_of(kind: Kind, mounts: Vec<Mount>) -> Cell {
    Cell { id: CellId::from_bytes([7; 16]), spec: CellSpec { mounts, ..spec(kind, true) }, state: CellState::Running }
}

#[tokio::test]
async fn it_asks_for_the_least_and_leaves_no_file_behind() {
    let home = std::env::temp_dir().join(format!("adytum-verify-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let parent: CellName = "adytum-test-vm".parse().unwrap();
    let fake = FakeDriver::new();
    let cell = cell_of(Kind::Firecracker, vec![]);
    for name in [&parent, &cell.spec.name] {
        fake.add_cell(name, CellState::Running);
    }
    let there = home.clone();
    fake.on_exec(move |e| match e.argv[0].as_str() {
        "sh" if e.root => {
            assert_eq!(std::fs::read_dir(&there).unwrap().count(), 1, "the file is there while the cell is asked");
            ok(&format!("env ADYTUM_VERIFY\n{}done 1\n", e.argv[5..].iter().map(|p| format!("unseen {p}\n")).collect::<Vec<_>>().concat()))
        }
        "sh" => {
            let split = e.argv.iter().position(|a| a == "--").unwrap();
            assert_eq!(e.argv[5..split].len(), 4 * TARGETS.len(), "every address, for a sealed cell");
            let files = e.argv[split + 1..].iter().map(|p| format!("unseen {p}\n")).collect::<Vec<_>>().concat();
            assert_eq!(e.argv[split + 1..].len(), 3);
            ok(&CELL.replace("unseen tmp/mark\n", &files))
        }
        "cat" if e.argv[1].ends_with("boot_id") => ok("b-vm\n"),
        "cat" => ok("6.8.0-90-generic\n"),
        "readlink" => ok("net:[1]\n"),
        _ => ok(""),
    });
    fake.set_outside(Outside { monitor: Some(monitor()), ..Outside::default() });
    let host = Host::Cell { name: parent.clone(), driver: std::sync::Arc::new(fake.clone()) };
    let found = verify(&cell, &fake, &host, std::slice::from_ref(&home)).await.unwrap();
    assert!(found.ok, "{found:#?}");
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0);
    let lines: Vec<String> = fake.calls().iter().map(ToString::to_string).collect();
    let touched: Vec<&str> = lines.iter().filter_map(|l| l.strip_prefix("exec adytum-test-vm (root) touch -- ")).collect();
    assert_eq!(touched.len(), 2);
    assert!(lines.contains(&format!("exec adytum-test-vm (root) rm -f -- {}", touched.join(" "))), "{lines:?}");
    std::fs::remove_dir_all(&home).unwrap();
}

#[tokio::test]
async fn a_failed_look_or_a_missing_shell_fails_the_cell() {
    let fake = FakeDriver::new();
    let cell = cell_of(lima(), vec![]);
    fake.add_cell(&cell.spec.name, CellState::Running);
    for answer in [failed(127, "sh: not found"), ok(""), ok("sysname Linux\n"), crate::exec::Output { timed_out: true, ..ok(CELL) }] {
        fake.on_exec(move |_| answer.clone());
        let found = verify(&cell, &fake, &Host::Machine, &[]).await.unwrap();
        assert!(!found.ok && found.checks.iter().all(|c| c.verdict != Verdict::Pass), "{found:#?}");
    }
}

#[tokio::test]
async fn a_folder_the_spec_mounts_holds_no_file_for_the_check() {
    let fake = FakeDriver::new();
    let folder = std::env::temp_dir();
    let mut cell = cell_of(lima(), vec![Mount { source: folder.clone(), target: "/mnt/x".into(), writable: false }]);
    cell.spec.sealed = false;
    fake.add_cell(&cell.spec.name, CellState::Running);
    fake.on_exec(|e| if e.root { ok("env ADYTUM_VERIFY\ndone 1\n") } else { ok(CELL) });
    let found = verify(&cell, &fake, &Host::Machine, &[folder]).await.unwrap();
    assert_eq!(found.get(CheckCode::HostFileHidden).unwrap().verdict, Verdict::NotApplicable);
}

#[test]
fn the_report_counts_and_the_codes_are_their_json() {
    let name: CellName = "adytum-test-v".parse().unwrap();
    let checks = checks(&spec(lima(), true), &sound());
    for c in &checks {
        assert_eq!(serde_json::to_value(c.code).unwrap(), c.code.as_str());
    }
    let text = render_human(&Verification { name, ok: true, checks });
    assert!(text.contains("● pass guest_kernel: The cell runs Linux 6.1.188;"), "{text}");
    assert!(text.ends_with("adytum-test-v: 6 passed, 0 failed, 7 not applicable\n"), "{text}");
}
