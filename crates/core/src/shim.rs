//! Shims: a command-line tool run through ssoxy under its own name. `shim add` saves the arguments
//! of a `run` under a name and links `<shim dir>/<name>` to the method binary; started under that
//! name, the binary runs `run` with them and the real program found on `PATH` past the shim
//! directory. See docs/adr/0012-cli-shims.md.
use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Set for the child of a shim's `run`, to its name. The shim started again under it runs the real
/// program, since the run's environment is already in place.
const GUARD: &str = "SSOXY_SHIM";

/// Set to anything but `0` to run the real program without ssoxy: for another server, your own
/// token, or a command that must not see ssoxy's URL, such as `teamcity auth login`.
const BYPASS: &str = "SSOXY_SHIM_BYPASS";

/// Set by a shim that an upgrade left behind (a Windows hard link or copy) when it hands its call to
/// the build it came from: the name of the shim to run as. Old copies set it, so it stays as it is.
const HANDED: &str = "SSOXY_SHIM_NAME";

/// `shim`: manage the shims of this method.
#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Save a `run` under NAME and put a NAME shim in the shim directory, so that running NAME runs
    /// the real NAME through ssoxy. With `SSOXY_SHIM_BYPASS=1` it runs the real NAME alone.
    Add(AddArgs),
    /// List the shims, with what stops any of them from working.
    List,
    /// Point every shim at the binary its profile names, this binary for this method's shims: after
    /// moving ssoxy, or for a Windows shim that is a copy of an older ssoxy.
    Sync,
    /// Remove a shim and its saved profile.
    Remove {
        /// The shim's name.
        name: String,
    },
}

#[derive(Args, Debug)]
pub struct AddArgs {
    /// The name to answer to, usually the tool's own, such as `teamcity`.
    pub name: String,
    /// The site and `run`'s options, then `--` and the command when it is not NAME.
    #[arg(
        required = true,
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "SITE [OPTIONS] [-- COMMAND...]"
    )]
    pub run: Vec<String>,
}

/// One saved shim: the binary it runs, the `run` arguments before `--`, and the command with its
/// leading arguments.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
struct Profile {
    /// The method binary that made the shim, such as `ssoxy-cookies`.
    method: String,
    /// Where that binary is, as [`stable_exe`] gives it: what the shim links to, and what a copy
    /// left behind by an upgrade starts instead of itself.
    source: PathBuf,
    run: Vec<String>,
    command: Vec<String>,
}

type Profiles = BTreeMap<String, Profile>;

/// Where the profiles and the shims live: `SSOXY_HOME`, or the OS's local config and data dirs.
struct Home {
    profiles: PathBuf,
    shims: PathBuf,
}

impl Home {
    fn get() -> Result<Self> {
        if let Some(home) = std::env::var_os("SSOXY_HOME") {
            let home = PathBuf::from(home);
            return Ok(Self {
                profiles: home.join("shims.json"),
                shims: home.join("shims"),
            });
        }
        let config = dirs::config_local_dir().context("no config directory for this user")?;
        Ok(Self {
            profiles: config.join("ssoxy").join("shims.json"),
            shims: data_dir()?.join("ssoxy").join("shims"),
        })
    }

    fn load(&self) -> Result<Profiles> {
        match std::fs::read(&self.profiles) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("reading {}", self.profiles.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Profiles::new()),
            Err(e) => Err(e).with_context(|| format!("reading {}", self.profiles.display())),
        }
    }

    fn save(&self, profiles: &Profiles) -> Result<()> {
        let dir = self.profiles.parent().context("no directory")?;
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let json = serde_json::to_string_pretty(profiles)? + "\n";
        // Every shim reads the file on every call: renamed into place, it is never half written.
        let tmp = self
            .profiles
            .with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, json)
            .and_then(|()| std::fs::rename(&tmp, &self.profiles))
            .inspect_err(|_| _ = std::fs::remove_file(&tmp))
            .with_context(|| format!("writing {}", self.profiles.display()))
    }

    /// Hold this while changing the profiles, so that two `shim` commands at once keep both
    /// changes. Released when dropped.
    fn lock(&self) -> Result<std::fs::File> {
        let dir = self.profiles.parent().context("no directory")?;
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = self.profiles.with_extension("json.lock");
        let file = std::fs::File::create(&path)
            .and_then(|f| f.lock().map(|()| f))
            .with_context(|| format!("locking {}", path.display()))?;
        Ok(file)
    }

    fn shim(&self, name: &str) -> PathBuf {
        self.shims
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    }
}

/// Where the shim directory goes: the OS's local data dir, except on macOS, whose
/// `Application Support` has a space that every `PATH` line in a shell profile would have to quote.
/// There it is `~/.local/share`, as mise's.
fn data_dir() -> Result<PathBuf> {
    if cfg!(target_os = "macos") {
        let home = dirs::home_dir().context("no home directory for this user")?;
        return Ok(home.join(".local").join("share"));
    }
    dirs::data_local_dir().context("no local data directory for this user")
}

/// The program's name as started: its file name, without `.exe` on Windows.
fn invoked_name(argv0: &Path) -> Option<String> {
    let name = argv0.file_name()?.to_str()?;
    let lower = name.to_ascii_lowercase();
    Some(match lower.strip_suffix(std::env::consts::EXE_SUFFIX) {
        Some(stem) if cfg!(windows) && !stem.is_empty() => name[..stem.len()].to_owned(),
        _ => name.to_owned(),
    })
}

/// Whether two names are one shim. Windows' and macOS's filesystems ignore case by default, so
/// there `Teamcity` starts the `teamcity` file.
fn same_name(a: &str, b: &str) -> bool {
    a == b || (cfg!(any(windows, target_os = "macos")) && a.eq_ignore_ascii_case(b))
}

/// The arguments to parse: the process's own, or, for a binary started under a shim's name, the
/// `run` that shim stands for. `own` is the binary's own name (`env!("CARGO_BIN_NAME")`). A binary
/// renamed to something that is no shim carries on as itself. A shim that runs another program
/// instead (the real one when bypassed, or a newer ssoxy) exits with its code. Exits with an error
/// when the shim cannot run. Call it first in `main`, before any thread starts.
pub fn argv(own: &str) -> Vec<OsString> {
    let args: Vec<OsString> = std::env::args_os().collect();
    let handed = std::env::var_os(HANDED);
    if handed.is_some() {
        // SAFETY: no other thread runs yet (see above). The tool must not see it, or an ssoxy it
        // starts would take itself for this shim.
        unsafe { std::env::remove_var(HANDED) };
    }
    let name = handed.and_then(|n| n.into_string().ok());
    let Some(name) = name.or_else(|| args.first().and_then(|a| invoked_name(Path::new(a)))) else {
        return args;
    };
    if same_name(&name, own) {
        return args;
    }
    match shim_argv(&name, own, &args) {
        Ok(Some(run)) => run,
        Ok(None) => args,
        Err(e) => {
            eprintln!("ssoxy: {e:#}");
            std::process::exit(70);
        }
    }
}

fn shim_argv(name: &str, own: &str, args: &[OsString]) -> Result<Option<Vec<OsString>>> {
    let home = Home::get()?;
    let profiles = home.load()?;
    let Some(profile) = profiles
        .iter()
        .find(|(n, _)| same_name(n, name))
        .map(|(_, p)| p)
    else {
        let shim = home.shim(name);
        if shim.symlink_metadata().is_ok() {
            bail!(
                "{} is a shim, but no shim named {name} is saved in {}: add it again with `{own} \
                 shim add {name} <site> ...`, or delete it with `{own} shim remove {name}`",
                shim.display(),
                home.profiles.display()
            );
        }
        return Ok(None);
    };
    // A hard link or copy that an upgrade left behind on Windows: the build it came from takes the
    // call as typed and makes the run line, whose hidden options may have changed since.
    let exe = std::env::current_exe().context("finding the ssoxy executable")?;
    if older(&exe, &profile.source) {
        let mut cmd = Command::new(&profile.source);
        cmd.args(&args[1..]).env(HANDED, name);
        match run_instead(cmd)? {}
    }
    let guard = std::env::var_os(GUARD).unwrap_or_default();
    let guard = guard.to_string_lossy();
    // A program the shim ran directly carries `!<name>`: met again, it was another copy of the shim.
    let direct = format!("!{name}");
    if same_name(&guard, &direct) {
        bail!(
            "the {name} shim started itself: the {name} it found on PATH is another copy of the shim. \
             Remove that copy, or give the real program's path with `shim add {name} ... -- <path>`"
        );
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let child_path = without(&path, &home.shims);
    let real = real_program(name, profile, &home.shims, &child_path, &home.shim(name))?;
    // Bypassed, or started again by its own run's child, which has the run's environment already.
    if same_name(&guard, name)
        || std::env::var_os(BYPASS).is_some_and(|v| !v.is_empty() && v != "0")
    {
        let mut cmd = Command::new(real);
        cmd.args(&profile.command[1..])
            .args(&args[1..])
            .env("PATH", &child_path)
            .env(GUARD, direct);
        match run_instead(cmd)? {}
    }
    // `--env` takes text; a PATH that isn't stays as it is.
    let changed = child_path.to_str().filter(|_| child_path != path);
    let quiet = std::env::var_os("SSOXY_QUIET").is_none();
    Ok(Some(run_argv(name, profile, args, real, changed, quiet)))
}

/// The real program the shim `name` runs: its command's program on `child_path`, which is `PATH`
/// without the shim directory, skipping the `shim` file and the ssoxy it runs, which a link to the
/// shim directory under other names would still find.
fn real_program(
    name: &str,
    profile: &Profile,
    shims: &Path,
    child_path: &OsStr,
    shim: &Path,
) -> Result<PathBuf> {
    let program = &profile.command[0];
    find_real(program, child_path, &[shim, &profile.source]).with_context(|| {
        format!(
            "could not find {program} on PATH outside {}: install it, or give its path with \
             `shim add {name} ... -- <path>`",
            shims.display()
        )
    })
}

/// The `run` the shim `name` stands for, with the shim's own arguments `args` at the end. `real` runs with `PATH` set to `child_path` when given: `PATH` without the shim
/// directory, as mise does with its own, so that a tool, or another shim manager, that looks the
/// name up again finds the real program or none. mise's shim of a tool not active in the current
/// directory does exactly that. `quiet` adds `--quiet`. The session is read on the first request,
/// so a call that sends none, such as `--help`, reads nothing and shows no dialog.
fn run_argv(
    name: &str,
    profile: &Profile,
    args: &[OsString],
    real: PathBuf,
    child_path: Option<&str>,
    quiet: bool,
) -> Vec<OsString> {
    let mut out: Vec<OsString> = vec![args[0].clone(), "run".into()];
    out.extend(profile.run.iter().map(Into::into));
    if quiet && !profile.run.iter().any(|a| a == "--quiet") {
        out.push("--quiet".into());
    }
    let typed = (args.len() - 1).to_string();
    out.extend([
        "--verbatim-args".into(),
        typed.into(),
        "--read-on-request".into(),
    ]);
    out.extend(["--env".into(), format!("{GUARD}={name}").into()]);
    if let Some(p) = child_path {
        out.extend(["--env".into(), format!("PATH={p}").into()]);
    }
    out.push("--".into());
    out.push(real.into_os_string());
    out.extend(profile.command[1..].iter().map(Into::into));
    out.extend(args[1..].iter().cloned());
    out
}

/// Run `cmd` in this process's place: exec on Unix; on Windows, wait for it, tied to this process's
/// lifetime, and exit with its code.
fn run_instead(cmd: Command) -> Result<Infallible> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut cmd = cmd;
        let e = cmd.exec();
        Err(e)
            .with_context(|| format!("could not start {}", Path::new(cmd.get_program()).display()))
    }
    #[cfg(windows)]
    crate::run::runtime()?.block_on(wait_instead(cmd))
}

#[cfg(windows)]
async fn wait_instead(cmd: Command) -> Result<Infallible> {
    // Ctrl-C reaches the command through the console; this process only keeps waiting for it.
    let mut ctrl_c = tokio::signal::windows::ctrl_c().context("listening for Ctrl-C")?;
    let program = Path::new(cmd.get_program()).display().to_string();
    let mut child = tokio::process::Command::from(cmd)
        .spawn()
        .with_context(|| format!("could not start {program}"))?;
    let job = crate::run::kill_on_exit(&child);
    loop {
        tokio::select! {
            status = child.wait() => {
                job.release();
                let status = status.with_context(|| format!("waiting on {program}"))?;
                std::process::exit(status.code().unwrap_or(1));
            }
            _ = ctrl_c.recv() => {}
        }
    }
}

/// Whether `exe` is an older build than `source`: a hard link or copy, on Windows, that an upgrade
/// left behind. A hard link shares its source's size and modification time and a copy keeps them,
/// so those tell builds apart without reading either file. No `source`, nothing newer to start.
fn older(exe: &Path, source: &Path) -> bool {
    let id = |p: &Path| p.metadata().and_then(|m| Ok((m.len(), m.modified()?))).ok();
    matches!((id(exe), id(source)), (Some(a), Some(b)) if a != b)
}

/// Whether `shim` runs `source` already: a symlink to it, or a hard link or copy of that build.
fn current(shim: &Path, source: &Path) -> bool {
    source.is_file()
        && match std::fs::read_link(shim) {
            Ok(to) => to == source,
            Err(_) => shim.is_file() && !older(shim, source),
        }
}

/// `path` without the directory `dir`, however it is spelled. Only entries that end in the same two
/// names as `dir` (`ssoxy/shims`) are resolved: WSL puts dozens of `/mnt/c` directories on `PATH`,
/// mise's `shims` among them, and resolving them all took 0.4 s.
fn without(path: &OsStr, dir: &Path) -> OsString {
    let Ok(real) = dir.canonicalize() else {
        return path.to_owned();
    };
    let tail = |p: &Path| -> Vec<OsString> {
        let names = p.components().rev().take(2);
        names.map(|c| c.as_os_str().to_ascii_lowercase()).collect()
    };
    let dir_tail = tail(dir);
    let kept = std::env::split_paths(path)
        .filter(|d| !(tail(d) == dir_tail && d.canonicalize().is_ok_and(|d| d == real)));
    std::env::join_paths(kept).unwrap_or_else(|_| path.to_owned())
}

/// Every `program` on `path`, in order. A program given with a directory is taken as it is. Empty
/// and relative entries are skipped, as Go's `exec.LookPath` does: they name the current directory,
/// whatever that holds. On Windows, a name without an extension is tried with `PATHEXT`'s
/// extensions that a process can start: `.com`, `.exe`, and `.bat` and `.cmd` through `cmd.exe`,
/// which Rust's `Command` quotes safely or refuses.
fn programs<'a>(program: &str, path: &'a OsStr) -> Box<dyn Iterator<Item = PathBuf> + 'a> {
    let p = Path::new(program);
    if p.components().count() > 1 {
        return Box::new(std::iter::once(p.to_owned()));
    }
    let names = candidate_names(program);
    let dirs = std::env::split_paths(path).filter(|dir| dir.is_absolute());
    let found = dirs.flat_map(move |dir| names.clone().into_iter().map(move |n| dir.join(n)));
    Box::new(found.filter(|c| is_program(c)))
}

/// The first `program` on `path`.
fn find_program(program: &str, path: &OsStr) -> Option<PathBuf> {
    programs(program, path).next()
}

/// The first `program` on `path` that is not one of `selves` once links are resolved: the shim and
/// the ssoxy it runs, under whatever names a link or junction gives the shim directory.
fn find_real(program: &str, path: &OsStr, selves: &[&Path]) -> Option<PathBuf> {
    let selves: Vec<PathBuf> = selves
        .iter()
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    programs(program, path).find(|p| !p.canonicalize().is_ok_and(|p| selves.contains(&p)))
}

#[cfg(windows)]
fn candidate_names(program: &str) -> Vec<String> {
    const STARTABLE: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];
    let lower = program.to_ascii_lowercase();
    if STARTABLE.iter().any(|e| lower.ends_with(e)) {
        return vec![program.to_owned()];
    }
    let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    pathext
        .split(';')
        .map(str::to_ascii_lowercase)
        .filter(|e| STARTABLE.contains(&e.as_str()))
        .map(|e| format!("{program}{e}"))
        .collect()
}

#[cfg(not(windows))]
fn candidate_names(program: &str) -> Vec<String> {
    vec![program.to_owned()]
}

fn is_program(p: &Path) -> bool {
    let Ok(meta) = p.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    meta.is_file()
}

/// Run a `shim` command for the method binary `own`. `check` parses an argument list with the
/// method's own parser, so `shim add` refuses options its `run` would.
pub fn command(
    cmd: Cmd,
    own: &str,
    check: impl Fn(Vec<OsString>) -> Result<(), clap::Error>,
) -> Result<u8> {
    let home = Home::get()?;
    match cmd {
        Cmd::Add(add) => self::add(&home, own, add, check),
        Cmd::List => list(&home, own),
        Cmd::Sync => sync(&home, own),
        Cmd::Remove { name } => remove(&home, &name),
    }
}

fn add(
    home: &Home,
    own: &str,
    args: AddArgs,
    check: impl Fn(Vec<OsString>) -> Result<(), clap::Error>,
) -> Result<u8> {
    let name = args.name;
    check_name(&name)?;
    if args.run.first().is_some_and(|a| a.starts_with('-')) {
        bail!("give the site first: `{own} shim add {name} <site> [options]`");
    }
    let exe = std::env::current_exe().context("finding the ssoxy executable")?;
    let mut profile = profile(own, &name, stable_exe(&exe), args.run);
    if let Some(why) = refused(own, &profile.run) {
        bail!("{own} cannot back a shim: {why}");
    }
    if profile
        .run
        .iter()
        .any(|a| a.split('=').next() == Some("--verbatim-args"))
    {
        bail!("--verbatim-args is for the shim to set on each call: leave it out");
    }
    let mut probe: Vec<OsString> = vec![own.into(), "run".into()];
    probe.extend(profile.run.iter().map(Into::into));
    probe.extend(["--".into(), profile.command[0].clone().into()]);
    check(probe).map_err(|e| match e.kind() {
        clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion => e.exit(),
        _ => anyhow!("{}", e.render()),
    })?;
    // A path like `bin/tool` would name another program in every directory the shim runs from.
    let program = Path::new(&profile.command[0]);
    if program.components().count() > 1 && !program.is_absolute() {
        let full = std::path::absolute(program).context("finding the command's full path")?;
        profile.command[0] = full
            .into_string()
            .map_err(|p| anyhow!("{} is not UTF-8", p.display()))?;
    }

    let _lock = home.lock()?;
    let mut profiles = home.load()?;
    // One file on a filesystem that ignores case, such as Windows' and macOS's.
    if let Some(other) = profiles
        .keys()
        .find(|n| **n != name && n.eq_ignore_ascii_case(&name))
    {
        bail!("a shim named {other} exists: use that name, or remove it first");
    }
    let shim = home.shim(&name);
    // Windows can't replace a running copy, or a running hard link with no other name: leave a
    // current shim alone.
    let how = if current(&shim, &profile.source) {
        None
    } else {
        Some(link(&profile.source, &shim)?)
    };
    profiles.insert(name.clone(), profile);
    home.save(&profiles)?;
    match how {
        Some(how) => eprintln!("ssoxy: {} is now a {how} to {own}", shim.display()),
        None => eprintln!("ssoxy: saved {name}; {} already runs {own}", shim.display()),
    }
    if !on_path(&home.shims) {
        eprintln!(
            "ssoxy: add {} to PATH, ahead of the real {name}:\n  {}",
            home.shims.display(),
            path_hint(&home.shims)
        );
    }
    Ok(0)
}

fn check_name(name: &str) -> Result<()> {
    let command_name = !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !command_name || name.starts_with("ssoxy") {
        bail!("a shim's name is a command's, such as teamcity, and does not start with ssoxy");
    }
    Ok(())
}

/// Why the method `own`, with the `run` options `run`, cannot back a shim, which runs once per
/// command: these ask you, or take the keyboard, on every run or read (ADRs 0003, 0004, 0006, 0007).
fn refused(own: &str, run: &[String]) -> Option<&'static str> {
    let running = run.iter().any(|a| a == "--devtools=running")
        || run
            .windows(2)
            .any(|w| w[0] == "--devtools" && w[1] == "running");
    match own {
        "ssoxy-browser" => Some("you click Allow once per run, and a shim runs at every command"),
        "ssoxy-ui" | "ssoxy-capture" => Some("it takes the keyboard on every read"),
        "ssoxy-devtools" if running => {
            Some("your running browser asks you to Allow every read; use `--devtools dedicated`")
        }
        _ => None,
    }
}

/// The profile for `shim add <name> <run...>`: `run` up to `--`, and the command after `--`, `name`
/// by default.
fn profile(own: &str, name: &str, source: PathBuf, mut run: Vec<String>) -> Profile {
    let command = match run.iter().position(|a| a == "--") {
        Some(i) => {
            let command = run.split_off(i + 1);
            run.pop();
            command
        }
        None => Vec::new(),
    };
    let command = if command.is_empty() {
        vec![name.to_owned()]
    } else {
        command
    };
    Profile {
        method: own.to_owned(),
        source,
        run,
        command,
    }
}

/// Make `shim` run `target`: a symlink, or on Windows without the right to make one, a hard link,
/// or a copy. Says which.
fn link(target: &Path, shim: &Path) -> Result<&'static str> {
    let dir = shim.parent().context("no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // Made beside the shim and renamed over it, so a call never finds the shim missing.
    let file = shim.file_name().context("no file name")?.to_string_lossy();
    let tmp = dir.join(format!(".{file}.{}.tmp", std::process::id()));
    _ = std::fs::remove_file(&tmp);
    let how = make_link(target, &tmp)?;
    std::fs::rename(&tmp, shim)
        .inspect_err(|_| _ = std::fs::remove_file(&tmp))
        .with_context(|| format!("replacing {} (is it running?)", shim.display()))?;
    Ok(how)
}

fn make_link(target: &Path, shim: &Path) -> Result<&'static str> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, shim)
            .with_context(|| format!("linking {} to {}", shim.display(), target.display()))?;
        Ok("symlink")
    }
    #[cfg(windows)]
    {
        // Symlinks need Developer Mode or an administrator; hard links the same volume.
        if std::os::windows::fs::symlink_file(target, shim).is_ok() {
            return Ok("symlink");
        }
        if std::fs::hard_link(target, shim).is_ok() {
            return Ok("hard link");
        }
        std::fs::copy(target, shim)
            .with_context(|| format!("copying {} to {}", target.display(), shim.display()))?;
        Ok("copy")
    }
}

/// `exe`, or a link that resolves to it in the `installs/<tool>/` directory of mise that holds
/// `exe`'s version. mise removes a version some time after upgrading from it, so a link keeps
/// working where `exe`'s own path would break. `global` follows the version `mise use -g` selects;
/// `latest` is the newest installed. A link anywhere else is ignored: whoever can write next to it
/// could later point it at another program. Used for the extension's host registration and for
/// shims.
pub fn stable_exe(exe: &Path) -> PathBuf {
    let Ok(real) = exe.canonicalize() else {
        return exe.to_owned();
    };
    exe.ancestors()
        .skip(1)
        .filter_map(|version| {
            let tool = version.parent()?;
            if tool.parent()?.file_name()? != "installs" {
                return None;
            }
            Some((tool, exe.strip_prefix(version).ok()?))
        })
        .flat_map(|(tool, rest)| ["global", "latest"].map(|link| tool.join(link).join(rest)))
        .find(|link| link.canonicalize().is_ok_and(|l| l == real))
        .unwrap_or_else(|| exe.to_owned())
}

fn list(home: &Home, own: &str) -> Result<u8> {
    let profiles = home.load()?;
    if profiles.is_empty() {
        println!("no shims; add one with `{own} shim add <name> <site> ...`");
        return Ok(0);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    for (name, p) in &profiles {
        println!(
            "{name}: {} run {} -- {}",
            p.method,
            p.run.join(" "),
            p.command.join(" ")
        );
        let shim = home.shim(name);
        for problem in problems(&shim, name, p, &home.shims, &path) {
            println!("  ! {problem}");
        }
    }
    if !on_path(&home.shims) {
        println!(
            "! {} is not on PATH; add it ahead of the real tools:\n  {}",
            home.shims.display(),
            path_hint(&home.shims)
        );
    }
    Ok(0)
}

/// What stops the shim `name` from working.
fn problems(shim: &Path, name: &str, profile: &Profile, shims: &Path, path: &OsStr) -> Vec<String> {
    let mut out = Vec::new();
    let sync = format!("`{} shim sync`", profile.method);
    let Ok(meta) = shim.symlink_metadata() else {
        out.push(format!("{} is missing: run {sync}", shim.display()));
        return out;
    };
    if !profile.source.is_file() {
        out.push(format!(
            "{}, which it runs, is gone: run {sync} from where ssoxy is now",
            profile.source.display()
        ));
    } else if !meta.is_symlink() && older(shim, &profile.source) {
        out.push(format!(
            "{} is a copy of an older {}, so it starts {} instead: {sync} makes it again",
            shim.display(),
            profile.method,
            profile.source.display()
        ));
    }
    let first = find_program(name, path);
    if let Some(first) = first.filter(|f| f.parent() != Some(shims) && !same_dir(f, shims)) {
        out.push(format!(
            "{} comes first on PATH: move {} ahead of its directory",
            first.display(),
            shims.display()
        ));
    }
    let real = find_real(
        &profile.command[0],
        &without(path, shims),
        &[shim, &profile.source],
    );
    if real.is_none() {
        out.push(format!(
            "{} is not on PATH outside the shim directory",
            profile.command[0]
        ));
    }
    out
}

fn same_dir(file: &Path, dir: &Path) -> bool {
    let (Some(parent), Ok(dir)) = (file.parent(), dir.canonicalize()) else {
        return false;
    };
    parent.canonicalize().is_ok_and(|p| p == dir)
}

fn on_path(dir: &Path) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    without(&path, dir) != path
}

fn path_hint(dir: &Path) -> String {
    let dir = dir.display();
    if cfg!(windows) {
        format!(
            "[Environment]::SetEnvironmentVariable('Path', '{dir};' + \
             [Environment]::GetEnvironmentVariable('Path', 'User'), 'User')   (PowerShell, then \
             open a new terminal)"
        )
    } else {
        format!("export PATH=\"{dir}:$PATH\"   (in your shell's profile)")
    }
}

/// Point every shim at the binary its profile names: this binary for this method's, the binary that
/// made it for another's, which `<method> shim sync` moves. A shim that runs it already stays.
fn sync(home: &Home, own: &str) -> Result<u8> {
    let _lock = home.lock()?;
    let mut profiles = home.load()?;
    let exe = stable_exe(&std::env::current_exe().context("finding the ssoxy executable")?);
    let mut failed = false;
    for (name, p) in &mut profiles {
        if p.method == own {
            p.source.clone_from(&exe);
        }
        let shim = home.shim(name);
        let made = if current(&shim, &p.source) {
            eprintln!(
                "ssoxy: {} already runs {}",
                shim.display(),
                p.source.display()
            );
            continue;
        } else if p.source.is_file() {
            link(&p.source, &shim)
        } else {
            Err(anyhow!(
                "{} is gone: run `{} shim sync` where it is now",
                p.source.display(),
                p.method
            ))
        };
        match made {
            Ok(how) => eprintln!(
                "ssoxy: {} is now a {how} to {}",
                shim.display(),
                p.source.display()
            ),
            Err(e) => {
                eprintln!("ssoxy: {name}: {e:#}");
                failed = true;
            }
        }
    }
    home.save(&profiles)?;
    Ok(u8::from(failed))
}

fn remove(home: &Home, name: &str) -> Result<u8> {
    check_name(name)?;
    let _lock = home.lock()?;
    let mut profiles = home.load()?;
    let saved = profiles.keys().find(|n| same_name(n, name)).cloned();
    let removed = saved.and_then(|n| profiles.remove(&n)).is_some();
    let shim = home.shim(name);
    let linked = match std::fs::remove_file(&shim) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e).with_context(|| format!("removing {}", shim.display())),
    };
    if !removed && !linked {
        bail!("no shim named {name}");
    }
    home.save(&profiles)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_profile_keeps_run_s_options_and_the_command_after_the_separator() {
        let source = PathBuf::from("/opt/ssoxy-cookies");
        let run = strings(&[
            "https://tc.test",
            "--env=T={token}",
            "--",
            "mise",
            "x",
            "--",
            "teamcity",
        ]);
        let p = profile("ssoxy-cookies", "teamcity", source.clone(), run);
        assert_eq!(p.run, strings(&["https://tc.test", "--env=T={token}"]));
        assert_eq!(p.command, strings(&["mise", "x", "--", "teamcity"]));
        let p = profile(
            "ssoxy-cookies",
            "teamcity",
            source,
            strings(&["https://tc.test"]),
        );
        assert_eq!(p.command, ["teamcity"], "the shim's own name by default");
    }

    #[test]
    fn methods_that_ask_on_every_run_cannot_back_a_shim() {
        assert_eq!(refused("ssoxy-cookies", &[]), None);
        assert_eq!(refused("ssoxy-extension", &[]), None);
        for own in ["ssoxy-browser", "ssoxy-ui", "ssoxy-capture"] {
            assert!(refused(own, &[]).is_some(), "{own}");
        }
        let devtools = |run: &[&str]| refused("ssoxy-devtools", &strings(run));
        assert!(devtools(&["--devtools", "running"]).is_some());
        assert!(devtools(&["--devtools=running"]).is_some());
        assert_eq!(devtools(&["--devtools", "dedicated"]), None);
    }

    #[test]
    fn the_name_is_the_file_name_without_exe_on_windows() {
        assert_eq!(
            invoked_name(Path::new("/x/shims/teamcity")).unwrap(),
            "teamcity"
        );
        assert_eq!(invoked_name(Path::new("my.tool")).unwrap(), "my.tool");
        if cfg!(windows) {
            assert_eq!(
                invoked_name(Path::new(r"C:\x\shims\TeamCity.EXE")).unwrap(),
                "TeamCity"
            );
        }
        assert_eq!(
            same_name("teamcity", "TeamCity"),
            cfg!(any(windows, target_os = "macos"))
        );
    }

    /// An executable file named `name` in `dir`, as `find_program` looks for it.
    fn program(dir: &Path, name: &str) -> PathBuf {
        let file = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&file, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        file
    }

    #[test]
    fn the_real_program_runs_with_path_past_the_shim_directory() {
        let shims = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let shim = program(shims.path(), "tool");
        let real = program(bin.path(), "tool");
        let path = std::env::join_paths([shims.path(), bin.path()]).unwrap();
        assert_eq!(
            find_program("tool", &path).unwrap().parent(),
            Some(shims.path()),
            "the shim comes first on PATH"
        );
        let profile = Profile {
            method: "ssoxy-cookies".into(),
            source: PathBuf::new(),
            run: vec!["https://a.test".into()],
            command: vec!["tool".into()],
        };
        let child_path = without(&path, shims.path());
        assert_eq!(child_path, bin.path().as_os_str());
        let found = real_program("tool", &profile, shims.path(), &child_path, &shim).unwrap();
        assert_eq!(found, real);

        // The shim directory under other names, through a link, stays on the child's PATH, and the
        // lookup still steps over the shim. Windows needs Developer Mode or an administrator.
        let links = tempfile::tempdir().unwrap();
        let alias = links.path().join("alias");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(shims.path(), &alias);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(shims.path(), &alias);
        match linked {
            Ok(()) => {
                let path = std::env::join_paths([alias.as_path(), bin.path()]).unwrap();
                let kept = without(&path, shims.path());
                assert_eq!(find_program("tool", &kept).unwrap().parent(), Some(&*alias));
                let found = real_program("tool", &profile, shims.path(), &kept, &shim).unwrap();
                assert_eq!(found, real);
            }
            Err(e) if cfg!(windows) => eprintln!("no directory link here: {e}"),
            Err(e) => panic!("{e}"),
        }
        let args: Vec<OsString> = vec!["tool".into(), "--flag".into(), "https://a.test/x".into()];
        let argv = run_argv("tool", &profile, &args, found, child_path.to_str(), true);
        let child_path = format!("PATH={}", bin.path().to_str().unwrap());
        let want: Vec<OsString> = vec![
            "tool".into(),
            "run".into(),
            "https://a.test".into(),
            "--quiet".into(),
            "--verbatim-args".into(),
            "2".into(),
            "--read-on-request".into(),
            "--env".into(),
            "SSOXY_SHIM=tool".into(),
            "--env".into(),
            child_path.into(),
            "--".into(),
            real.clone().into(),
            "--flag".into(),
            "https://a.test/x".into(),
        ];
        assert_eq!(argv, want);
        let loud = Profile {
            run: strings(&["https://a.test", "--quiet"]),
            ..profile.clone()
        };
        let argv = run_argv("tool", &loud, &args, real, None, true);
        assert_eq!(argv.iter().filter(|a| *a == "--quiet").count(), 1);

        let only_shims = std::env::join_paths([shims.path()]).unwrap();
        let none = without(&only_shims, shims.path());
        let err = real_program("tool", &profile, shims.path(), &none, &shim).unwrap_err();
        assert!(
            err.to_string().contains("could not find tool on PATH"),
            "{err}"
        );
    }

    #[test]
    fn a_relative_path_entry_is_skipped() {
        let here = tempfile::tempdir_in(".").unwrap();
        program(here.path(), "tool");
        let relative = here.path().file_name().unwrap();
        let path = std::env::join_paths([relative]).unwrap();
        assert_eq!(find_program("tool", &path), None);
        let path = std::env::join_paths([here.path().canonicalize().unwrap()]).unwrap();
        assert!(find_program("tool", &path).is_some());
    }

    #[test]
    fn a_hard_link_is_as_new_as_its_source_until_an_upgrade_replaces_it() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("ssoxy");
        std::fs::write(&source, "v1").unwrap();
        let hard = dir.path().join("hard");
        std::fs::hard_link(&source, &hard).unwrap();
        assert!(!older(&hard, &source));
        #[cfg(windows)]
        {
            let copy = dir.path().join("copy");
            std::fs::copy(&source, &copy).unwrap();
            assert!(!older(&copy, &source), "a copy keeps the modification time");
        }
        std::fs::remove_file(&source).unwrap();
        std::fs::write(&source, "v2, longer").unwrap();
        assert!(older(&hard, &source));
        assert!(
            !older(&hard, &dir.path().join("gone")),
            "nothing newer to start"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_not_executable_is_no_program() {
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("tool"), "").unwrap();
        let path = std::env::join_paths([bin.path()]).unwrap();
        assert!(find_program("tool", &path).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn windows_finds_a_cmd_script_and_never_a_script_host_file() {
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("tool.js"), "").unwrap();
        std::fs::write(bin.path().join("tool.cmd"), "").unwrap();
        let path = std::env::join_paths([bin.path()]).unwrap();
        assert_eq!(
            find_program("tool", &path).unwrap(),
            bin.path().join("tool.cmd")
        );
    }

    #[test]
    fn path_loses_the_shim_directory_however_it_is_spelled() {
        let root = tempfile::tempdir().unwrap();
        let shims = root.path().join("ssoxy").join("shims");
        std::fs::create_dir_all(&shims).unwrap();
        let alias = tempfile::tempdir().unwrap();
        dir_link(root.path(), &alias.path().join("root"));
        let other = tempfile::tempdir().unwrap();
        let mise = other.path().join("mise").join("shims");
        std::fs::create_dir_all(&mise).unwrap();
        let missing = other.path().join("ssoxy").join("shims");
        let path = std::env::join_paths([
            alias.path().join("root").join("ssoxy").join("shims"),
            mise.clone(),
            missing.clone(),
            shims.join(""),
        ])
        .unwrap();
        let want = std::env::join_paths([&mise, &missing]).unwrap();
        assert_eq!(without(&path, &shims), want);
    }

    /// A link at `link` to the directory `to`, as mise makes them.
    fn dir_link(to: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, link).unwrap();
        // A junction, as mise makes on Windows; unlike a symlink it needs no privilege.
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([link, to])
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    #[test]
    fn prefers_a_mise_link_that_resolves_to_this_binary() {
        let root = tempfile::tempdir().unwrap();
        let tool = root.path().join("installs").join("ssoxy-extension");
        let version = tool.join("1.2.3");
        std::fs::create_dir_all(&version).unwrap();
        let exe = version.join("ssoxy-extension");
        std::fs::write(&exe, "").unwrap();
        assert_eq!(stable_exe(&exe), exe, "no link: the binary itself");

        dir_link(&version, &tool.join("latest"));
        assert_eq!(
            stable_exe(&exe),
            tool.join("latest").join("ssoxy-extension")
        );
        dir_link(&version, &tool.join("global"));
        let global = tool.join("global").join("ssoxy-extension");
        assert_eq!(stable_exe(&exe), global, "`mise use -g` comes first");
        assert_eq!(stable_exe(&global), global, "also when run through it");

        let older = tool.join("1.2.2");
        std::fs::create_dir_all(&older).unwrap();
        let older = older.join("ssoxy-extension");
        std::fs::write(&older, "").unwrap();
        assert_eq!(
            stable_exe(&older),
            older,
            "a link to another version is not this binary"
        );

        // Not mise's: another user could plant /tmp/global next to /tmp/x/ssoxy-extension.
        let loose = root.path().join("x");
        std::fs::create_dir_all(&loose).unwrap();
        std::fs::write(loose.join("ssoxy-extension"), "").unwrap();
        dir_link(&loose, &root.path().join("global"));
        let exe = loose.join("ssoxy-extension");
        assert_eq!(
            stable_exe(&exe),
            exe,
            "a link outside an installs directory"
        );
    }
}
