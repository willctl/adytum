use std::sync::Arc;

use adytum::testing::{failed, ok, FakeDriver};
use adytum::{CellName, CellSpec, CellState};
use serde_json::Value;

use super::{run, Context};

struct Run {
    code: i32,
    out: String,
    err: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(self.out.trim()).unwrap_or_else(|e| panic!("stdout is not one JSON object: {e}: {:?}", self.out))
    }
}

/// A host path as `adytum cp` hands it on: joined to the current folder,
/// which leaves an absolute path as it is (and gives `/tmp` a drive on Windows).
fn host(path: &str) -> String {
    std::env::current_dir().map(|cwd| cwd.join(path).display().to_string()).unwrap_or_default()
}

struct Rig {
    driver: Arc<FakeDriver>,
    ctx: Context,
}

impl Rig {
    fn new(tag: &str) -> Rig {
        let home = std::env::temp_dir().join(format!("adytum-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let driver = Arc::new(FakeDriver::new());
        driver.on_exec(|call| if call.argv[0] == "fail" { failed(3, "bad\n") } else { ok(&call.argv.join(" ")) });
        Rig { ctx: Context { drivers: driver.clone(), home, input: std::sync::Mutex::new(None) }, driver }
    }

    async fn go(&self, line: &str) -> Run {
        let tokens: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        self.go_tokens(&tokens).await
    }

    async fn go_tokens(&self, tokens: &[String]) -> Run {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(tokens, &self.ctx, &mut out, &mut err).await;
        Run { code, out: String::from_utf8(out).unwrap(), err: String::from_utf8(err).unwrap() }
    }

    fn calls(&self) -> Vec<String> {
        self.driver.calls().iter().map(ToString::to_string).collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.ctx.home);
    }
}

#[tokio::test]
async fn a_name_outside_ours_is_refused_before_the_driver_is_touched() {
    let rig = Rig::new("refuse");
    for cmd in ["start pane", "stop xenonet-vm1", "rm xenonet-base-ubuntu", "exec pane", "create default", "cp ./a pane:/tmp/a", "cp xenonet-vm2:/etc/hosts ./h"] {
        let tail = if cmd.starts_with("exec") { " --json -- true" } else { " --json" };
        let r = rig.go(&format!("{cmd}{tail}")).await;
        assert_eq!(r.code, 1, "{cmd}");
        assert_eq!(r.json()["error"]["code"], "name_not_ours", "{cmd}");
        assert!(r.err.is_empty(), "{cmd}: {:?}", r.err);
    }
    assert!(rig.calls().is_empty(), "{:?}", rig.calls());
}

#[tokio::test]
async fn a_human_error_reads_adytum_message_fix_on_stderr() {
    let rig = Rig::new("human");
    let r = rig.go("rm pane").await;
    assert_eq!(r.code, 1);
    assert_eq!(r.out, "");
    assert!(r.err.starts_with("adytum: \"pane\" is not a cell Adytum made") && r.err.contains("Adytum only touches cells named adytum-"), "{}", r.err);
}

#[tokio::test]
async fn create_start_ls_stop_rm_in_json() {
    let rig = Rig::new("life");
    let r = rig.go("create adytum-test-a --sealed --wall wall_work --json").await;
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(r.json()["name"], "adytum-test-a");
    assert_eq!(r.json()["state"], "stopped");
    assert_eq!(r.json()["sealed"], true);

    let r = rig.go("ls --json").await;
    assert_eq!(r.json()["cells"][0]["name"], "adytum-test-a");
    assert_eq!(r.json()["cells"][0]["wall"], "wall_work");

    assert_eq!(rig.go("start adytum-test-a --json").await.json()["state"], "running");
    assert_eq!(rig.go("ls --json").await.json()["cells"][0]["state"], "running");
    assert_eq!(rig.go("stop adytum-test-a --json").await.json()["state"], "stopped");
    assert_eq!(rig.go("rm adytum-test-a --json").await.json()["removed"], true);
    assert_eq!(rig.go("ls --json").await.json()["cells"].as_array().unwrap().len(), 0);
    assert_eq!(rig.go("ls").await.out, "no cells\n");
}

#[tokio::test]
async fn creating_a_name_that_exists_is_refused_by_policy() {
    let rig = Rig::new("taken");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    let r = rig.go("create adytum-test-a --json").await;
    assert_eq!(r.code, 1);
    assert_eq!(r.json()["error"]["code"], "name_taken");
    assert!(r.json()["error"]["fix"].as_str().unwrap().contains("remove"));
    assert_eq!(rig.calls().iter().filter(|c| c.starts_with("create")).count(), 1);
}

#[tokio::test]
async fn the_spec_a_create_builds_has_localhost_ports_and_no_mounts() {
    let rig = Rig::new("spec");
    let r = rig.go("create adytum-test-p --sealed --cpus 3 --memory 3072 --disk 20 --port 18080:80").await;
    assert_eq!(r.code, 0, "{}", r.err);
    let spec = rig.driver.spec(&"adytum-test-p".parse().unwrap()).unwrap();
    assert_eq!((spec.resources.cpus, spec.resources.memory_mib, spec.resources.disk_gib), (3, 3072, 20));
    assert_eq!(spec.ports.len(), 1);
    assert_eq!((spec.ports[0].host, spec.ports[0].guest, spec.ports[0].bind.to_string().as_str()), (18080, 80, "127.0.0.1"));
    assert!(spec.mounts.is_empty() && spec.sealed);
    assert_eq!(spec.wall.as_str(), "wall_default");
}

#[tokio::test]
async fn usage_errors_exit_2_and_json_ones_are_shaped_like_other_errors() {
    let rig = Rig::new("usage");
    let r = rig.go("frobnicate").await;
    assert_eq!(r.code, 2);
    assert!(r.err.starts_with("adytum: There is no command"), "{}", r.err);
    let r = rig.go("start --json").await;
    assert_eq!(r.code, 2);
    assert_eq!(r.json()["error"]["code"], "usage");
    let r = rig.go("create adytum-test-a --image nonesuch --json").await;
    assert_eq!(r.code, 2);
    assert!(r.json()["error"]["fix"].as_str().unwrap().contains("ubuntu-24.04"));
    let r = rig.go("create adytum-test-a --wall Nope").await;
    assert_eq!(r.code, 2);
    let r = rig.go("create adytum-test-a --disk 0").await;
    assert_eq!(r.code, 2);
    assert!(r.err.contains("some disk"), "{}", r.err);
    let r = rig
        .go("create adytum-test-c --kind container --disk 5 --sealed --image docker.io/library/alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f")
        .await;
    assert_eq!(r.code, 2);
    assert!(r.err.contains("no disk of its own"), "{}", r.err);
    assert_eq!(rig.calls(), Vec::<String>::new());
}

#[tokio::test]
async fn exec_passes_arguments_whole_and_reports_the_status() {
    let rig = Rig::new("exec");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    let tokens: Vec<String> = ["exec", "adytum-test-a", "--json", "--", "echo", "$(id)", "a b"].iter().map(|s| (*s).to_owned()).collect();
    let r = rig.go_tokens(&tokens).await;
    assert_eq!(r.code, 0);
    assert_eq!(r.json()["status"], 0);
    assert_eq!(r.json()["stdout"], "echo $(id) a b");
    assert_eq!(rig.calls().iter().filter(|c| c.starts_with("exec")).collect::<Vec<_>>(), ["exec adytum-test-a echo $(id) a b"]);

    let r = rig.go("exec adytum-test-a -- fail").await;
    assert_eq!(r.code, 3, "the command's own exit code");
    assert_eq!(r.err, "bad\nadytum: the command exited with status 3.\n");
    let r = rig.go("exec adytum-test-a --json -- fail").await;
    assert_eq!((r.code, r.json()["status"].as_i64()), (3, Some(3)));
}

impl Rig {
    fn give_input(&self, bytes: &[u8]) {
        *self.ctx.input.lock().unwrap() = Some(Box::new(std::io::Cursor::new(bytes.to_vec())));
    }
}

/// A command at the stream's far end that reads all its input, then writes
/// it back upper-cased and exits with `code`.
fn shouting(driver: &FakeDriver, code: i32) {
    driver.on_stream(move |_| {
        let end = adytum::exec::Output { status: Some(code), stderr: b"done\n".to_vec(), ..adytum::exec::Output::default() };
        let (ours, mut theirs) = adytum::testing::duplex_ending(end);
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut got = Vec::new();
            theirs.read_to_end(&mut got).await.unwrap();
            theirs.write_all(&got.to_ascii_uppercase()).await.unwrap();
        });
        Ok(ours)
    });
}

#[tokio::test]
async fn input_that_is_not_a_terminal_reaches_the_command_through_a_stream() {
    let rig = Rig::new("stdin");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    shouting(&rig.driver, 0);
    rig.give_input(b"tar bytes\n");
    let r = rig.go("exec adytum-test-a -- tar -x -C /home/cell/t").await;
    assert_eq!((r.code, r.out.as_str(), r.err.as_str()), (0, "TAR BYTES\n", "done\n"));
    assert!(rig.calls().last().is_some_and(|c| c == "stream adytum-test-a tar -x -C /home/cell/t"), "{:?}", rig.calls());
    assert!(rig.calls().iter().all(|c| !c.starts_with("exec")), "{:?}", rig.calls());

    shouting(&rig.driver, 7);
    rig.give_input(b"x");
    let r = rig.go("exec adytum-test-a --json -- sh -c 'exit 7'").await;
    assert_eq!((r.code, r.json()["status"].as_i64(), r.json()["stdout"].as_str()), (7, Some(7), Some("X")));
    // Taken once: the next command has no input to forward.
    let r = rig.go("exec adytum-test-a -- id").await;
    assert_eq!((r.code, r.out.as_str()), (0, "id"));
}

#[tokio::test]
async fn input_that_never_closes_does_not_hold_a_finished_command_open() {
    let rig = Rig::new("open-stdin");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    rig.driver.on_stream(|_| {
        let end = adytum::exec::Output { status: Some(0), ..adytum::exec::Output::default() };
        let (ours, theirs) = adytum::testing::duplex_ending(end);
        // The command exits at once without reading its input.
        drop(theirs);
        Ok(ours)
    });
    let (_writer, reader) = tokio::io::duplex(64);
    *rig.ctx.input.lock().unwrap() = Some(Box::new(reader));
    let r = tokio::time::timeout(std::time::Duration::from_secs(5), rig.go("exec adytum-test-a -- true")).await;
    assert_eq!(r.expect("exec waited for input that never ends").code, 0);
}

#[tokio::test]
async fn cp_works_out_which_side_is_the_cell() {
    let rig = Rig::new("cp");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    assert_eq!(rig.go("cp /tmp/a adytum-test-a:/home/a").await.code, 0);
    assert_eq!(rig.go("cp adytum-test-a:/home/a /tmp/b").await.code, 0);
    let rel = rig.go("cp ./rel.txt adytum-test-a:/tmp/rel.txt").await;
    assert_eq!(rel.code, 0);
    let calls: Vec<String> = rig.calls().into_iter().filter(|c| c.starts_with("copy_")).collect();
    assert_eq!(calls[0], format!("copy_in adytum-test-a {} /home/a", host("/tmp/a")));
    assert_eq!(calls[1], format!("copy_out adytum-test-a /home/a {}", host("/tmp/b")));
    assert_eq!(calls[2], format!("copy_in adytum-test-a {} /tmp/rel.txt", host("./rel.txt")));
    assert_eq!(rig.go("cp /tmp/a /tmp/b").await.code, 2);
    assert_eq!(rig.go("cp adytum-test-a:/a adytum-test-b:/b").await.code, 2);
}

#[tokio::test]
async fn cp_gives_a_copy_into_a_cell_to_the_owner_named() {
    let rig = Rig::new("cp-owner");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    assert_eq!(rig.go("cp --owner root /tmp/a adytum-test-a:/opt/a").await.code, 0);
    assert_eq!(rig.go("cp --owner root adytum-test-a:/opt/a /tmp/b").await.code, 2, "a copy out has no owner");
    let bad = rig.go("cp --json --owner ../root /tmp/a adytum-test-a:/opt/a").await;
    assert_eq!((bad.code, bad.json()["error"]["code"].as_str()), (1, Some("invalid")));
    let copies: Vec<String> = rig.calls().into_iter().filter(|c| c.starts_with("copy_")).collect();
    assert_eq!(copies, [format!("copy_in adytum-test-a {} /opt/a (owner root)", host("/tmp/a"))]);
}

#[tokio::test]
async fn help_prints_usage_on_stdout() {
    let rig = Rig::new("help");
    let r = rig.go("--help").await;
    assert_eq!(r.code, 0);
    assert!(r.out.contains("adytum create <name>") && r.out.contains("Exit codes"));
    assert_eq!(r.err, "");
}

fn field<'a>(v: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(v, |v, k| &v[*k])
}

fn names(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_owned()).collect()
}

fn spec_named(rig: &Rig, name: &str) -> CellSpec {
    rig.driver.spec(&name.parse().unwrap()).unwrap()
}

#[tokio::test]
async fn what_reconcile_did_is_said_on_stderr_and_in_the_json() {
    let rig = Rig::new("reconcile");
    assert_eq!(rig.go("create adytum-test-half --sealed").await.code, 0);
    assert_eq!(rig.go("create adytum-test-seed --sealed").await.code, 0);
    // The driver lost a recorded cell.
    rig.driver.lose(&"adytum-test-half".parse().unwrap());
    let r = rig.go("ls --json").await;
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(names(&r.json()["reconciled"]["removed"]), ["adytum-test-half"]);
    assert!(r.err.contains("adytum-test-half"), "{}", r.err);
    assert_eq!(r.json()["cells"].as_array().unwrap().len(), 1);
    // The name is free again.
    assert_eq!(rig.go("create adytum-test-half").await.code, 0);
}

#[tokio::test]
async fn a_cell_the_ledger_never_recorded_is_reported_and_never_touched() {
    let rig = Rig::new("unrecorded");
    let mut spec = {
        assert_eq!(rig.go("create adytum-test-seed").await.code, 0);
        spec_named(&rig, "adytum-test-seed")
    };
    spec.name = "adytum-test-stranger".parse().unwrap();
    rig.driver.add_cell(&spec.name, CellState::Running);
    let before = rig.calls().len();

    let r = rig.go("ls --json").await;
    assert_eq!(names(&r.json()["reconciled"]["unrecorded"]), ["adytum-test-stranger"]);
    assert_eq!(r.json()["cells"].as_array().unwrap().len(), 1);
    assert!(rig.go("ls").await.out.contains("adytum-test-stranger  (not recorded by adytum; left alone)"));
    for cmd in [
        "start adytum-test-stranger --json",
        "stop adytum-test-stranger --json",
        "rm adytum-test-stranger --json",
        "exec adytum-test-stranger --json -- true",
        "cp /tmp/a adytum-test-stranger:/tmp/a --json",
    ] {
        let r = rig.go(cmd).await;
        assert_eq!((r.code, r.json()["error"]["code"].as_str()), (1, Some("not_recorded")), "{cmd}");
    }
    let touched: Vec<_> = rig.calls().into_iter().skip(before).collect();
    assert_eq!(touched, Vec::<String>::new(), "only listings may reach the driver");
    assert_eq!(rig.driver.state(&"adytum-test-stranger".parse().unwrap()), Some(CellState::Running));
}

#[tokio::test]
async fn a_clone_across_walls_is_refused_as_wall_clone_before_the_driver_clones() {
    let rig = Rig::new("wallclone");
    assert_eq!(rig.go("create adytum-test-a --wall wall_a").await.code, 0);
    let r = rig.go("clone adytum-test-a adytum-test-b --wall wall_b --json").await;
    assert_eq!(r.code, 1);
    assert_eq!(r.json()["error"]["code"], "wall_clone");
    assert!(rig.calls().iter().all(|c| !c.starts_with("clone")), "{:?}", rig.calls());
    // Nothing was recorded for the refused clone.
    assert_eq!(rig.go("ls --json").await.json()["cells"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_clone_keeps_the_wall_and_publishes_nothing_of_the_source() {
    let rig = Rig::new("clonewall");
    assert_eq!(rig.go("create adytum-test-a --wall wall_a").await.code, 0);
    let r = rig.go("clone adytum-test-a adytum-test-b --json").await;
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!((field(&r.json(), &["state"]).as_str(), field(&r.json(), &["wall"]).as_str()), (Some("stopped"), Some("wall_a")));
    assert!(rig.calls().iter().any(|c| c == "clone adytum-test-b"));
    let listed = rig.go("ls --json").await.json();
    assert_eq!(listed["cells"].as_array().unwrap().len(), 2);
    // The copy's spec says where it came from and publishes nothing of the source's.
    let spec = spec_named(&rig, "adytum-test-b");
    assert_eq!(spec.clone_from.as_ref().map(CellName::as_str), Some("adytum-test-a"));
    assert_eq!(spec.ports.len(), 0);
}

#[tokio::test]
async fn start_and_stop_are_recorded_and_settled() {
    let rig = Rig::new("ops");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    assert_eq!(rig.go("start adytum-test-a").await.code, 0);
    assert_eq!(rig.go("ls --json").await.json()["cells"][0]["state"], "running");
    assert_eq!(rig.go("stop adytum-test-a").await.code, 0);
    assert_eq!(rig.go("ls --json").await.json()["cells"][0]["state"], "stopped");
}

const IMAGE: &str = "docker.io/library/alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f";

#[tokio::test]
async fn a_container_in_a_cell_keeps_its_wall_and_seal_and_shows_under_it() {
    let rig = Rig::new("nest");
    assert_eq!(rig.go("create adytum-test-p --sealed --wall wall_x --containers").await.code, 0);
    let r = rig.go(&format!("create adytum-test-c --kind container --parent adytum-test-p --image {IMAGE} --json")).await;
    assert_eq!(r.code, 0, "{}", r.out);
    let v = r.json();
    assert_eq!((v["kind"].as_str(), v["parent"].as_str(), v["wall"].as_str(), v["sealed"].as_bool()), (Some("container"), Some("adytum-test-p"), Some("wall_x"), Some(true)));
    assert_eq!(rig.calls(), ["create adytum-test-p", "start adytum-test-p", "create adytum-test-c"]);
    let rows = rig.go("ls --json").await.json()["cells"].clone();
    // In name order, each naming its parent.
    assert_eq!((rows[0]["name"].as_str(), rows[0]["parent"].as_str(), rows[0]["kind"].as_str()), (Some("adytum-test-c"), Some("adytum-test-p"), Some("container")));
    assert_eq!((rows[1]["name"].as_str(), &rows[1]["parent"]), (Some("adytum-test-p"), &Value::Null));
    assert_eq!(rig.go("ls").await.out, "adytum-test-p  running  wall_x  lima  hypervisor\n  adytum-test-c  stopped  wall_x  container  user_space_kernel\n");
    assert_eq!(rows[0]["isolation"]["boundary"], "user_space_kernel");
    assert_eq!(rows[0]["isolation"]["network"], "none");
    assert_eq!(rows[1]["isolation"]["backend"], "Lima VM (Apple Virtualization framework)");
    let r = rig.go("exec adytum-test-c --json -- id -u").await;
    assert_eq!(r.json()["stdout"], "id -u");
    assert!(rig.calls().last().is_some_and(|c| c == "exec adytum-test-c id -u"));
    assert_eq!(rig.go("rm adytum-test-p --json").await.json()["removed"], true);
    assert_eq!(rig.calls()[rig.calls().len() - 2..], ["remove adytum-test-c", "remove adytum-test-p"]);
    assert_eq!(rig.go("ls").await.out, "no cells\n");
}

#[tokio::test]
async fn an_allowlist_is_refused_before_anything_runs() {
    let rig = Rig::new("egress");
    for (line, code) in [
        ("egress pane --allow example.com:443", "name_not_ours"),
        ("egress adytum-test-c --allow example.com", "invalid"),
        ("egress adytum-test-c --allow *.example.com:443", "invalid"),
        ("egress adytum-test-c --allow 169.254.169.254:80", "egress_never"),
        ("egress adytum-test-c --allow metadata.google.internal:80 --allow-model-api", "egress_never"),
        ("egress adytum-test-c --allow api.anthropic.com:443", "egress_model_api"),
    ] {
        let r = rig.go(&format!("{line} --json")).await;
        assert_eq!((r.code, r.json()["error"]["code"].as_str()), (1, Some(code)), "{line}");
    }
    assert!(!rig.ctx.home.exists(), "nothing was made for a refused list");
    assert_eq!(rig.go("create adytum-test-p --sealed --containers --bubblewrap").await.code, 0);
    assert_eq!(rig.go(&format!("create adytum-test-o --kind container --parent adytum-test-p --sealed --image {IMAGE}")).await.code, 0);
    assert_eq!(rig.go("create adytum-test-b --kind bubblewrap --parent adytum-test-p --sealed").await.code, 0);
    // A Lima cell reaches the internet by itself, sealed or not.
    assert_eq!(rig.go("egress adytum-test-p --json").await.json()["error"]["code"], "egress_open_cell");
    assert_eq!(rig.go("egress adytum-test-b --json").await.json()["error"]["code"], "unsupported");
    assert!(!rig.ctx.home.join("egress").exists());
}

#[tokio::test]
async fn a_process_cell_is_sealed_takes_no_size_and_says_what_it_isolates() {
    let rig = Rig::new("proc");
    let r = rig.go("create adytum-test-s --kind bubblewrap --json").await;
    assert_eq!(r.code, 0, "{}", r.out);
    let v = r.json();
    assert_eq!((v["kind"].as_str(), v["sealed"].as_bool()), (Some("bubblewrap"), Some(true)), "a process cell is sealed without asking");
    assert_eq!(v["isolation"]["boundary"], "shared_kernel");
    for line in [
        "create adytum-test-b --kind bubblewrap --cpus 2",
        "create adytum-test-b --kind bubblewrap --network net-a",
        "create adytum-test-b --kind bubblewrap --image ubuntu-24.04",
        "create adytum-test-b --kind bubblewrap --containers",
    ] {
        assert_eq!(rig.go(line).await.code, 2, "{line}");
    }
    assert_eq!(rig.go("create adytum-test-h --containers").await.code, 0);
    let r = rig.go("create adytum-test-b --kind bubblewrap --parent adytum-test-h --json").await;
    assert_eq!(r.json()["error"]["code"], "parent_cannot_host", "{}", r.out);
    assert_eq!(rig.go("create adytum-test-h2 --bubblewrap").await.code, 0);
    let r = rig.go("create adytum-test-b --kind bubblewrap --parent adytum-test-h2 --json").await;
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(r.json()["isolation"]["backend"], "bubblewrap namespaces, in a Lima cell");
}

#[tokio::test]
async fn a_firecracker_cell_runs_in_a_lima_cell_made_for_it_and_takes_no_image_ports_or_named_network() {
    let rig = Rig::new("firecracker");
    assert_eq!(rig.go("create adytum-test-h2 --nested-virtualization --firecracker --disk 20").await.code, 0);
    for line in [
        "create adytum-test-f --kind firecracker",
        "create adytum-test-f --kind firecracker --parent adytum-test-h2 --image ubuntu-24.04",
        "create adytum-test-f --kind firecracker --parent adytum-test-h2 --network net-a",
        "create adytum-test-f --kind firecracker --parent adytum-test-h2 --port 18080:80",
        "create adytum-test-f --kind firecracker --parent adytum-test-h2 --firecracker",
    ] {
        assert_eq!(rig.go(line).await.code, 2, "{line}");
    }
    assert_eq!(rig.go("create adytum-test-h --containers").await.code, 0);
    let r = rig.go("create adytum-test-f --kind firecracker --parent adytum-test-h --json").await;
    assert_eq!(r.json()["error"]["code"], "parent_cannot_host", "{}", r.out);
    let r = rig.go("create adytum-test-f --kind firecracker --parent adytum-test-h2 --disk 30 --json").await;
    assert_eq!(r.json()["error"]["code"], "child_too_big", "its disk is a file in its parent's: {}", r.out);
    let r = rig.go("create adytum-test-f --kind firecracker --parent adytum-test-h2 --disk 4 --json").await;
    assert_eq!(r.code, 0, "{}", r.out);
    let v = r.json();
    assert_eq!((v["kind"].as_str(), v["isolation"]["boundary"].as_str()), (Some("firecracker"), Some("hypervisor")));
    assert_eq!(v["isolation"]["backend"], "Firecracker microVM (KVM) under its jailer, in a Lima cell");
}

#[tokio::test]
async fn the_nesting_rules_answer_through_the_command() {
    let rig = Rig::new("nestrules");
    assert_eq!(rig.go("create adytum-test-v").await.code, 0);
    let child = format!("create adytum-test-c --kind container --image {IMAGE} --json --parent");
    for (parent, extra, code) in [("adytum-test-v", "", "parent_cannot_host"), ("adytum-test-nope", "", "not_recorded"), ("adytum-test-v", " --wall wall_other", "parent_wall")] {
        let r = rig.go(&format!("{child} {parent}{extra}")).await;
        assert_eq!((r.code, r.json()["error"]["code"].as_str()), (1, Some(code)), "{parent}{extra}: {}", r.out);
    }
    assert_eq!(rig.go("create adytum-test-h --containers").await.code, 0);
    let r = rig.go(&format!("{child} adytum-test-h --port 18080:80")).await;
    assert_eq!(r.json()["error"]["code"], "nested_port");
    let r = rig.go(&format!("{child} adytum-test-h --sealed --runtime runc")).await;
    assert_eq!(r.json()["error"]["code"], "runc_sealed");
    assert!(rig.calls().iter().all(|c| !c.contains("adytum-test-c")), "{:?}", rig.calls());
    let r = rig.go(&format!("{child} adytum-test-h --runtime runc")).await;
    assert_eq!(r.code, 0, "an open container may run under runc: {}", r.out);
}

#[tokio::test]
async fn a_wrong_kind_or_image_is_a_usage_error_before_the_ledger_opens() {
    let rig = Rig::new("kinds");
    for line in [
        "create adytum-test-c --kind container".to_owned(),
        "create adytum-test-c --kind container --image alpine:3.22".to_owned(),
        format!("create adytum-test-c --kind container --image {IMAGE} --containers"),
        format!("create adytum-test-c --kind container --image {IMAGE} --nested-virtualization"),
        "create adytum-test-c --kind vm".to_owned(),
        format!("create adytum-test-c --kind container --image {IMAGE} --runtime kata"),
        "create adytum-test-c --runtime runc".to_owned(),
        "create adytum-test-c --image nonesuch".to_owned(),
    ] {
        let r = rig.go(&format!("{line} --json")).await;
        assert_eq!((r.code, r.json()["error"]["code"].as_str()), (2, Some("usage")), "{line}: {}", r.out);
    }
    assert!(!rig.ctx.home.exists(), "a refused line made Adytum's folder");
}

#[tokio::test]
async fn a_lima_cell_can_ask_for_containers_and_nested_virtualization() {
    let rig = Rig::new("limaopts");
    assert_eq!(rig.go("create adytum-test-v --containers --nested-virtualization").await.code, 0);
    let spec = rig.driver.spec(&"adytum-test-v".parse().unwrap()).unwrap();
    let adytum::Kind::Lima(options) = spec.kind else { panic!("{spec:?}") };
    assert!(options.containers && options.nested_virtualization);
}

#[tokio::test]
async fn a_child_gets_its_parents_resources_unless_told_less_and_more_is_refused() {
    let rig = Rig::new("sizes");
    assert_eq!(rig.go("create adytum-test-p --containers --cpus 1 --memory 1024").await.code, 0);
    assert_eq!(rig.go(&format!("create adytum-test-c --kind container --parent adytum-test-p --image {IMAGE}")).await.code, 0);
    let spec = rig.driver.spec(&"adytum-test-c".parse().unwrap()).unwrap();
    assert_eq!((spec.resources.cpus, spec.resources.memory_mib), (1, 1024));
    let r = rig.go(&format!("create adytum-test-d --kind container --parent adytum-test-p --image {IMAGE} --cpus 2 --json")).await;
    assert_eq!(r.json()["error"]["code"], "child_too_big");
}

#[tokio::test]
async fn a_host_that_cannot_list_is_said_and_the_command_still_runs() {
    let rig = Rig::new("unlisted");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    rig.driver.fail_next_list(None);
    let r = rig.go("ls --json").await;
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(r.json()["reconciled"]["unlisted"][0]["kind"], "lima");
    assert!(r.json()["reconciled"]["unlisted"][0]["host"].is_null());
    assert!(r.err.contains("could not list the Lima cells on this machine"), "{}", r.err);
    assert_eq!(r.json()["cells"][0]["name"], "adytum-test-a", "left as recorded");
}

#[tokio::test]
async fn exec_runs_as_root_only_when_asked_and_desktop_is_for_lima() {
    let rig = Rig::new("root");
    assert_eq!(rig.go("create adytum-test-a --desktop").await.code, 0);
    let spec = rig.driver.spec(&"adytum-test-a".parse().unwrap()).unwrap();
    assert!(matches!(spec.kind, adytum::Kind::Lima(ref o) if o.desktop));
    assert_eq!(rig.go("exec --root adytum-test-a -- id").await.code, 0);
    assert_eq!(rig.go("exec adytum-test-a -- id").await.code, 0);
    let execs: Vec<String> = rig.calls().into_iter().filter(|c| c.starts_with("exec")).collect();
    assert_eq!(execs, ["exec adytum-test-a (root) id", "exec adytum-test-a id"]);
    let r = rig.go(&format!("create adytum-test-c --kind container --image {IMAGE} --desktop --json")).await;
    assert_eq!(r.code, 2);
    assert_eq!(rig.go("exec --sealed adytum-test-a -- id").await.code, 2);
}

#[tokio::test]
async fn a_command_past_its_limit_takes_its_cell_with_it() {
    let rig = Rig::new("limit");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    assert_eq!(rig.go("start adytum-test-a").await.code, 0);
    let r = rig.go("exec --timeout 5 --json adytum-test-a -- id").await;
    assert_eq!((r.code, r.json()["timed_out"].as_bool()), (0, Some(false)), "{}", r.out);
    assert!(!rig.calls().contains(&"stop adytum-test-a".to_owned()), "a command that ends in time leaves the cell alone");

    rig.driver.on_exec(|_| adytum::exec::Output { stdout: b"so far\n".to_vec(), timed_out: true, ..adytum::exec::Output::default() });
    let r = rig.go("exec --timeout 5 adytum-test-a -- sleep 60").await;
    assert_eq!((r.code, r.out.as_str()), (1, "so far\n"));
    assert!(r.err.contains("past its limit of 5 s") && r.err.contains("adytum-test-a was stopped"), "{}", r.err);
    assert_eq!(rig.driver.state(&"adytum-test-a".parse::<CellName>().unwrap()), Some(CellState::Stopped));
}

#[tokio::test]
async fn a_cell_that_cannot_be_stopped_at_the_limit_is_an_error_that_says_what_may_still_run() {
    let rig = Rig::new("limit-stop");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    assert_eq!(rig.go("start adytum-test-a").await.code, 0);
    rig.driver.on_exec(|_| adytum::exec::Output { timed_out: true, ..adytum::exec::Output::default() });
    rig.driver.fail_next(adytum::testing::Op::Stop, adytum::testing::Leaves::Nothing);
    let r = rig.go("exec --timeout 5 adytum-test-a -- sleep 60").await;
    assert_eq!(r.code, 1);
    assert!(r.err.contains("may still run"), "{}", r.err);
}

/// A stream that is lost, or a command that writes too much, ends this
/// machine's side alone: the command may go on past its limit.
#[tokio::test]
async fn a_command_lost_sight_of_before_its_limit_takes_its_cell_with_it() {
    struct Broken;
    impl tokio::io::AsyncRead for Broken {
        fn poll_read(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, _: &mut tokio::io::ReadBuf<'_>) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::Error::other("lost")))
        }
    }
    for limited in [true, false] {
        let rig = Rig::new(if limited { "limit-lost" } else { "no-limit-lost" });
        assert_eq!(rig.go("create adytum-test-a").await.code, 0);
        assert_eq!(rig.go("start adytum-test-a").await.code, 0);
        rig.driver.on_stream(|_| Ok(adytum::exec::Duplex::from_parts(Box::new(Broken), Box::new(tokio::io::sink()), Box::new(Endless { killed: true, deaf: false, _held: None }))));
        rig.give_input(b"x");
        let r = rig.go(if limited { "exec --timeout 60 --json adytum-test-a -- id" } else { "exec --json adytum-test-a -- id" }).await;
        assert_eq!((r.code, r.json()["error"]["code"].as_str()), (1, Some("io")), "{}", r.out);
        let left = if limited { CellState::Stopped } else { CellState::Running };
        assert_eq!(rig.driver.state(&"adytum-test-a".parse::<CellName>().unwrap()), Some(left));
    }
}

/// What never started has nothing to end.
#[tokio::test]
async fn a_command_refused_before_it_starts_leaves_its_cell_running() {
    let rig = Rig::new("limit-refused");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    assert_eq!(rig.go("start adytum-test-a").await.code, 0);
    rig.driver.on_stream(|_| Err(adytum::Error::Unsupported { what: "a command with no program".to_owned() }));
    rig.give_input(b"x");
    assert_eq!(rig.go("exec --timeout 5 adytum-test-a -- id").await.code, 1);
    assert_eq!(rig.driver.state(&"adytum-test-a".parse::<CellName>().unwrap()), Some(CellState::Running));
}

/// A command that ends only when it is killed, or not even then.
struct Endless {
    killed: bool,
    deaf: bool,
    _held: Option<tokio::io::DuplexStream>,
}

type Ended<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<adytum::exec::Output, adytum::Error>> + Send + 'a>>;

impl adytum::exec::DuplexControl for Endless {
    /// As `async_trait` writes it, which this crate does not depend on.
    fn finish<'a>(self: Box<Self>) -> Ended<'a>
    where
        Self: 'a,
    {
        Box::pin(async move {
            if !self.killed || self.deaf {
                std::future::pending::<()>().await;
            }
            Ok(adytum::exec::Output::default())
        })
    }

    fn kill(&mut self) {
        self.killed = true;
    }
}

/// With input that is not a terminal the command runs on a stream, which
/// has a clock of its own: one that writes nothing, one that closes its
/// output and goes on, and one whose end is never seen even once killed.
#[tokio::test]
async fn a_command_on_a_stream_is_held_to_its_limit_from_its_start() {
    for (dir, closes_output, deaf) in [("limit-silent", false, false), ("limit-closed", true, false), ("limit-deaf", false, true)] {
        let rig = Rig::new(dir);
        assert_eq!(rig.go("create adytum-test-a").await.code, 0);
        assert_eq!(rig.go("start adytum-test-a").await.code, 0);
        rig.driver.on_stream(move |_| {
            let (ours, theirs) = tokio::io::duplex(64);
            let (read, write) = tokio::io::split(ours);
            // Held open, the far end is a command that writes nothing.
            let held = if closes_output { None } else { Some(theirs) };
            Ok(adytum::exec::Duplex::from_parts(Box::new(read), Box::new(write), Box::new(Endless { killed: false, deaf, _held: held })))
        });
        rig.give_input(b"x");
        let started = std::time::Instant::now();
        let r = tokio::time::timeout(std::time::Duration::from_secs(30), rig.go("exec --timeout 1 adytum-test-a -- sleep 60")).await.expect("held to its limit");
        assert_eq!(r.code, 1, "{}", r.err);
        assert!(r.err.contains("past its limit of 1 s"), "{}", r.err);
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        assert_eq!(rig.driver.state(&"adytum-test-a".parse::<CellName>().unwrap()), Some(CellState::Stopped));
    }
}

#[tokio::test]
async fn a_detached_command_gets_its_limit_from_systemd() {
    let rig = Rig::new("limit-detached");
    assert_eq!(rig.go("create adytum-test-a").await.code, 0);
    assert_eq!(rig.go("start adytum-test-a").await.code, 0);
    assert_eq!(rig.go("exec --detach --timeout 90 adytum-test-a -- sleep 900").await.code, 0);
    let line = rig.calls().pop().unwrap();
    assert!(line.contains("-p RuntimeMaxSec=90 -p TimeoutStopSec=5") && line.ends_with("-- sleep 900"), "{line}");
}

/// The answers of a sound bubblewrap cell in a Lima cell, its seccomp mode
/// as given.
fn verify_answers(seccomp: u8) -> impl FnMut(&adytum::testing::Exec) -> adytum::exec::Output + Send + 'static {
    move |e| match (e.argv[0].as_str(), e.root) {
        ("sh", true) => ok(&format!("env ADYTUM_VERIFY\n{}done 1\n", e.argv[5..].iter().map(|p| format!("unseen {p}\n")).collect::<Vec<_>>().concat())),
        ("sh", false) => {
            let split = e.argv.iter().position(|a| a == "--").unwrap_or(e.argv.len());
            let files = e.argv[split..].iter().skip(1).map(|p| format!("unseen {p}\n")).collect::<Vec<_>>().concat();
            let nets = e.argv[5..split].chunks(4).map(|t| format!("net-{} closed no-connection\n", t[0])).collect::<Vec<_>>().concat();
            ok(&format!(
                "sysname Linux\nrelease 6.8.0\nCapPrm 0000000000000000\nCapEff 0000000000000000\nNoNewPrivs 1\nSeccomp {seccomp}\nnetns net:[2]\ninterface lo\nenv ADYTUM_VERIFY\n{nets}{files}done 1\n"
            ))
        }
        ("readlink", _) => ok("net:[1]\n"),
        ("cat", _) => ok("6.8.0\n"),
        _ => ok(""),
    }
}

#[tokio::test]
async fn verify_exits_0_only_when_every_check_that_applies_passed() {
    let rig = Rig::new("verify");
    assert_eq!(rig.go("create adytum-test-vm --sealed --bubblewrap").await.code, 0);
    assert_eq!(rig.go("create adytum-test-b --kind bubblewrap --parent adytum-test-vm").await.code, 0);
    let r = rig.go("verify adytum-test-b --json").await;
    assert_eq!((r.code, r.json()["error"]["code"].as_str()), (1, Some("cell_not_running")));
    let r = rig.go("verify adytum-test-none --json").await;
    assert_eq!((r.code, r.json()["error"]["code"].as_str()), (1, Some("not_recorded")));
    assert_eq!(rig.go("start adytum-test-b").await.code, 0);

    rig.driver.on_exec(verify_answers(2));
    let r = rig.go("verify adytum-test-b --json").await;
    assert_eq!((r.code, r.json()["ok"].as_bool()), (0, Some(true)), "{}", r.out);
    let checks = r.json()["checks"].as_array().unwrap().clone();
    assert_eq!(checks.len(), 13);
    assert_eq!((checks[0]["code"].as_str(), checks[0]["verdict"].as_str(), checks[0]["checked"].as_bool()), (Some("guest_kernel"), Some("not_applicable"), Some(true)));

    rig.driver.on_exec(verify_answers(0));
    let r = rig.go("verify adytum-test-b").await;
    assert_eq!(r.code, 1);
    assert!(r.out.contains("✕ fail seccomp: No seccomp filter is on") && r.out.trim_end().ends_with("1 failed, 3 not applicable"), "{}", r.out);

    rig.driver.on_exec(|_| failed(127, "no sh"));
    let r = rig.go("verify adytum-test-b --json").await;
    assert_eq!((r.code, r.json()["ok"].as_bool()), (1, Some(false)));
    assert!(r.json()["checks"].as_array().unwrap().iter().all(|c| c["verdict"] != "pass"), "{}", r.out);
    assert_eq!(rig.go("verify adytum-test-b extra").await.code, 2);
    assert_eq!(rig.go("verify pane").await.code, 1);
}
