//! The stdin checks of `adytum exec` that the live and nest suites share.

use std::process::Command;

/// `adytum` with `input` on its stdin: the exit code, stdout and stderr.
fn piped(home: &std::path::Path, args: &[&str], input: &[u8]) -> (i32, Vec<u8>, String) {
    use std::io::Write as _;
    let mut child = Command::new(env!("CARGO_BIN_EXE_adytum"))
        .args(args)
        .env_clear()
        .env("ADYTUM_HOME", home)
        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the binary starts");
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    let feeder = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let out = child.wait_with_output().unwrap();
    feeder.join().unwrap();
    (out.status.code().unwrap_or(-1), out.stdout, String::from_utf8_lossy(&out.stderr).into_owned())
}

/// `adytum exec` with a stdin that stays open, as a script's inherited one
/// does: it must end when the command does. The exit code, or None if it
/// was still running after `secs`.
fn with_open_stdin(home: &std::path::Path, args: &[&str], secs: u64) -> Option<i32> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_adytum"))
        .args(args)
        .env_clear()
        .env("ADYTUM_HOME", home)
        .env("HOME", std::env::var_os("HOME").unwrap_or_default())
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the binary starts");
    let held = child.stdin.take();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    let code = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status.code().unwrap_or(-1));
        }
        if std::time::Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    drop(held);
    code
}

/// A tar of one file, `<dir>/inner/hello.txt`, made on this machine.
fn small_tar(dir: &std::path::Path) -> Vec<u8> {
    std::fs::create_dir_all(dir.join("inner")).unwrap();
    std::fs::write(dir.join("inner/hello.txt"), "through stdin\n").unwrap();
    let out = Command::new("tar").args(["-c", "-f", "-", "-C"]).arg(dir).arg("inner").env("COPYFILE_DISABLE", "1").output().unwrap();
    assert!(out.status.success());
    out.stdout
}

/// `adytum exec` forwards its stdin and passes the exit code through.
pub fn exec_forwards_stdin(home: &std::path::Path, name: &str, folder: &str) {
    let tar = small_tar(&home.join("stdin-src"));
    let (code, _, err) = piped(home, &["exec", name, "--", "mkdir", "-p", folder], b"");
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = piped(home, &["exec", name, "--", "tar", "-x", "-f", "-", "-C", folder], &tar);
    assert_eq!(code, 0, "tar in the cell: {err}");
    let (code, out, err) = piped(home, &["exec", name, "--", "cat", &format!("{folder}/inner/hello.txt")], b"");
    assert_eq!((code, String::from_utf8_lossy(&out).into_owned()), (0, "through stdin\n".to_owned()), "{err}");
    let big: Vec<u8> = (0..2_000_000u32).map(|i| (i % 251) as u8).collect();
    let (code, out, _) = piped(home, &["exec", name, "--", "cat"], &big);
    assert_eq!((code, out.len()), (0, big.len()));
    assert!(out == big, "the bytes changed on the way through the stream");
    let (code, _, err) = piped(home, &["exec", name, "--", "sh", "-c", "cat >/dev/null; echo said >&2; exit 7"], b"ignored");
    assert_eq!(code, 7, "the command's exit code passes through: {err}");
    assert!(err.starts_with("said\n"), "{err}");
    let open = with_open_stdin(home, &["exec", name, "--", "sh", "-c", "exit 3"], 20);
    assert_eq!(open, Some(3), "a finished command ends exec even when its stdin stays open");
}
