//! Project tasks, run through mise.
//!
//! `cargo xtask e2e [test arguments]` runs the capture method's end-to-end tests in a disposable Windows
//! VM, building its image first if there isn't one. On Windows it drives Docker through WSL; on Linux
//! it uses the system Docker directly. It builds `ssoxy` and the tests itself,
//! unless `SSOXY_E2E_EXE` and `SSOXY_E2E_TEST_EXE` point at prebuilt
//! Windows binaries, which is how CI passes in exes cross-built on a Windows runner.
//!
//! `cargo xtask e2e-wayland <gnome|kde> [test arguments]` runs the same tests in a Wayland desktop
//! container, and `cargo xtask e2e-sso [--argocd|--vault] [scenarios]` runs the SSO lab: real MCP
//! servers through `ssoxy` against real apps behind a single sign-on, in Linux containers.
//! See docs/e2e-tests.md.
//!
//! `cargo xtask plugins [--version X.Y.Z] [OUT]` writes the tree of the `felipecrs/agent-plugins`
//! repository (docs/adr/0046-agent-plugins.md): default output `target/agent-plugins`.

use std::io::{self, BufRead, BufReader};
use std::mem::DropGuard;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, thread};
use xshell::{Cmd, Shell, cmd};

#[path = "../../e2e/src/consts.rs"]
mod consts;
mod plugins;

type Result<T = (), E = Box<dyn std::error::Error>> = std::result::Result<T, E>;

const CONTAINER: &str = "ssoxy-e2e";
const INSTALL_TIMEOUT: Duration = Duration::from_secs(7200);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(300);
const BOOT_ATTEMPTS: u32 = 3;
const BOOT_TIMEOUT: Duration = Duration::from_secs(300);
const TEST_TIMEOUT: Duration = Duration::from_secs(1200);
const POLL_INTERVAL: Duration = Duration::from_secs(5);
const PULL_ATTEMPTS: u32 = 4;
/// The wait before the second pull, doubled before each one after: 10, 20 and 40 seconds, which
/// outlast a registry's per-minute 429 window (GHCR's say "allowed: 44000/minute").
const PULL_RETRY_DELAY: Duration = Duration::from_secs(10);
/// Runs logon.ps1 from the shared folder at every logon, once the folder is reachable.
/// UAC is off in dockur's Windows, so it runs elevated.
const REGISTER_LOGON_SCRIPT: &str = r#"reg add HKLM\Software\Microsoft\Windows\CurrentVersion\Run /v SsoxyE2E /t REG_SZ /f /d "powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -Command while (-not (Test-Path \\host.lan\Data\logon.ps1)) { Start-Sleep 2 }; & \\host.lan\Data\logon.ps1""#;

fn main() -> Result {
    let mut args = env::args().skip(1);
    let code = match (args.next().as_deref(), args.next()) {
        (Some("e2e"), first) => e2e(&first.into_iter().chain(args).collect::<Vec<_>>())?,
        (Some("e2e-wayland"), Some(desktop)) => e2e_wayland(&desktop, &args.collect::<Vec<_>>())?,
        (Some("e2e-sso"), first) => e2e_sso(&first.into_iter().chain(args).collect::<Vec<_>>())?,
        (Some("plugins"), first) => {
            plugins_command(&first.into_iter().chain(args).collect::<Vec<_>>())?;
            0
        }
        _ => {
            return Err(
                "usage: cargo xtask plugins [--version X.Y.Z] [OUT] | cargo xtask e2e [test arguments] | cargo xtask e2e-wayland <gnome|kde> [test arguments] | cargo xtask e2e-sso [--argocd|--vault] [scenarios]"
                    .into(),
            );
        }
    };
    std::process::exit(code)
}

/// `cargo xtask plugins [--version X.Y.Z] [OUT]`: the agent plugins' repository, written to `OUT`.
fn plugins_command(args: &[String]) -> Result {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut version = env!("CARGO_PKG_VERSION").to_owned();
    let mut out = root.join("target/agent-plugins");
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" => version = args.next().ok_or("--version needs a value")?.clone(),
            _ => out = PathBuf::from(arg),
        }
    }
    let files = plugins::build(&out, &version, root)?;
    println!(
        "{} files for ssoxy {version} in {}",
        files.len(),
        out.display()
    );
    Ok(())
}

/// Runs the screen-method tests in a Wayland desktop container (`e2e/linux/<desktop>.Dockerfile`)
/// and returns their exit code. The binaries are Linux builds: native on a Linux host, built in WSL
/// with the repository's mise toolchain on Windows, where Docker runs too. See docs/e2e-tests.md.
fn e2e_wayland(desktop: &str, test_args: &[String]) -> Result<i32> {
    let sh = Shell::new()?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    sh.change_dir(root);
    let linux = Linux::new(&sh)?;
    let repo = linux.repo(root)?;
    let cargo = |args: &str| linux.cargo(&repo, args);
    let capture = built_executable(
        cargo("build --package ssoxy --features test-hooks --locked"),
        "ssoxy",
    )?;
    let tests = built_executable(
        cargo("test --package ssoxy-e2e --locked --no-run"),
        "screen",
    )?;

    let dockerfile = fs::read_to_string(root.join(format!("e2e/linux/{desktop}.Dockerfile")))?;
    for base in dockerfile_images(&dockerfile, None) {
        pull_image(&linux, &base)?;
    }
    let image = format!("ssoxy-e2e-{desktop}");
    let context = format!("{repo}/e2e/linux");
    // An Ubuntu mirror for the GNOME image, if the default archive is slow or unreachable here.
    let mirror = format!(
        "UBUNTU_MIRROR={}",
        env::var("SSOXY_E2E_UBUNTU_MIRROR").unwrap_or_default()
    );
    linux
        .cmd("docker")
        .args(["build", "--progress=plain", "--tag", &image])
        .args(["--build-arg", &mirror])
        .args([
            "--file",
            &format!("{context}/{desktop}.Dockerfile"),
            &context,
        ])
        .run()?;
    // The image's entrypoint starts the desktop and keeps it running; the tests then run inside its
    // session through in-session.sh.
    let desktop = Container::new(&linux, &image);
    let mount = |from: &Path, to: &str| format!("{}:{to}:ro", from.display());
    linux
        .cmd("docker")
        .args([
            "run",
            "--detach",
            "--name",
            &desktop.name,
            "--shm-size",
            "1g",
        ])
        // Chrome's sandbox needs the namespaces a default seccomp profile blocks in a container.
        .args(["--security-opt", "seccomp=unconfined"])
        .args(["--volume", &mount(&capture, "/e2e/ssoxy")])
        .args(["--volume", &mount(&tests, "/e2e/screen")])
        .arg(&image)
        .ignore_stdout()
        .run()?;
    let exec = linux
        .cmd("docker")
        .args(["exec", "--env", "CI=1"])
        .args(["--env", "SSOXY_BIN=/e2e/ssoxy"])
        .args([&desktop.name, "/usr/local/bin/in-session.sh", "/e2e/screen"])
        .args(test_args);
    let code = Command::from(exec).status()?.code().unwrap_or(1);
    if code != 0 {
        // The desktop's own log and the stand-in user's errors, kept for CI to upload: the
        // container goes when the guard drops.
        let dir = root.join("target/e2e-wayland-logs").join(&image);
        fs::create_dir_all(&dir)?;
        let save = |file: &str, out: std::process::Output| {
            fs::write(dir.join(file), [out.stdout, out.stderr].concat())
        };
        let logs = linux.cmd("docker").args(["logs", &desktop.name]);
        save("desktop.log", logs.ignore_status().quiet().output()?)?;
        // The session's own logs: user.py's errors, and on GNOME the shell's and the session's
        // (gnome-session.sh writes them there); `docker logs` has only the entrypoint's.
        for file in ["user.err", "shell.log", "session.log"] {
            let read = linux.cmd("docker").args([
                "exec",
                &desktop.name,
                "/usr/local/bin/in-session.sh",
                "sh",
                "-c",
                &format!("cat \"$XDG_RUNTIME_DIR/{file}\""),
            ]);
            save(file, read.ignore_status().quiet().output()?)?;
        }
        eprintln!("the desktop's logs are in {}", dir.display());
    }
    Ok(code)
}

/// Runs the SSO lab (`e2e/sso/compose.yaml`) and returns the exit code of its runner, which runs the
/// named scenarios (all but the slow ones when none is named). It builds a Linux `ssoxy` the
/// way [`e2e_wayland`] builds its binaries and mounts it into the lab's client. With `--argocd` or
/// `--vault` the lab is that app's (`e2e/sso/compose.<app>.yaml`) instead of the Grafanas. See
/// docs/e2e-tests.md.
fn e2e_sso(args: &[String]) -> Result<i32> {
    let (labs, scenarios): (Vec<_>, Vec<_>) = args
        .iter()
        .partition(|a| ["--argocd", "--vault"].contains(&a.as_str()));
    if labs.len() > 1 {
        return Err("pick one of --argocd and --vault".into());
    }
    let sh = Shell::new()?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    sh.change_dir(root);
    let linux = Linux::new(&sh)?;
    let repo = linux.repo(root)?;
    // Built against the host's glibc, so the host's must be no newer than the client's (Debian trixie,
    // 2.41).
    let cookies = built_executable(
        linux.cargo(&repo, "build --package ssoxy --locked"),
        "ssoxy",
    )?;
    let mut files = vec![format!("{repo}/e2e/sso/compose.yaml")];
    for lab in labs {
        files.push(format!("{repo}/e2e/sso/compose.{}.yaml", &lab[2..]));
    }
    let lab = Lab {
        linux: &linux,
        files,
        cookies: cookies.display().to_string(),
    };
    // Runs share the project, its ports and volumes, so only one can run at a time.
    let running = lab
        .compose()
        .args(["ps", "--format", "{{.Project}}"])
        .read()?;
    if let Some(project) = running.lines().next() {
        let docker = if cfg!(windows) {
            "wsl.exe docker"
        } else {
            "docker"
        };
        return Err(format!(
            "Another run is using the SSO lab. If none is, take it down with: {docker} compose --project-name {project} down --volumes"
        )
        .into());
    }
    let _down = DropGuard::new(&lab, Lab::down);
    // Clears stopped containers an interrupted run left (the guard above refuses a running lab).
    lab.down();
    // The client's stage, which is the chosen lab's.
    let config = lab
        .compose()
        .args(["--profile", "client", "config", "--format", "json"])
        .read()?;
    let config: serde_json::Value = serde_json::from_str(&config)?;
    let target = config["services"]["client"]["build"]["target"].as_str();
    let client = fs::read_to_string(root.join("e2e/sso/client/Dockerfile"))?;
    for image in dockerfile_images(&client, target) {
        pull_image(&linux, &image)?;
    }
    // The images of the services the client depends on, which are the chosen lab's.
    pull("the lab's images", || {
        lab.compose().args([
            "--profile",
            "client",
            "pull",
            "--quiet",
            "--policy",
            "missing",
            "--include-deps",
            "--ignore-buildable",
            "client",
        ])
    })?;
    // Starts the services the client depends on, which are the chosen lab's, then the client.
    let run = lab
        .compose()
        .args([
            "--profile",
            "client",
            "run",
            "--rm",
            "--build",
            "--quiet-pull",
            "client",
        ])
        .args(scenarios);
    let code = Command::from(run).status()?.code().unwrap_or(1);
    if code != 0 {
        // Kept for CI to upload: the lab goes when the guard drops.
        let dir = root.join("target/e2e-sso-logs");
        fs::create_dir_all(&dir)?;
        let logs = lab.compose().args(["logs", "--no-color", "--timestamps"]);
        let out = logs.ignore_status().quiet().output()?;
        fs::write(dir.join("lab.log"), [out.stdout, out.stderr].concat())?;
        eprintln!("the lab's logs are in {}", dir.display());
    }
    Ok(code)
}

/// The SSO lab's compose project.
struct Lab<'a> {
    linux: &'a Linux<'a>,
    /// compose.yaml and its overlays, as the Linux side sees them.
    files: Vec<String>,
    /// The Linux ssoxy the client mounts.
    cookies: String,
}

impl Lab<'_> {
    fn compose(&self) -> Cmd<'_> {
        self.linux
            .cmd("env")
            .arg(format!("SSOXY_BIN={}", self.cookies))
            // WSL doesn't inherit Windows' environment: ARGOCD_SESSION_DURATION for argocd-renewal,
            // which needs short sessions, and SSOXY_LAB_BROWSER for the browser the client logs in with.
            .args(
                env::var("ARGOCD_SESSION_DURATION").map(|d| format!("ARGOCD_SESSION_DURATION={d}")),
            )
            .args(env::var("SSOXY_LAB_BROWSER").map(|b| format!("SSOXY_LAB_BROWSER={b}")))
            .args(["docker", "compose"])
            .args(self.files.iter().flat_map(|f| ["--file", f]))
    }

    fn down(&self) {
        let _ = self
            .compose()
            .args([
                "--profile",
                "client",
                "down",
                "--volumes",
                "--remove-orphans",
            ])
            .quiet()
            .ignore_stdout()
            .ignore_stderr()
            .run();
    }
}

/// A desktop container, named after its image and removed on drop (and before it starts, in case an
/// interrupted run left it behind).
struct Container<'a> {
    linux: &'a Linux<'a>,
    name: String,
}

impl<'a> Container<'a> {
    fn new(linux: &'a Linux<'a>, name: &str) -> Self {
        let container = Self {
            linux,
            name: name.to_owned(),
        };
        container.remove();
        container
    }

    fn remove(&self) {
        let _ = self
            .linux
            .cmd("docker")
            .args(["rm", "--force", &self.name])
            .quiet()
            .ignore_stdout()
            .ignore_stderr()
            .run();
    }
}

impl Drop for Container<'_> {
    fn drop(&mut self) {
        self.remove();
    }
}

/// Returns the tests' exit code.
fn e2e(test_args: &[String]) -> Result<i32> {
    let sh = Shell::new()?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    sh.change_dir(root);
    // The tests run inside the Windows VM, so they need Windows binaries. On a Linux host the xtask
    // can't build those, so CI cross-builds them on a Windows runner and passes them in; everywhere
    // else the xtask builds them itself.
    let (capture_app, tests) = match (
        env::var_os("SSOXY_E2E_EXE"),
        env::var_os("SSOXY_E2E_TEST_EXE"),
    ) {
        (Some(capture), Some(test)) => (PathBuf::from(capture), PathBuf::from(test)),
        _ => (
            built_executable(
                cmd!(
                    sh,
                    "cargo build --package ssoxy --release --features test-hooks --locked"
                ),
                "ssoxy",
            )?,
            built_executable(
                cmd!(sh, "cargo test --package ssoxy-e2e --locked --no-run"),
                "screen",
            )?,
        ),
    };

    let linux = Linux::new(&sh)?;
    // Runs share the container, its port and the cache, so only one can run at a time.
    let filter = format!("name=^{CONTAINER}$");
    if !linux
        .cmd("docker")
        .args(["ps", "--quiet", "--filter", &filter])
        .read()?
        .is_empty()
    {
        let docker = if cfg!(windows) {
            "wsl.exe docker"
        } else {
            "docker"
        };
        return Err(format!(
            "Another run is using the VM. If none is, remove it with: {docker} rm --force {CONTAINER}"
        )
        .into());
    }
    pull_image(&linux, consts::DOCKUR_IMAGE)?;
    // CI points this at a roomy scratch mount; local runs use the home cache.
    let cache =
        env::var("SSOXY_E2E_CACHE").unwrap_or_else(|_| format!("{}/.cache/ssoxy-e2e", linux.home));
    let storage = format!("{cache}/windows");
    linux.cmd("mkdir").args(["-p", &cache]).run()?;
    // Remove what interrupted runs left behind.
    linux
        .cmd("find")
        .args([
            &cache,
            "-mindepth",
            "1",
            "-maxdepth",
            "1",
            "-name",
            "shared.*",
        ])
        .args(["-exec", "rm", "-rf", "{}", "+"])
        .run()?;
    let shared = linux
        .cmd("mktemp")
        .args(["-d", &format!("{cache}/shared.XXXXXX")])
        .read()?;
    let vm = Vm {
        linux: &linux,
        storage: &storage,
        shared: &shared,
    };
    // Served from the shared folder, so changing it doesn't need a new image.
    fs::copy(root.join("e2e").join("logon.ps1"), vm.file("logon.ps1"))?;

    // Written once the image is complete, so an interrupted build starts over. To rebuild the
    // image, delete the cache folder.
    let built = format!("{storage}/ssoxy-e2e-built");
    if !linux.host_path(&built).exists() {
        println!(
            "Building the Windows image first, which takes 10 to 30 minutes. Watch it at http://localhost:8006"
        );
        // The screen method needs Chrome in a standard install location, so bake it into the image.
        // Downloaded once to the cache and copied into the shared folder for logon.ps1 to install.
        let chrome = format!("{cache}/{}", consts::CHROME_MSI_NAME);
        // The URL serves the latest Chrome, so pin the image: verify the hash and reuse the cache
        // only while it still matches, rather than silently baking a new Chrome into the image.
        let cached_ok = linux.host_path(&chrome).exists()
            && sha256(&linux, &chrome)? == consts::CHROME_MSI_SHA256;
        if !cached_ok {
            let partial = format!("{chrome}.partial");
            // dl.google.com sometimes resets the HTTP/2 stream mid-download (curl exit 92), which
            // plain --retry does not count as transient. curl truncates the file before each retry.
            linux
                .cmd("curl")
                .args(["--fail", "--location", "--silent", "--show-error"])
                .args(["--retry", "5", "--retry-all-errors"])
                .args(["--output", &partial, consts::CHROME_MSI_URL])
                .run()?;
            let got = sha256(&linux, &partial)?;
            if got != consts::CHROME_MSI_SHA256 {
                linux.cmd("rm").args(["-f", &partial]).run()?;
                return Err(format!(
                    "the Chrome MSI at {} has SHA-256 {got}, not the pinned {} (Chrome {}). Chrome \
                     likely rolled forward; download it, re-hash it, and bump CHROME_MSI_VERSION and \
                     CHROME_MSI_SHA256 in e2e/src/consts.rs",
                    consts::CHROME_MSI_URL,
                    consts::CHROME_MSI_SHA256,
                    consts::CHROME_MSI_VERSION,
                )
                .into());
            }
            linux.cmd("mv").args([&partial, &chrome]).run()?;
        }
        fs::copy(linux.host_path(&chrome), vm.file(consts::CHROME_MSI_NAME))?;
        // The VM's Samba server reads the shared folder as another user.
        linux.cmd("chmod").args(["-R", "a+rwX", &shared]).run()?;

        linux.cmd("rm").args(["-rf", &storage]).run()?;
        linux.cmd("mkdir").args(["-p", &storage]).run()?;
        // Dockur runs COMMAND at the end of setup. It makes Windows run logon.ps1 at every logon.
        vm.boot(&["--env", &format!("COMMAND={REGISTER_LOGON_SCRIPT}")])?;
        // logon.ps1 installs Chrome, writes this and powers off at the first logon, since no tests
        // are in the shared folder yet.
        vm.wait_for_file("provisioned", INSTALL_TIMEOUT)?;
        wait_until("the VM to power off", SHUTDOWN_TIMEOUT, || {
            Ok(!vm.running()?)
        })?;
        fs::remove_file(vm.file("provisioned"))?;
        fs::remove_file(vm.file(consts::CHROME_MSI_NAME))?;
        linux.cmd("touch").arg(&built).run()?;
    }

    fs::copy(&tests, vm.file("e2e.exe"))?;
    fs::copy(&capture_app, vm.file("ssoxy.exe"))?;
    // One line, since logon.ps1 reads only the first.
    fs::write(vm.file("test-args"), test_args.join(" ") + "\n")?;
    // The VM's Samba server reads and writes these as another user.
    linux.cmd("chmod").args(["-R", "a+rwX", &shared]).run()?;

    // A boot occasionally hangs before reaching the desktop, so try again.
    for attempt in 1..=BOOT_ATTEMPTS {
        // -snapshot throws away everything the VM writes to its disk, so every run starts clean.
        vm.boot(&["--env", "ARGUMENTS=-snapshot"])?;
        if let Err(e) = vm.wait_for_file("started", BOOT_TIMEOUT) {
            eprintln!("Boot attempt {attempt} failed: {e}");
            continue;
        }
        let finished = vm.wait_for_file("exit-code", TEST_TIMEOUT);
        if let Ok(log) = fs::read_to_string(vm.file("tests.log")) {
            print!("{}", log.replace("\r\n", "\n"));
        }
        finished?;
        let code = fs::read_to_string(vm.file("exit-code"))?;
        return Ok(code.trim().parse()?);
    }
    Err(format!("The VM did not boot after {BOOT_ATTEMPTS} attempts.").into())
}

/// Runs a cargo build and returns where it put the executable of the target named `name`.
fn built_executable(cargo: Cmd, name: &str) -> Result<PathBuf> {
    // Cargo still prints compiler errors with this one.
    let messages = cargo
        .arg("--message-format=json-render-diagnostics")
        .read()?;
    messages
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| message["target"]["name"] == name)
        .find_map(|message| message["executable"].as_str().map(PathBuf::from))
        .ok_or_else(|| format!("cargo didn't build {name}").into())
}

/// The lowercase-hex SHA-256 of a file on the Linux side.
fn sha256(linux: &Linux, path: &str) -> Result<String> {
    let out = linux.cmd("sha256sum").arg(path).read()?;
    out.split_whitespace()
        .next()
        .map(str::to_owned)
        .ok_or_else(|| format!("sha256sum printed nothing for {path}").into())
}

/// The images the `target` stage of a Dockerfile builds from (the last stage when `None`, as with
/// `docker build`): those in the `FROM` lines and `COPY --from` of that stage and of the stages it uses.
/// shortcut: an image it misses (`RUN --mount=from=`, a name built from an `ARG`) is still pulled by
/// the build, only without [`pull`]'s retries; parse those too if a Dockerfile starts using them.
fn dockerfile_images(dockerfile: &str, target: Option<&str>) -> Vec<String> {
    // Each stage's name and the images or stages it builds from.
    let mut stages: Vec<(Option<String>, Vec<&str>)> = Vec::new();
    for line in dockerfile.lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some(word) if word.eq_ignore_ascii_case("FROM") => {
                let mut words = words.filter(|w| !w.starts_with("--"));
                let base = words.next();
                // FROM <image> AS <stage>
                let name = words.nth(1).map(str::to_ascii_lowercase);
                stages.push((name, base.into_iter().collect()));
            }
            Some(word) if word.eq_ignore_ascii_case("COPY") => {
                if let (Some(stage), Some(from)) = (
                    stages.last_mut(),
                    words.find_map(|w| w.strip_prefix("--from=")),
                ) {
                    stage.1.push(from);
                }
            }
            _ => {}
        }
    }
    // The stage `name` refers to, by name or index, among the first `before`.
    let stage = |name: &str, before: usize| {
        let name = name.to_ascii_lowercase();
        name.parse().ok().filter(|&i| i < before).or_else(|| {
            stages[..before]
                .iter()
                .position(|s| s.0.as_ref() == Some(&name))
        })
    };
    // docker build reports an unknown target, so none needs reporting here.
    let mut todo: Vec<usize> = match target {
        Some(target) => stage(target, stages.len()).into_iter().collect(),
        None => stages.len().checked_sub(1).into_iter().collect(),
    };
    let mut used = vec![false; stages.len()];
    while let Some(i) = todo.pop() {
        if !std::mem::replace(&mut used[i], true) {
            todo.extend(stages[i].1.iter().filter_map(|from| stage(from, i)));
        }
    }
    let mut images = Vec::<String>::new();
    for (i, (_, froms)) in stages.iter().enumerate().filter(|(i, _)| used[*i]) {
        for &from in froms {
            if stage(from, i).is_none()
                && from != "scratch"
                && !from.contains('$')
                && !images.iter().any(|image| image == from)
            {
                images.push(from.to_owned());
            }
        }
    }
    images
}

/// Pulls `image` with [`pull`] unless Docker has it already, so `docker build` and `docker run` use
/// the local one. A `name:tag@digest` is then also tagged `name:tag`: a pull by digest keeps no tag,
/// and BuildKit looks a local image up by its tag before checking the digest (`getImageByRef` in
/// moby/buildkit's util/resolver/pool.go), so without the tag the build asks the registry again.
fn pull_image(linux: &Linux, image: &str) -> Result {
    let docker = || linux.cmd("docker");
    let inspect = docker().args(["image", "inspect", image]);
    if inspect
        .quiet()
        .ignore_stdout()
        .ignore_stderr()
        .run()
        .is_err()
    {
        pull(image, || docker().args(["pull", image]))?;
    }
    // TODO: remove once BuildKit's prefer-local lookup finds an image pulled by digest (upstream
    // issue drafted, to be filed by the owner).
    // The last path segment, so a registry's port isn't taken for a tag.
    if let Some((tagged, _)) = image.split_once('@')
        && tagged.rsplit('/').next().is_some_and(|n| n.contains(':'))
    {
        docker().args(["tag", image, tagged]).run()?;
    }
    Ok(())
}

/// Runs a pull, and runs it again after a pause when it fails on a transient registry error. Docker's
/// own retries miss the failures CI met: `max-download-attempts` covers only the legacy image
/// store's layer downloads (moby's daemon/images/service.go), and BuildKit's retry handler skips 429s
/// (moby/buildkit's util/resolver/retryhandler/retry.go). So the e2e tasks pull what they need before
/// they build or start anything, and never retry a failed build or test.
// TODO: remove, with the pulls ahead of the builds, once Docker retries transient pull errors itself:
// `docker pull` and `docker run` (https://github.com/moby/moby/issues/49722), BuildKit on a
// registry's 429 and compose (upstream issues drafted, to be filed by the owner).
fn pull<'a>(what: &str, cmd: impl Fn() -> Cmd<'a>) -> Result {
    let (mut attempt, mut delay) = (1, PULL_RETRY_DELAY);
    loop {
        // Errors are shown as they come, and kept to tell a transient one from the rest.
        let mut child = Command::from(cmd()).stderr(Stdio::piped()).spawn()?;
        let mut stderr = String::new();
        // Lossy, as wsl.exe writes its own errors in UTF-16 on a non-English Windows.
        let read = BufReader::new(child.stderr.take().expect("stderr is piped"))
            .split(b'\n')
            .try_for_each(|line| {
                let line = String::from_utf8_lossy(&line?).into_owned();
                eprintln!("{line}");
                stderr += &line;
                stderr.push('\n');
                io::Result::Ok(())
            });
        // Waited on even when reading failed; the pipe is closed by then, so the child can't block.
        let status = child.wait()?;
        read?;
        if status.success() {
            return Ok(());
        }
        let reason = match transient_error(&stderr) {
            Some(reason) if attempt < PULL_ATTEMPTS => reason,
            Some(_) => {
                return Err(format!(
                    "pulling {what} failed {PULL_ATTEMPTS} times on transient registry errors"
                )
                .into());
            }
            None => return Err(format!("pulling {what} failed").into()),
        };
        attempt += 1;
        // GitHub Actions shows a ::warning:: line as an annotation on the run, so a retry stays visible.
        let warning = if env::var_os("GITHUB_ACTIONS").is_some() {
            "::warning::"
        } else {
            ""
        };
        println!(
            "{warning}Pulling {what} failed on a transient registry error, trying again in {}s (attempt {attempt} of {PULL_ATTEMPTS}): {reason}",
            delay.as_secs()
        );
        thread::sleep(delay);
        delay *= 2;
    }
}

/// The line of a pull's errors that names a transient failure: a registry's 429, or one BuildKit's
/// retry handler retries (a 5xx, an EOF, a reset or closed connection, a timeout). Matched as Go and
/// the registries spell them, so an image or host name in a progress line doesn't match.
fn transient_error(stderr: &str) -> Option<&str> {
    const TRANSIENT: &[&str] = &[
        "Too Many Requests",
        "toomanyrequests",
        // GHCR's 429 message alone, as `docker pull` prints it: "error from registry: retry-after: …".
        "retry-after:",
        "Internal Server Error",
        "Bad Gateway",
        "Service Unavailable",
        "Gateway Timeout",
        "connection reset by peer",
        "broken pipe",
        "use of closed network connection",
        "i/o timeout",
        "TLS handshake timeout",
        "Client.Timeout exceeded",
    ];
    stderr.lines().map(str::trim).find(|line| {
        TRANSIENT.iter().any(|t| line.contains(t))
            // io.EOF and io.ErrUnexpectedEOF, as a word of its own.
            || line.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "EOF")
    })
}

/// Polls `done` until it returns true.
fn wait_until(what: &str, timeout: Duration, mut done: impl FnMut() -> Result<bool>) -> Result {
    let start = Instant::now();
    while !done()? {
        if start.elapsed() > timeout {
            return Err(
                format!("Timed out after {}s waiting for {what}.", timeout.as_secs()).into(),
            );
        }
        thread::sleep(POLL_INTERVAL);
    }
    Ok(())
}

/// The Linux side, where Docker and the VM's files live. On Windows that is WSL, reached through
/// `wsl.exe`; on Linux it is the host itself, used directly.
struct Linux<'a> {
    sh: &'a Shell,
    home: String,
    /// The Windows-to-WSL bridge, or `None` on a Linux host, where paths and Docker are local.
    wsl: Option<Wsl>,
}

/// How a Windows host reaches WSL, where Docker runs.
struct Wsl {
    /// The UNC prefix that reaches WSL's files from Windows.
    root: PathBuf,
    /// WSL powers off when its last `wsl.exe` exits, taking Docker with it, so hold one open.
    _keep_alive: KillOnDrop,
}

impl<'a> Linux<'a> {
    fn new(sh: &'a Shell) -> Result<Self> {
        // On a Linux host, Docker and the files are local, so there is no WSL bridge.
        if !cfg!(windows) {
            return Ok(Self {
                sh,
                home: env::var("HOME")?,
                wsl: None,
            });
        }
        let keep_alive = Command::new("wsl.exe")
            .args(["--exec", "sleep", "infinity"])
            .stdin(Stdio::null())
            .spawn()?;
        let keep_alive = KillOnDrop(keep_alive);
        let vars = cmd!(sh, "wsl.exe --exec printenv WSL_DISTRO_NAME HOME").read()?;
        let (distro, home) = vars.split_once('\n').ok_or("WSL didn't report its home")?;
        Ok(Self {
            sh,
            home: home.trim().to_owned(),
            wsl: Some(Wsl {
                root: PathBuf::from(format!(r"\\wsl.localhost\{distro}")),
                _keep_alive: keep_alive,
            }),
        })
    }

    /// A command on the Linux side. On Windows it runs through WSL, where `--exec` skips WSL's shell,
    /// which would mangle arguments.
    fn cmd(&self, program: &str) -> Cmd<'a> {
        match &self.wsl {
            Some(_) => self.sh.cmd("wsl.exe").args(["--exec", program]),
            None => self.sh.cmd(program),
        }
    }

    /// The repository's path on the Linux side.
    fn repo(&self, root: &Path) -> Result<String> {
        Ok(match &self.wsl {
            Some(_) => self
                .cmd("wslpath")
                .args([
                    "-a",
                    root.to_str().ok_or("the repository path is not UTF-8")?,
                ])
                .read()?,
            None => root.display().to_string(),
        })
    }

    /// A cargo command that builds Linux binaries from `repo`, for [`built_executable`].
    fn cargo(&self, repo: &str, args: &str) -> Cmd<'a> {
        match &self.wsl {
            // A target directory of its own on WSL's disk: one in the Windows checkout would be slow
            // and shared with the Windows builds.
            Some(_) => self.cmd("bash").args([
                "-lc",
                &format!(
                    "cd '{repo}' && CARGO_TARGET_DIR=\"$HOME/.cache/ssoxy-e2e/linux-target\" \
                     mise exec -- cargo {args} --message-format=json-render-diagnostics"
                ),
            ]),
            None => self
                .sh
                .cmd("cargo")
                .args(args.split(' '))
                .arg("--message-format=json-render-diagnostics"),
        }
    }

    /// How this machine reaches a path on the Linux side.
    fn host_path(&self, linux_path: &str) -> PathBuf {
        match &self.wsl {
            Some(wsl) => wsl.root.join(linux_path.trim_start_matches('/')),
            None => PathBuf::from(linux_path),
        }
    }
}

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

/// The VM's container and its shared folder, both removed on drop.
struct Vm<'a> {
    linux: &'a Linux<'a>,
    storage: &'a str,
    shared: &'a str,
}

impl Vm<'_> {
    fn docker(&self) -> Cmd<'_> {
        self.linux.cmd("docker")
    }

    /// Creates and boots the VM. `extra` goes to `docker run`.
    fn boot(&self, extra: &[&str]) -> Result {
        self.remove_container();
        // Every boot must pass the same VERSION, or dockur moves the image to backups/ and reinstalls.
        let (storage, shared) = (self.storage, self.shared);
        // dockur requires at least 32G for Windows 11; SSOXY_E2E_DISK_SIZE can raise it.
        let disk = env::var("SSOXY_E2E_DISK_SIZE").unwrap_or_else(|_| "32G".into());
        let disk_env = format!("DISK_SIZE={disk}");
        self.docker()
            .args(["run", "--detach", "--name", CONTAINER])
            .args(["--env", "VERSION=11l", "--env", "RAM_SIZE=4G"])
            .args(["--env", "CPU_CORES=4"])
            .args(["--env", &disk_env])
            .args(["--publish", "127.0.0.1:8006:8006"])
            .args([
                "--device",
                "/dev/kvm",
                "--device",
                "/dev/net/tun",
                "--cap-add",
                "NET_ADMIN",
            ])
            .args(["--volume", &format!("{storage}:/storage")])
            .args(["--volume", &format!("{shared}:/shared")])
            .args(["--stop-timeout", "120"])
            .args(extra)
            .arg(consts::DOCKUR_IMAGE)
            .ignore_stdout()
            .run()?;
        Ok(())
    }

    fn running(&self) -> Result<bool> {
        let state = self
            .docker()
            .args(["inspect", "--format", "{{.State.Running}}", CONTAINER])
            .quiet()
            .read()?;
        Ok(state == "true")
    }

    /// A file in the shared folder, as this machine reaches it.
    fn file(&self, name: &str) -> PathBuf {
        self.linux.host_path(&format!("{}/{name}", self.shared))
    }

    /// Waits until the VM writes `name` to the shared folder. Fails if the VM stops first.
    fn wait_for_file(&self, name: &str, timeout: Duration) -> Result {
        wait_until(&format!("the VM to write {name}"), timeout, || {
            if self.file(name).exists() {
                return Ok(true);
            }
            if !self.running()? {
                let logs = self
                    .docker()
                    .args(["logs", "--tail", "20", CONTAINER])
                    .quiet()
                    .ignore_status()
                    .output()?;
                return Err(format!(
                    "The VM stopped before writing {name}. Its last log lines:\n{}{}",
                    String::from_utf8_lossy(&logs.stdout),
                    String::from_utf8_lossy(&logs.stderr)
                )
                .into());
            }
            Ok(false)
        })
    }

    fn remove_container(&self) {
        let _ = self
            .docker()
            .args(["rm", "--force", CONTAINER])
            .quiet()
            .ignore_stdout()
            .ignore_stderr()
            .run();
    }
}

impl Drop for Vm<'_> {
    fn drop(&mut self) {
        self.remove_container();
        let _ = self
            .linux
            .cmd("rm")
            .args(["-rf", self.shared])
            .quiet()
            .run();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_images_a_dockerfile_target_builds_from() {
        let dockerfile = "\
FROM --platform=$BUILDPLATFORM node:26@sha256:aa AS lab
COPY --from=grafana/mcp-grafana:2.5.0 /app/mcp-grafana /usr/local/bin/
FROM busybox AS unused
from lab as vault
COPY --from=LAB /a /b
COPY --from=0 /a /b
COPY --from=hashicorp/vault:2.2.2 /bin/vault /usr/local/bin/vault
FROM ${BASE} AS base
FROM scratch AS empty
FROM alpine AS alpine
COPY --from=vault /a /b
COPY --from=base /a /b
COPY --from=empty /a /b
";
        let lab = ["node:26@sha256:aa", "grafana/mcp-grafana:2.5.0"];
        assert_eq!(dockerfile_images(dockerfile, Some("lab")), lab);
        let vault = [&lab[..], &["hashicorp/vault:2.2.2"]].concat();
        assert_eq!(dockerfile_images(dockerfile, Some("vault")), vault);
        // The last stage: its own base, which is an image though it shares its name, and vault's.
        let last = [&vault[..], &["alpine"]].concat();
        assert_eq!(dockerfile_images(dockerfile, None), last);
        assert!(dockerfile_images(dockerfile, Some("missing")).is_empty());
    }

    #[test]
    fn tells_transient_registry_errors_from_the_rest() {
        // What CI met: a 429 from GHCR and an EOF from GHCR.
        let throttled = "failed to copy: httpReadSeeker: failed open: unexpected status from GET request to https://ghcr.io/v2/linuxserver/webtop/blobs/sha256:7da3: 429 Too Many Requests\ntoomanyrequests: retry-after: 278.174µs, allowed: 44000/minute";
        assert!(
            transient_error(throttled)
                .unwrap()
                .ends_with("429 Too Many Requests")
        );
        // The same 429 as `docker pull` reports it, with neither the status nor the error code.
        let pulled = "error from registry: retry-after: 290.87µs, allowed: 44000/minute";
        assert_eq!(transient_error(pulled), Some(pulled));
        let dropped = "failed to copy: httpReadSeeker: failed open: failed to do request: Get \"https://ghcr.io/v2/dexidp/dex/manifests/sha256:79f5\": EOF";
        assert_eq!(transient_error(dropped), Some(dropped));
        let missing = "Error response from daemon: failed to resolve reference \"ghcr.io/dexidp/dex:v9\": ghcr.io/dexidp/dex:v9: not found";
        assert_eq!(transient_error(missing), None);
        // A name with "eof" or "timeout" in it, in compose's progress lines.
        let named = " geofence-timeout Pulling\n geofence-timeout Error manifest unknown";
        assert_eq!(transient_error(named), None);
        let cut = "failed to copy: unexpected EOF";
        assert_eq!(transient_error(cut), Some(cut));
        let slow = "Get \"https://registry-1.docker.io/v2/\": net/http: TLS handshake timeout";
        assert_eq!(transient_error(slow), Some(slow));
    }
}
