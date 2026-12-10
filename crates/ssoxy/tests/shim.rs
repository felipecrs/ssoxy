//! Shims: the real `ssoxy`, linked into a shim directory under another name, runs the real
//! program of that name through ssoxy. The "real program" is another copy of the binary that runs
//! the hidden `probe` client against core's fake upstream.
use ssoxy_core::testkit;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");
const EXE: &str = std::env::consts::EXE_SUFFIX;

/// A user with their own ssoxy home and a directory of programs on PATH behind the shims.
struct User {
    home: tempfile::TempDir,
    bin: tempfile::TempDir,
}

impl User {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
            bin: tempfile::tempdir().unwrap(),
        }
    }

    fn shims(&self) -> PathBuf {
        self.home.path().join("shims")
    }

    fn config(&self) -> PathBuf {
        self.home.path().join("config.jsonc")
    }

    /// Put a copy of ssoxy in the programs directory under `name`.
    fn install(&self, name: &str) {
        let to = self
            .bin
            .path()
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(BIN, to).unwrap();
    }

    /// `program` with the shims first on PATH, then the programs directory. Every run gets a seeded
    /// jar, never a browser's, and opens nothing.
    fn cmd(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let rest = std::env::var_os("PATH").unwrap_or_default();
        let mut path: Vec<PathBuf> = vec![self.shims(), self.bin.path().to_owned()];
        path.extend(std::env::split_paths(&rest));
        let mut cmd = Command::new(program);
        cmd.env("SSOXY_HOME", self.home.path())
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("SSOXY_NOTIFY", "never")
            .env("SSOXY_ASK", "never")
            .env("SSOXY_SEED_COOKIE", "s=1")
            .env("SSOXY_NO_OPEN", "1")
            .env_remove("SSOXY_CONFIG")
            .env_remove("SSOXY_SHIM")
            .env_remove("SSOXY_QUIET")
            .stdin(Stdio::null());
        cmd
    }

    fn ssoxy(&self, args: &[&str]) -> Output {
        self.cmd(BIN).args(args).run()
    }

    /// `shim add <name> <site> <the flags a test run needs> <extra>`
    fn add(&self, name: &str, up: &testkit::FakeUpstream, extra: &[&str]) -> Output {
        self.add_from(Path::new(BIN), name, up, extra)
    }

    /// [`Self::add`] with the ssoxy at `bin`.
    fn add_from(
        &self,
        bin: &Path,
        name: &str,
        up: &testkit::FakeUpstream,
        extra: &[&str],
    ) -> Output {
        let site = up.origin();
        let mut args = vec![
            "shim",
            "add",
            name,
            &site,
            "--method",
            "cookies",
            "--browser",
            "chrome",
        ];
        args.extend(["--env", "T={token}", "--env", "SSOXY_PROBE_URL={url}"]);
        args.extend_from_slice(extra);
        self.cmd(bin).args(&args).run()
    }
}

/// [`Command::output`], tried again while the program is busy (ETXTBSY, Unix): a test thread that
/// forks just as another copies a program holds that file open for writing until its child execs.
trait Run {
    fn run(&mut self) -> Output;
}

impl Run for Command {
    fn run(&mut self) -> Output {
        for _ in 0..50 {
            match self.output() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                out => return out.unwrap(),
            }
        }
        self.output().unwrap()
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// Waits for `cmd`, killing it after 20 seconds: a shim that keeps starting itself never ends.
fn output_within_20_seconds(mut cmd: Command) -> Output {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(20) {
            child.kill().unwrap();
            panic!("still running after 20 seconds");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn a_shim_runs_the_real_program_through_ssoxy() {
    let up = testkit::start();
    let user = User::new();
    user.install("realprobe");

    let bad = user.add("tool", &up, &["--no-such-flag", "--", "realprobe"]);
    assert!(!bad.status.success(), "run's own parser refuses it");
    assert!(
        text(&bad.stderr).contains("--no-such-flag"),
        "{}",
        text(&bad.stderr)
    );
    let first = user.ssoxy(&[
        "shim",
        "add",
        "tool",
        "--method",
        "cookies",
        "--browser",
        "chrome",
        &up.origin(),
    ]);
    assert!(
        text(&first.stderr).contains("give the site's URL first"),
        "{}",
        text(&first.stderr)
    );

    let added = user.add("tool", &up, &["--", "realprobe"]);
    assert!(added.status.success(), "{}", text(&added.stderr));
    // Again with a URL: the file holds the site, and is where it changes.
    let again = user.add("tool", &up, &["--port", "1", "--", "realprobe"]);
    let stderr = text(&again.stderr);
    assert_eq!(again.status.code(), Some(70), "{stderr}");
    assert!(stderr.contains("a site named tool exists"), "{stderr}");
    assert!(
        !std::fs::read_to_string(user.config())
            .unwrap()
            .contains("port")
    );
    // By name: the shim runs this ssoxy already and stays.
    let again = user.ssoxy(&["shim", "add", "tool"]);
    assert!(
        text(&again.stderr).contains("already runs"),
        "{}",
        text(&again.stderr)
    );

    // By its name, found on PATH, like the user types it.
    let out = user
        .cmd("tool")
        .args(["probe", "--bearer-env", "T", "--path", "/echo"])
        .run();
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout}{}", text(&out.stderr));
    assert!(
        stdout.lines().any(|l| l == "STATUS 200"),
        "the proxy took the token and sent the session: {stdout}"
    );
    assert!(stdout.contains("s=1"), "through ssoxy: {stdout}");

    // Quiet unless SSOXY_QUIET says otherwise: the notice of a CSRF retry is one of the lines it
    // leaves out, and so is the warning about a key this ssoxy doesn't know.
    let config = std::fs::read_to_string(user.config()).unwrap();
    std::fs::write(user.config(), config.replacen('{', "{\"newer\": 1,", 1)).unwrap();
    for (quiet, shown) in [(None, false), (Some("0"), true)] {
        let mut cmd = user.cmd("tool");
        if let Some(q) = quiet {
            cmd.env("SSOXY_QUIET", q);
        }
        let build = ["--path", "/jenkins/job/x/build", "--data", "{}"];
        let out = cmd.args(["probe", "--bearer-env", "T"]).args(build);
        let out = out.run();
        let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
        assert!(
            stdout.lines().any(|l| l == "STATUS 200"),
            "{stdout}{stderr}"
        );
        let notice = stderr.contains("wants a CSRF token");
        assert_eq!(notice, shown, "SSOXY_QUIET={quiet:?}: {stderr}");
        let warning = stderr.contains("unknown key `newer`");
        assert_eq!(warning, shown, "SSOXY_QUIET={quiet:?}: {stderr}");
    }

    // What the user types goes as typed: this URL reaches the site itself, without the session,
    // and the placeholders stay the user's.
    let typed = user
        .cmd("tool")
        .args(["probe", "--url", &up.origin(), "--path", "/echo"])
        .run();
    let typed = text(&typed.stdout);
    assert!(typed.lines().any(|l| l == "STATUS 200"), "{typed}");
    assert!(!typed.contains("s=1"), "{typed}");
    let out = user
        .cmd("tool")
        .args([
            "probe",
            "--bearer-env",
            "T",
            "--path",
            "/echo?u={{url}}&t={token}",
        ])
        .run();
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout}{}", text(&out.stderr));
    assert!(
        stdout.contains(r#""query":"u={{url}}&t={token}""#),
        "{stdout}"
    );

    // Bypassed, or started again by its own run's child: the real program alone.
    for (var, value) in [("SSOXY_SHIM_BYPASS", "1"), ("SSOXY_SHIM", "tool")] {
        let out = user
            .cmd("tool")
            .env(var, value)
            .args(["probe", "--url", &up.origin(), "--bearer-env", "T"])
            .run();
        let stdout = text(&out.stdout);
        assert!(out.status.success(), "{var}: {stdout}{}", text(&out.stderr));
        assert!(
            stdout.contains(r#""authorization":"""#),
            "{var}: no token: {stdout}"
        );
    }

    let list = user.ssoxy(&["shim", "list"]);
    let listed = text(&list.stdout);
    assert!(
        listed.starts_with("tool: ssoxy run tool -- realprobe"),
        "{listed}"
    );
    assert!(!listed.contains('!'), "nothing stops it: {listed}");
    let synced = user.ssoxy(&["shim", "sync"]);
    assert!(synced.status.success(), "{}", text(&synced.stderr));
    assert!(
        text(&synced.stderr).contains("already runs"),
        "{}",
        text(&synced.stderr)
    );

    let removed = user.ssoxy(&["shim", "remove", "tool"]);
    assert!(removed.status.success(), "{}", text(&removed.stderr));
    let shim = user
        .shims()
        .join(format!("tool{}", std::env::consts::EXE_SUFFIX));
    assert!(!shim.exists());
    assert!(text(&user.ssoxy(&["shim", "list"]).stdout).starts_with("no shims"));
}

#[test]
fn a_copy_left_by_an_upgrade_hands_the_call_to_its_source() {
    let up = testkit::start();
    let user = User::new();
    user.install("realprobe");
    // A source of the test's own, whose file can change.
    user.install("ssoxy");
    let source = user.bin.path().join(format!("ssoxy{EXE}"));
    let added = user.add_from(&source, "tool", &up, &["--", "realprobe"]);
    assert!(added.status.success(), "{}", text(&added.stderr));
    // The shim made as a copy, then the source upgraded. Removed first: a copy onto the link would
    // write over the source.
    let shim = user.shims().join(format!("tool{EXE}"));
    std::fs::remove_file(&shim).unwrap();
    std::fs::copy(&source, &shim).unwrap();
    let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
    let file = std::fs::File::options().write(true).open(&source).unwrap();
    file.set_modified(hour_ago).unwrap();
    drop(file);
    let listed = text(&user.ssoxy(&["shim", "list"]).stdout);
    assert!(listed.contains("is a copy of an older"), "{listed}");

    // The source takes the call, by the shim's name, and makes the run.
    let out = user
        .cmd("tool")
        .args(["probe", "--bearer-env", "T", "--path", "/echo"])
        .run();
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout}{}", text(&out.stderr));
    assert!(stdout.contains("s=1"), "through ssoxy: {stdout}");
    // What it gets is the name and the arguments as typed. Without the hand-off, the copy would
    // give these arguments to the real program, which refuses them.
    #[cfg(windows)]
    {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        std::fs::copy(system.join(r"System32\cmd.exe"), &source).unwrap();
        let echo = ["/d", "/c", "echo", "%SSOXY_SHIM_NAME%", "a b", "{url}"];
        let out = user.cmd("tool").args(echo).run();
        assert_eq!(
            text(&out.stdout).trim_end(),
            r#"tool "a b" {url}"#,
            "{}",
            text(&out.stderr)
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // A new file renamed into place, as an upgrade does: writing over the file the call just
        // ran can fail with ETXTBSY.
        let echo = "#!/bin/sh\nprintf '%s|' \"$SSOXY_SHIM_NAME\" \"$@\"\n";
        let new = source.with_extension("new");
        std::fs::write(&new, echo).unwrap();
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&new, &source).unwrap();
        let out = user.cmd("tool").args(["a b", "{url}"]).run();
        assert_eq!(
            text(&out.stdout),
            "tool|a b|{url}|",
            "{}",
            text(&out.stderr)
        );
    }
}

/// On Windows a bypassed shim waits for the real program: what that starts and leaves running, such
/// as a browser it opens to log in, outlives the shim as it outlives the program.
#[cfg(windows)]
#[test]
fn what_a_bypassed_program_leaves_running_outlives_the_shim() {
    use std::io::Read;
    use std::sync::mpsc::RecvTimeoutError;
    let up = testkit::start();
    let user = User::new();
    // cmd starts the probe in the background and exits at once. The probe shares the shim's
    // stdout, so the pipe stays open until the probe ends, 5 s on. Bypassed, it gets no
    // SSOXY_PROBE_URL, so its URL goes in the command.
    let site = up.origin();
    let probe = [BIN, "probe", "--url", &site, "--sleep-secs", "5"];
    let leftover = [&["--", "cmd", "/d", "/c", "start", "/b"][..], &probe].concat();
    let added = user.add("tool", &up, &leftover);
    assert!(added.status.success(), "{}", text(&added.stderr));
    let mut shim = user
        .cmd("tool")
        .env("SSOXY_SHIM_BYPASS", "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = shim.stdout.take().unwrap();
    assert!(shim.wait().unwrap().success());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(stdout.read_to_end(&mut Vec::new()).is_ok()));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)),
        Err(RecvTimeoutError::Timeout),
        "the probe the program left running ended with the shim"
    );
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(true));

    // Killed, as an MCP host stops a server, the shim still takes the program and what it started
    // with it: cmd starts one probe in the background and waits for another.
    let long = [BIN, "probe", "--url", &site, "--sleep-secs", "60"];
    let held = [
        &["--", "cmd", "/d", "/c", "start", "/b"][..],
        &long,
        &["&"],
        &long,
    ]
    .concat();
    let added = user.add("held", &up, &held);
    assert!(added.status.success(), "{}", text(&added.stderr));
    let mut shim = user
        .cmd("held")
        .env("SSOXY_SHIM_BYPASS", "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = std::io::BufReader::new(shim.stdout.take().unwrap());
    for _ in 0..2 {
        let mut line = String::new();
        std::io::BufRead::read_line(&mut stdout, &mut line).unwrap();
        assert_eq!(line.trim(), "SLEEPING");
    }
    shim.kill().unwrap();
    shim.wait().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(stdout.read_to_end(&mut Vec::new()).is_ok()));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(true),
        "the program or what it started outlived the shim"
    );
}

#[test]
fn shim_add_refuses_what_would_break_every_call() {
    let up = testkit::start();
    let user = User::new();
    let out = user.add("tool", &up, &["--verbatim-args", "1"]);
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("--verbatim-args is for the shim"),
        "{stderr}"
    );
    let help = user.add("tool", &up, &["--help"]);
    assert!(help.status.success(), "{}", text(&help.stderr));
    assert!(
        text(&help.stdout).contains("Usage:"),
        "{}",
        text(&help.stdout)
    );

    // A command with a directory is saved in full, so it is one program wherever the shim runs.
    let added = user.add("tool", &up, &["--", "bin/tool"]);
    assert!(added.status.success(), "{}", text(&added.stderr));
    let full = std::path::absolute("bin/tool").unwrap();
    let listed = text(&user.ssoxy(&["shim", "list"]).stdout);
    assert!(listed.contains(full.to_str().unwrap()), "{listed}");

    // A name that is already a site, and one that differs from it by case only, which no id is
    // (it would be one file where the filesystem ignores case).
    let out = user.add("tool", &up, &[]);
    let stderr = text(&out.stderr);
    assert!(stderr.contains("a site named tool exists"), "{stderr}");
    let out = user.add("Tool", &up, &[]);
    let stderr = text(&out.stderr);
    assert!(stderr.contains("an id is lowercase"), "{stderr}");

    // A shim whose site is gone says so, instead of running as ssoxy under the tool's name.
    std::fs::write(user.config(), "{}").unwrap();
    let out = user.cmd("tool").arg("list").run();
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(70), "{stderr}");
    assert!(stderr.contains("is a shim, but no site tool"), "{stderr}");
    let synced = user.ssoxy(&["shim", "sync"]);
    assert!(synced.status.success(), "{}", text(&synced.stderr));
    assert!(!user.shims().join(format!("tool{EXE}")).exists());
}

#[test]
fn a_shim_that_finds_another_copy_of_itself_stops() {
    let up = testkit::start();
    let user = User::new();
    let added = user.add("loop", &up, &[]);
    assert!(added.status.success(), "{}", text(&added.stderr));
    // Another copy of the shim past the shim directory, where the real program should be.
    user.install("loop");

    let mut cmd = user.cmd("loop");
    cmd.args(["probe", "--bearer-env", "T"]);
    let out = output_within_20_seconds(cmd);
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(70), "{stderr}");
    assert!(stderr.contains("the loop shim started itself"), "{stderr}");
}

#[test]
fn a_shim_without_its_program_says_so() {
    let up = testkit::start();
    let user = User::new();
    let added = user.add("nothere", &up, &[]);
    assert!(added.status.success(), "{}", text(&added.stderr));
    let out = user.cmd("nothere").run();
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(70), "{stderr}");
    assert!(
        stderr.contains("could not find nothere on PATH"),
        "{stderr}"
    );
    assert!(text(&user.ssoxy(&["shim", "list"]).stdout).contains("nothere is not on PATH"));
}

/// `shim add` and `shim remove` on a file written by hand change only the site's `shim` member:
/// the comments, the layout, the CRLF line ends and the rest stay as they were.
#[test]
fn shims_change_only_their_member_of_a_hand_written_file() {
    let up = testkit::start();
    let user = User::new();
    let url = format!("\t\t\t\"url\": \"{}\", // no trailing slash", up.origin());
    let lines = [
        "// Shared through dotfiles.",
        "{",
        "\t\"method\": \"cookies\",",
        "\t\"sites\": {",
        "\t\t// The build server.",
        "\t\t\"tool\": {",
        &url,
        "\t\t\t\"browser\": \"chrome\",",
        "\t\t},",
        "\t},",
        "}",
        "",
    ];
    let mine = lines.join("\r\n");
    std::fs::write(user.config(), &mine).unwrap();
    let added = user.ssoxy(&["shim", "add", "tool"]);
    assert!(added.status.success(), "{}", text(&added.stderr));
    let after = std::fs::read_to_string(user.config()).unwrap();
    let shim = "\"chrome\",\r\n\t\t\t\"shim\": true,\r\n";
    assert_eq!(after, mine.replace("\"chrome\",\r\n", shim));
    let removed = user.ssoxy(&["shim", "remove", "tool"]);
    assert!(removed.status.success(), "{}", text(&removed.stderr));
    assert_eq!(std::fs::read_to_string(user.config()).unwrap(), mine);
}

/// A site keeps the method typed, whatever the file's default; one of the capture method, which
/// takes the keyboard on every read, can't be a shim.
#[test]
fn a_shim_keeps_the_method_typed_and_refuses_capture() {
    let up = testkit::start();
    let user = User::new();
    let read = || std::fs::read_to_string(user.config()).unwrap();
    std::fs::write(user.config(), "{\"method\": \"extension\"}").unwrap();
    let added = user.add("tool", &up, &[]);
    assert!(added.status.success(), "{}", text(&added.stderr));
    assert!(read().contains("\"method\": \"cookies\""), "{}", read());
    let site = format!(
        "{{\"sites\": {{\"other\": {{\"url\": \"{}\", \"method\": \"capture\", \"browser\": \"chrome\", \"attach\": true}}}}}}",
        up.origin()
    );
    std::fs::write(user.config(), &site).unwrap();
    let out = user.ssoxy(&["shim", "add", "other"]);
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(70), "{stderr}");
    assert!(
        stderr.contains("other: the capture method cannot back a shim"),
        "{stderr}"
    );
    assert_eq!(read(), site, "the site stays as it was");
}

/// A shim of the cookies method needs the browser it reads, from the site or the top of the file.
#[test]
fn a_cookies_shim_needs_a_browser() {
    let up = testkit::start();
    let user = User::new();
    let site = format!(
        "{{\"sites\": {{\"tool\": {{\"url\": \"{}\", \"method\": \"cookies\"}}}}}}",
        up.origin()
    );
    std::fs::write(user.config(), &site).unwrap();
    let out = user.ssoxy(&["shim", "add", "tool"]);
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(70), "{stderr}");
    assert!(
        stderr.contains(
            "tool: the cookies method reads one browser: give the site a \"browser\" \
             (--browser), or the file one at the top"
        ),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(user.config()).unwrap(), site);
}

/// `shim add` saves only the flags typed: what the file gives at the top stays there.
#[test]
fn shim_add_takes_what_the_file_gives_and_saves_only_what_was_typed() {
    let up = testkit::start();
    let user = User::new();
    let read = || std::fs::read_to_string(user.config()).unwrap();
    let site = up.origin();
    let add = [
        "shim",
        "add",
        "tool",
        &site,
        "--method",
        "cookies",
        "--env",
        "T={token}",
        "--",
        "realprobe",
    ];
    // No browser anywhere: refused, and nothing written.
    let out = user.ssoxy(&add);
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(70), "{stderr}");
    assert!(stderr.contains("--browser"), "{stderr}");
    assert!(!user.config().exists());
    // The file's browser does.
    std::fs::write(user.config(), "{\"browser\": \"chrome\"}").unwrap();
    let out = user.ssoxy(&add);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(read().matches("\"browser\"").count(), 1, "{}", read());
    // A test hook would be dropped: refused.
    let out = user.ssoxy(&["shim", "add", "hook", &site, "--no-open"]);
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("a site has no key for --no-open"),
        "{stderr}"
    );
}

/// `shim sync --dry-run` lists the shim it would make and the file it would remove, and changes
/// neither.
#[test]
fn shim_sync_dry_run_lists_the_changes_and_makes_none() {
    let up = testkit::start();
    let user = User::new();
    let added = user.add("tool", &up, &[]);
    assert!(added.status.success(), "{}", text(&added.stderr));
    let shim = user.shims().join(format!("tool{EXE}"));
    std::fs::remove_file(&shim).unwrap();
    let orphan = user.shims().join(format!("old{EXE}"));
    std::fs::write(&orphan, "not a shim").unwrap();

    let out = user.ssoxy(&["shim", "sync", "--dry-run"]);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "{stderr}");
    assert!(
        stdout.contains(&format!("would link {}", shim.display())),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("would remove {}", orphan.display())),
        "{stdout}"
    );
    assert!(shim.symlink_metadata().is_err(), "the shim was not made");
    assert!(orphan.exists(), "the file was not removed");

    // Without it, it does both.
    let out = user.ssoxy(&["shim", "sync"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(shim.symlink_metadata().is_ok());
    assert!(!orphan.exists());
}

/// No file read, for whatever reason, is no reason to remove the shims; a link to nothing is an
/// error, not an empty file.
#[test]
fn shim_sync_keeps_the_shims_when_it_reads_no_file() {
    let up = testkit::start();
    let user = User::new();
    let added = user.add("tool", &up, &[]);
    assert!(added.status.success(), "{}", text(&added.stderr));
    let shim = user.shims().join(format!("tool{EXE}"));
    let typo = user.home.path().join("confg.jsonc");
    let out = user
        .cmd(BIN)
        .args(["shim", "sync"])
        .env("SSOXY_CONFIG", &typo)
        .run();
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("so the shims in"), "{stderr}");
    assert!(shim.symlink_metadata().is_ok(), "the shim stays");

    // The config file a link into a dotfiles checkout that isn't there.
    let link = user.home.path().join("linked.jsonc");
    let gone = user.home.path().join("dotfiles").join("config.jsonc");
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&gone, &link);
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&gone, &link);
    if let Err(e) = linked {
        eprintln!("no file links here (Developer Mode is off): {e}");
        return;
    }
    for args in [
        &["shim", "sync"][..],
        &["shim", "add", "x", &up.origin()],
        &["run", "tool"],
    ] {
        let out = user.cmd(BIN).args(args).env("SSOXY_CONFIG", &link).run();
        let stderr = text(&out.stderr);
        assert_eq!(out.status.code(), Some(70), "{args:?}: {stderr}");
        assert!(stderr.contains("which doesn't exist"), "{args:?}: {stderr}");
    }
    assert!(shim.symlink_metadata().is_ok(), "the shim stays");
    assert!(
        !user.home.path().join("dotfiles").exists(),
        "nothing made through the link"
    );
}

/// A relative SSOXY_CONFIG would name another file in each directory; `--version` doesn't need it.
#[test]
fn a_relative_config_path_is_refused_where_it_is_read() {
    let user = User::new();
    let version = user
        .cmd(BIN)
        .arg("--version")
        .env("SSOXY_CONFIG", "config.jsonc")
        .run();
    assert!(version.status.success(), "{}", text(&version.stderr));
    let out = user
        .cmd(BIN)
        .args(["run", "tool"])
        .env("SSOXY_CONFIG", "config.jsonc")
        .run();
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(70), "{stderr}");
    assert!(
        stderr.contains("SSOXY_CONFIG is config.jsonc, a relative path"),
        "{stderr}"
    );
}
