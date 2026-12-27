//! Shims: a command-line tool run through ssoxy under its own name. A site in the config file with
//! `"shim": true` is one: `<shim dir>/<site>` links to ssoxy, which, started under that name, runs
//! `run <site>` with the real program found on `PATH` past the shim directory. `shim sync` makes on
//! this machine the shims the config file asks for. See docs/adr/0012-cli-shims.md and
//! docs/adr/0015-config-file.md.
use crate::output::{self, Json};
use crate::settings::{self, Config, Method, Paths, Site};
use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Subcommand};
use serde_json::Value;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Set for the child of a shim's `run`, to its name, and of a `run` of its site. The shim started
/// again under it runs the real program, since the run's environment is already in place.
pub(crate) const GUARD: &str = "SSOXY_SHIM";

/// Set to anything but `0` to run the real program without ssoxy: for another server, your own
/// token, or a command that must not see ssoxy's URL, such as `teamcity auth login`.
const BYPASS: &str = "SSOXY_SHIM_BYPASS";

/// Set by a shim that an upgrade left behind (a Windows hard link or copy) when it hands its call to
/// the build it came from: the name of the shim to run as. Old copies set it, so it stays as it is.
const HANDED: &str = "SSOXY_SHIM_NAME";

/// `shim`: manage the shims the config file asks for.
#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Make NAME a shim: a command in the shim directory that runs the real NAME through ssoxy, for
    /// the site NAME in the config file. Given a URL and `run`'s options after NAME, save the ones
    /// typed as a new site NAME first. With `SSOXY_SHIM_BYPASS=1` the shim runs the real NAME alone.
    Add(AddArgs),
    /// List the shims the config file asks for, with what stops any of them from working.
    List {
        #[command(flatten)]
        json: Json,
    },
    /// Make the shims the config file asks for, point them at this ssoxy, and remove those it no
    /// longer asks for: on a new machine, after editing the file, or after
    /// moving ssoxy.
    Sync {
        #[command(flatten)]
        json: Json,
        /// List every file that would be written or removed, and change nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove a shim, and `"shim": true` from its site.
    Remove {
        /// The shim's name.
        name: String,
    },
}

#[derive(Args, Debug)]
pub struct AddArgs {
    /// The name to answer to, usually the tool's own, such as `teamcity`, and the site's.
    pub name: String,
    /// The site's URL and `run`'s options, then `--` and the command when it is not NAME. Without
    /// them, the site NAME must be in the config file.
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "URL [OPTIONS] [-- COMMAND...]"
    )]
    pub run: Vec<String>,
}

/// Where the ssoxy that made shims is on this machine, by its name: what the shims link to, and
/// what a copy left behind by an upgrade starts instead of itself. Not in the config file, which
/// other machines share.
type Binaries = BTreeMap<String, PathBuf>;

fn shims_dir(paths: &Paths) -> PathBuf {
    paths.data.join("shims")
}

fn shim_file(paths: &Paths, name: &str) -> PathBuf {
    shims_dir(paths).join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn binaries_file(paths: &Paths) -> PathBuf {
    paths.data.join("binaries.json")
}

fn load_binaries(paths: &Paths) -> Result<Binaries> {
    let file = binaries_file(paths);
    match std::fs::read(&file) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("reading {}", file.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Binaries::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
    }
}

fn save_binaries(paths: &Paths, binaries: &Binaries) -> Result<()> {
    let file = binaries_file(paths);
    let json = serde_json::to_string_pretty(binaries)? + "\n";
    // Every shim may read it on every call: renamed into place, it is never half written.
    let tmp = file.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, json)
        .and_then(|()| std::fs::rename(&tmp, &file))
        .inspect_err(|_| _ = std::fs::remove_file(&tmp))
        .with_context(|| format!("writing {}", file.display()))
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
pub(crate) fn same_name(a: &str, b: &str) -> bool {
    a == b || (cfg!(any(windows, target_os = "macos")) && a.eq_ignore_ascii_case(b))
}

/// The arguments to parse: the process's own, or, for a binary started under a shim's name, the
/// `run` of that shim's site. `own` is the binary's own name (`env!("CARGO_BIN_NAME")`). A binary
/// renamed to something that is no shim carries on as itself. A shim that runs another program
/// instead (the real one when bypassed, or a newer ssoxy) exits with its code. Also the config file,
/// when it was read here, so that it is read once.
pub(crate) fn argv(own: &str) -> Result<(Vec<OsString>, Option<Config>)> {
    let args: Vec<OsString> = std::env::args_os().collect();
    let handed = std::env::var_os(HANDED);
    if handed.is_some() {
        // SAFETY: no other thread runs yet (see `settings::argv`). The tool must not see it, or an
        // ssoxy it starts would take itself for this shim.
        unsafe { std::env::remove_var(HANDED) };
    }
    let name = handed.and_then(|n| n.into_string().ok());
    let Some(name) = name.or_else(|| args.first().and_then(|a| invoked_name(Path::new(a)))) else {
        return Ok((args, None));
    };
    if same_name(&name, own) {
        return Ok((args, None));
    }
    let paths = Paths::get()?;
    // A hard link or copy that an upgrade left behind on Windows: the build it came from takes the
    // call as typed, before this one reads a config file that build may read differently, and
    // makes the run line, whose hidden options may have changed since.
    let exe = std::env::current_exe().context("finding the ssoxy executable")?;
    let binaries = load_binaries(&paths).unwrap_or_default();
    if let Some(source) = binaries.get(own)
        && shim_file(&paths, &name).symlink_metadata().is_ok()
        && older(&exe, source)
    {
        let mut cmd = Command::new(source);
        cmd.args(&args[1..]).env(HANDED, name);
        match run_instead(cmd)? {}
    }
    let config = Config::load(&paths.config)?;
    let run = shim_argv(&name, own, &args, &paths, &config, &binaries)?;
    Ok((run.unwrap_or(args), Some(config)))
}

fn shim_argv(
    name: &str,
    own: &str,
    args: &[OsString],
    paths: &Paths,
    config: &Config,
    binaries: &Binaries,
) -> Result<Option<Vec<OsString>>> {
    let Some((key, site)) = config.site(name).filter(|(_, s)| s.shim) else {
        let shim = shim_file(paths, name);
        if shim.symlink_metadata().is_ok() {
            bail!(
                "{} is a shim, but no site {name} in {} has \"shim\": true: add it with `{own} shim \
                 add {name} <url> ...`, or remove the shim with `{own} shim sync`",
                shim.display(),
                paths.config.display()
            );
        }
        return Ok(None);
    };
    let source = binaries.get(own);
    let guard = std::env::var_os(GUARD).unwrap_or_default();
    let guard = guard.to_string_lossy();
    // A program the shim ran directly carries `!<name>`: met again, it was another copy of the shim.
    let direct = format!("!{key}");
    if same_name(&guard, &direct) {
        bail!(
            "the {key} shim started itself: the {key} it found on PATH is another copy of the shim. \
             Remove that copy, or give the real program's path in the site's \"command\""
        );
    }
    let shims = shims_dir(paths);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let child_path = without(&path, &shims);
    let command = site.command(key);
    let shim = shim_file(paths, key);
    // Not `exe`: a copy of the shim past the shim directory must be found, to be caught below.
    let selves: Vec<&Path> = [Some(shim.as_path()), source.map(PathBuf::as_path)]
        .into_iter()
        .flatten()
        .collect();
    let real = real_program(key, &command[0], &shims, &child_path, &selves)?;
    // Bypassed, or started again by its own run's child, which has the run's environment already.
    if same_name(&guard, key) || std::env::var_os(BYPASS).is_some_and(|v| !v.is_empty() && v != "0")
    {
        let mut cmd = Command::new(real);
        cmd.args(&command[1..])
            .args(&args[1..])
            .env("PATH", &child_path)
            .env(GUARD, direct);
        match run_instead(cmd)? {}
    }
    // `--env` takes text; a PATH that isn't stays as it is.
    let changed = child_path.to_str().filter(|_| child_path != path);
    let quiet = std::env::var_os("SSOXY_QUIET").is_none()
        && !config.settings(Some(site)).contains_key("quiet");
    Ok(Some(run_argv(key, &command, args, real, changed, quiet)))
}

/// The real program `program` that the shim `name` runs: the first on `child_path`, which is `PATH`
/// without the shim directory, that isn't one of `selves`, the shim file and the ssoxy it runs,
/// which a link to the shim directory under other names would still find.
fn real_program(
    name: &str,
    program: &str,
    shims: &Path,
    child_path: &OsStr,
    selves: &[&Path],
) -> Result<PathBuf> {
    find_real(program, child_path, selves).with_context(|| {
        format!(
            "could not find {program} on PATH outside {}: install it, or give its path in the \
             \"command\" of the site {name}",
            shims.display()
        )
    })
}

/// The `run` of the shim `name`'s site, with `command`'s leading arguments and then the shim's own
/// arguments `args`. `real` runs with `PATH` set to `child_path` when given: `PATH` without the
/// shim directory, as mise does with its own, so that a tool, or another shim manager, that looks
/// the name up again finds the real program or none. mise's shim of a tool not active in the
/// current directory does exactly that. `quiet` adds `--quiet`. The session is read on the first
/// request, so a call that sends none, such as `--help`, reads nothing and shows no dialog.
fn run_argv(
    name: &str,
    command: &[String],
    args: &[OsString],
    real: PathBuf,
    child_path: Option<&str>,
    quiet: bool,
) -> Vec<OsString> {
    let mut out: Vec<OsString> = vec![args[0].clone(), "run".into(), name.into()];
    if quiet {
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
    out.extend(command[1..].iter().map(Into::into));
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

/// The directories of `path` a program is looked for in. Empty and relative entries are skipped, as
/// Go's `exec.LookPath` does: they name the current directory, whatever that holds.
pub(crate) fn path_dirs(path: &OsStr) -> impl Iterator<Item = PathBuf> + '_ {
    std::env::split_paths(path).filter(|dir| dir.is_absolute())
}

/// Every `program` on [`path_dirs`], in order. A program given with a directory is taken as it is.
/// On Windows, a name without an extension is tried with `PATHEXT`'s extensions that a process can
/// start: `.com`, `.exe`, and `.bat` and `.cmd` through `cmd.exe`,
/// which Rust's `Command` quotes safely or refuses.
fn programs<'a>(program: &str, path: &'a OsStr) -> Box<dyn Iterator<Item = PathBuf> + 'a> {
    let p = Path::new(program);
    if p.components().count() > 1 {
        return Box::new(std::iter::once(p.to_owned()));
    }
    let names = candidate_names(program);
    let found =
        path_dirs(path).flat_map(move |dir| names.clone().into_iter().map(move |n| dir.join(n)));
    Box::new(found.filter(|c| is_program(c)))
}

/// The first `program` on `path`.
pub(crate) fn find_program(program: &str, path: &OsStr) -> Option<PathBuf> {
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

/// Run a `shim` command for the binary `own`, whose parser `cli` gives: `shim add` and
/// `shim sync` check a site's `run` with it, so they refuse options its `run` would.
pub fn command(cmd: Cmd, own: &str, cli: fn() -> clap::Command) -> Result<u8> {
    let paths = Paths::get()?;
    let warnings = writes_shims(&cmd, crate::packaged::warning("the shims"));
    // `sync` puts them in its envelope, which prints them for a person; the others only print.
    if !matches!(cmd, Cmd::Sync { .. }) {
        for w in &warnings {
            crate::eprintln!("ssoxy: {w}");
        }
    }
    match cmd {
        Cmd::Add(add) => self::add(&paths, own, add, cli),
        Cmd::List { json } => list(&paths, own, json),
        Cmd::Sync { json, dry_run } => sync(&paths, own, cli, json, dry_run, &warnings),
        Cmd::Remove { name } => remove(&paths, &name),
    }
}

/// `warning`, if `cmd` writes shims: `list` and `sync --dry-run` write nothing.
fn writes_shims(cmd: &Cmd, warning: Vec<String>) -> Vec<String> {
    match cmd {
        Cmd::List { .. } | Cmd::Sync { dry_run: true, .. } => Vec::new(),
        _ => warning,
    }
}

fn add(paths: &Paths, own: &str, args: AddArgs, cli: fn() -> clap::Command) -> Result<u8> {
    let name = args.name;
    settings::check_site_name(&name)?;
    if args.run.first().is_some_and(|a| a.starts_with('-')) {
        bail!("give the site's URL first: `{own} shim add {name} <url> [options]`");
    }
    if args
        .run
        .iter()
        .any(|a| a.split('=').next() == Some("--verbatim-args"))
    {
        bail!("--verbatim-args is for the shim to set on each call: leave it out");
    }
    let given = match args.run.is_empty() {
        true => None,
        false => Some(site_of(own, &name, args.run, cli)?),
    };
    let exe = stable_exe(&std::env::current_exe().context("finding the ssoxy executable")?);
    let _lock = paths.lock()?;
    let config = settings::update(
        &paths.config,
        |top| {
            let sites = top.object_value_or_set("sites");
            let names = sites
                .properties()
                .into_iter()
                .filter_map(|p| p.decoded_name());
            let mut names: Vec<String> = names.collect();
            match given {
                Some(mut site) => {
                    // An id is lowercase (`check_id`), so a name that differs only by case, which
                    // would be one shim file where the filesystem ignores case, never gets here.
                    if names.contains(&name) {
                        bail!(
                            "a site named {name} exists: `{own} shim add {name}` makes it a shim \
                             as it is; to change it, edit it in {}",
                            paths.config.display()
                        );
                    }
                    site.shim = true;
                    settings::set(&sites, &name, &serde_json::to_value(&site)?);
                }
                None => {
                    names.retain(|n| same_name(n, &name));
                    let site = names.first().and_then(|n| sites.object_value(n));
                    let Some(site) = site else {
                        bail!(
                            "no site named {name} in {}: add it there, or give its URL: `{own} shim \
                             add {name} <url> [options]`",
                            paths.config.display()
                        );
                    };
                    settings::set(&site, "shim", &Value::Bool(true));
                }
            }
            Ok(())
        },
        |config| {
            let (key, site) = config.site(&name).context("the site is gone")?;
            check(own, cli, config, key, site)
        },
    )?;
    let (key, _) = config.site(&name).context("the site is gone")?;
    let mut binaries = load_binaries(paths)?;
    binaries.insert(own.to_owned(), exe.clone());
    save_binaries(paths, &binaries)?;
    let shim = shim_file(paths, key);
    // Windows can't replace a running copy, or a running hard link with no other name: leave a
    // current shim alone.
    match current(&shim, &exe) {
        true => eprintln!("ssoxy: {} already runs {own}", shim.display()),
        false => {
            let how = link(&exe, &shim)?;
            eprintln!("ssoxy: {} is now a {how} to {own}", shim.display());
        }
    }
    path_warning(paths, key);
    Ok(0)
}

/// The site `shim add <name> <run...>` saves: `run`'s options as `own`'s parser reads them, and the
/// command after `--` when it is not `name`.
fn site_of(own: &str, name: &str, run: Vec<String>, cli: fn() -> clap::Command) -> Result<Site> {
    let mut argv: Vec<String> = vec![own.into(), "run".into()];
    let command = run.contains(&"--".to_owned());
    argv.extend(run);
    if !command {
        argv.extend(["--".into(), name.into()]);
    }
    // Nothing is required here: the file's defaults may give it, and `check` reads the whole line.
    let lax = |run: clap::Command| {
        let groups: Vec<_> = run.get_groups().map(|g| g.get_id().clone()).collect();
        let run = run.mut_args(|a| a.required(false));
        groups
            .iter()
            .fold(run, |r, g| r.mut_group(g, |g| g.required(false)))
    };
    let matches = cli()
        .mut_subcommand("run", lax)
        .try_get_matches_from(&argv)
        .map_err(|e| match e.kind() {
            clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion => {
                e.exit()
            }
            _ => anyhow!("{}", e.render()),
        })?;
    let cli = cli();
    let run = cli.find_subcommand("run").context("no `run` here")?;
    let matches = matches.subcommand_matches("run").context("no `run` here")?;
    let mut site = settings::site_from(run, matches)?;
    if site.command == [name] {
        site.command.clear();
    }
    Ok(site)
}

/// Why the site `key` can't be a shim: its method refuses shims or lacks the browser it reads, or
/// `run` refuses its settings.
fn check(
    own: &str,
    cli: fn() -> clap::Command,
    config: &Config,
    key: &str,
    site: &Site,
) -> Result<()> {
    let method = Method::of(config, site);
    if let Some(why) = refused(method) {
        bail!("{key}: the capture method cannot back a shim: {why}");
    }
    if method == Method::Cookies && site.browser.or(config.browser).is_none() {
        bail!(
            "{key}: the cookies method reads one browser: give the site a \"browser\" (--browser), \
             or the file one at the top"
        );
    }
    let program = site.command(key).swap_remove(0);
    let line: Vec<OsString> = [own, "run", key, "--", &program].map(Into::into).into();
    let line = settings::expand(own, &cli(), line, config)?;
    cli()
        .try_get_matches_from(&line)
        .map_err(|e| anyhow!("{}", e.render()))?;
    Ok(())
}

/// Why `method` cannot back a shim, which runs once per command: it takes the keyboard on every
/// read (ADR 0007).
fn refused(method: Method) -> Option<&'static str> {
    (method == Method::Capture).then_some("it takes the keyboard on every read")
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
    mise_links(exe, &["global", "latest"])
        .find(|link| link.canonicalize().is_ok_and(|l| l == real))
        .unwrap_or_else(|| exe.to_owned())
}

/// The links `names` in the `installs/<tool>/` directory of mise that holds `exe`'s version, with
/// the rest of `exe`'s path after the version: where mise's selection of that tool is now.
fn mise_links<'a>(exe: &'a Path, names: &'a [&str]) -> impl Iterator<Item = PathBuf> + 'a {
    exe.ancestors()
        .skip(1)
        .filter_map(|version| {
            let tool = version.parent()?;
            if tool.parent()?.file_name()? != "installs" {
                return None;
            }
            Some((tool, exe.strip_prefix(version).ok()?))
        })
        .flat_map(|(tool, rest)| names.iter().map(move |link| tool.join(link).join(rest)))
}

/// The file a restart of the program running as `exe` would run now, which is not always `exe`
/// (ADR 0084). Under mise a new version is a new folder, so the version `mise use -g` selects.
/// Where `exe` is gone, because Linux names a replaced file `... (deleted)` and Homebrew removes
/// the old version's folder, the program of that name first on `PATH`. Else `exe` itself, which an
/// install in place (Cargo, an unpacked archive) has replaced.
pub fn selected_exe(exe: &Path) -> PathBuf {
    if let Some(link) = mise_links(exe, &["global"]).find(|link| link.is_file()) {
        return link;
    }
    if exe.is_file() {
        return exe.to_owned();
    }
    let name = exe.file_name().and_then(|n| n.to_str());
    let name = name.map(|n| n.trim_end_matches(" (deleted)"));
    let path = std::env::var_os("PATH");
    name.zip(path)
        .and_then(|(name, path)| {
            let found = path_dirs(&path).map(|dir| dir.join(name));
            found.into_iter().find(|file| file.is_file())
        })
        .unwrap_or_else(|| exe.to_owned())
}

/// Say how to put the shim directory on `PATH`, if it isn't, after making the shim `name`.
fn path_warning(paths: &Paths, name: &str) {
    let shims = shims_dir(paths);
    if !on_path(&shims) {
        eprintln!(
            "ssoxy: add {} to PATH, ahead of the real {name}:\n  {}",
            shims.display(),
            path_hint(&shims)
        );
    }
}

/// The sites with `"shim": true`.
fn shims(config: &Config) -> impl Iterator<Item = (&String, &Site)> {
    config.sites.iter().filter(|(_, s)| s.shim)
}

/// The files in the shim directory that no site asks for.
fn orphans(paths: &Paths, config: &Config) -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir(shims_dir(paths)) else {
        return Vec::new();
    };
    let files = dir.filter_map(|e| Some(e.ok()?.path()));
    files
        .filter(|f| {
            let name = invoked_name(f).unwrap_or_default();
            !name.starts_with('.') && !shims(config).any(|(n, _)| same_name(n, &name))
        })
        .collect()
}

/// What `shim list` answers (`data`).
#[derive(serde::Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Shims {
    /// The folder the shims are in.
    pub directory: String,
    /// Whether it is on `PATH`.
    pub on_path: bool,
    /// The shims the config file asks for.
    pub shims: Vec<ShimInfo>,
    /// Files in the folder that no site asks for: `shim sync` removes them.
    pub orphans: Vec<String>,
}

/// One shim of [`Shims`].
#[derive(serde::Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ShimInfo {
    pub name: String,
    /// What it runs through ssoxy, the real program first.
    pub command: Vec<String>,
    /// What stops it from working, each with what to do.
    pub problems: Vec<String>,
}

fn list(paths: &Paths, own: &str, json: Json) -> Result<u8> {
    let config = Config::load(&paths.config)?;
    config.warn();
    let binaries = load_binaries(paths)?;
    let orphans = orphans(paths, &config);
    let shim_dir = shims_dir(paths);
    let mut data = Shims {
        directory: shim_dir.display().to_string(),
        on_path: on_path(&shim_dir),
        shims: Vec::new(),
        orphans: orphans.iter().map(|o| o.display().to_string()).collect(),
    };
    let mut text = Vec::new();
    if shims(&config).next().is_none() && orphans.is_empty() {
        text.push(format!(
            "no shims; add one with `{own} shim add <name> <url> ...`"
        ));
        return answer(json, &data, &text);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let source = binaries.get(own);
    for (name, site) in shims(&config) {
        let command = site.command(name);
        text.push(format!("{name}: {own} run {name} -- {}", command.join(" ")));
        let shim = shim_file(paths, name);
        let problems = problems(&shim, name, site, own, source, &shim_dir, &path);
        text.extend(problems.iter().map(|p| format!("  ! {p}")));
        data.shims.push(ShimInfo {
            name: name.clone(),
            command,
            problems,
        });
    }
    let fix = match config.found {
        true => format!("`{own} shim sync` removes it"),
        false => format!("there is no {}", paths.config.display()),
    };
    for orphan in &orphans {
        text.push(format!(
            "! {} is a shim no site asks for: {fix}",
            orphan.display()
        ));
    }
    if !data.on_path {
        text.push(format!(
            "! {} is not on PATH; add it ahead of the real tools:\n  {}",
            shim_dir.display(),
            path_hint(&shim_dir)
        ));
    }
    answer(json, &data, &text)
}

/// A shim command's answer: `data` as the envelope, or `text` on stdout.
fn answer(json: Json, data: &impl serde::Serialize, text: &[String]) -> Result<u8> {
    output::emit(
        json,
        true,
        &serde_json::to_value(data)?,
        &[],
        &text.join("\n"),
    );
    Ok(0)
}

/// What stops the shim `name` of `site` from working. `source` is where ssoxy, `binary`, was when it
/// last made a shim on this machine.
fn problems(
    shim: &Path,
    name: &str,
    site: &Site,
    binary: &str,
    source: Option<&PathBuf>,
    shims: &Path,
    path: &OsStr,
) -> Vec<String> {
    let mut out = Vec::new();
    let sync = format!("`{binary} shim sync`");
    let (Ok(meta), Some(source)) = (shim.symlink_metadata(), source) else {
        out.push(format!("{} is missing: run {sync}", shim.display()));
        return out;
    };
    if !source.is_file() {
        out.push(format!(
            "{}, which it runs, is gone: run {sync} from where ssoxy is now",
            source.display()
        ));
    } else if !meta.is_symlink() && older(shim, source) {
        out.push(format!(
            "{} is a copy of an older {binary}, so it starts {} instead: {sync} makes it again",
            shim.display(),
            source.display()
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
    let command = site.command(name);
    if find_real(&command[0], &without(path, shims), &[shim, source]).is_none() {
        out.push(format!(
            "{} is not on PATH outside the shim directory",
            command[0]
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

/// Make the shims the config file asks for, linked to this ssoxy. A shim that runs it already
/// stays. Files in the shim directory that no site asks for go. With `dry_run`, it lists what it
/// would write or remove and changes nothing, the lock file included.
/// What `shim sync` answers (`data`).
#[derive(serde::Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Synced {
    /// What each shim the config file asks for came to.
    pub shims: Vec<SyncedShim>,
    /// Files removed from the shim folder: no site asks for them.
    pub removed: Vec<String>,
    /// Files no site asks for that stayed: there is no config file to say they should go.
    pub kept: Vec<String>,
    /// With `--dry-run`, each change `shim sync` would make, and none was made.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub would: Vec<String>,
}

/// One shim of [`Synced`].
#[derive(serde::Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SyncedShim {
    pub name: String,
    /// `linked` (made now), `would_link` (with `--dry-run`), `current` (ran this ssoxy already) or
    /// `failed`.
    pub state: &'static str,
    /// Why, with `failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn sync(
    paths: &Paths,
    own: &str,
    cli: fn() -> clap::Command,
    json: Json,
    dry_run: bool,
    warnings: &[String],
) -> Result<u8> {
    let _lock = (!dry_run).then(|| paths.lock()).transpose()?;
    let config = Config::load(&paths.config)?;
    config.warn();
    let mut binaries = load_binaries(paths)?;
    let before = binaries.clone();
    let exe = stable_exe(&std::env::current_exe().context("finding the ssoxy executable")?);
    binaries.insert(own.to_owned(), exe);
    match dry_run {
        false => save_binaries(paths, &binaries)?,
        true if binaries != before => {
            output::would(format!("would write {}", binaries_file(paths).display()));
        }
        true => {}
    }
    let mut failed = false;
    let mut data = Synced {
        shims: Vec::new(),
        removed: Vec::new(),
        kept: Vec::new(),
        would: Vec::new(),
    };
    for (name, site) in shims(&config) {
        let made = check(own, cli, &config, name, site)
            .and_then(|()| make(paths, name, &binaries[own], dry_run));
        let (state, error) = match made {
            Ok(true) if dry_run => ("would_link", None),
            Ok(true) => ("linked", None),
            Ok(false) => ("current", None),
            Err(e) => {
                eprintln!("ssoxy: {name}: {e:#}");
                failed = true;
                ("failed", Some(format!("{e:#}")))
            }
        };
        data.shims.push(SyncedShim {
            name: name.clone(),
            state,
            error,
        });
    }
    // No file, say a typo in SSOXY_CONFIG: it asks for nothing, but it doesn't take every shim away.
    let orphans = orphans(paths, &config);
    if !config.found && !orphans.is_empty() {
        eprintln!(
            "ssoxy: no {}, so the shims in {} stay: create it, or remove them by hand",
            paths.config.display(),
            shims_dir(paths).display()
        );
        data.kept = orphans.iter().map(|o| o.display().to_string()).collect();
        data.would = output::take_would();
        output::emit(
            json,
            false,
            &serde_json::to_value(&data)?,
            warnings,
            &data.would.join("\n"),
        );
        return Ok(1);
    }
    for orphan in orphans {
        if dry_run {
            output::would(format!("would remove {}", orphan.display()));
            continue;
        }
        match std::fs::remove_file(&orphan) {
            Ok(()) => {
                eprintln!(
                    "ssoxy: removed {}: no site in {} asks for it",
                    orphan.display(),
                    paths.config.display()
                );
                data.removed.push(orphan.display().to_string());
            }
            Err(e) => {
                eprintln!("ssoxy: removing {}: {e}", orphan.display());
                failed = true;
            }
        }
    }
    if let Some((name, _)) = shims(&config).next() {
        path_warning(paths, name);
    }
    data.would = output::take_would();
    let text = data.would.join("\n");
    output::emit(
        json,
        !failed,
        &serde_json::to_value(&data)?,
        warnings,
        &text,
    );
    Ok(u8::from(failed))
}

/// Make the shim `name` run `source`, unless it does already: whether it was made now, or with
/// `dry_run`, would be (which it says with [`output::would`]).
fn make(paths: &Paths, name: &str, source: &Path, dry_run: bool) -> Result<bool> {
    let shim = shim_file(paths, name);
    if current(&shim, source) {
        eprintln!(
            "ssoxy: {} already runs {}",
            shim.display(),
            source.display()
        );
        return Ok(false);
    }
    if !source.is_file() {
        bail!(
            "{} is gone: run its `shim sync` where it is now",
            source.display()
        );
    }
    if dry_run {
        output::would(format!(
            "would link {} to {}",
            shim.display(),
            source.display()
        ));
        return Ok(true);
    }
    let how = link(source, &shim)?;
    eprintln!(
        "ssoxy: {} is now a {how} to {}",
        shim.display(),
        source.display()
    );
    Ok(true)
}

fn remove(paths: &Paths, name: &str) -> Result<u8> {
    settings::check_site_name(name)?;
    let _lock = paths.lock()?;
    let mut key = None;
    let unshim = |top: &jsonc_parser::cst::CstObject| {
        let sites = top
            .object_value("sites")
            .map(|s| s.properties())
            .unwrap_or_default();
        let site = sites.into_iter().find(|p| {
            let shim = p
                .object_value()
                .and_then(|s| s.get("shim")?.to_serde_value());
            p.decoded_name().is_some_and(|n| same_name(&n, name)) && shim == Some(Value::Bool(true))
        });
        if let Some(site) = site {
            key = site.decoded_name();
            settings::unset(&site.object_value().context("no site")?, "shim");
        }
        Ok(())
    };
    settings::update(&paths.config, unshim, |_| Ok(()))?;
    let shim = shim_file(paths, key.as_deref().unwrap_or(name));
    let linked = match std::fs::remove_file(&shim) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e).with_context(|| format!("removing {}", shim.display())),
    };
    if key.is_none() && !linked {
        bail!("no shim named {name}");
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The packaged-app warning goes with the commands that write shims, and `sync --json` carries
    /// it in the envelope's `warnings` (ADR 0038).
    #[test]
    fn only_a_command_that_writes_shims_gets_the_packaged_warning() {
        let w = || strings(&["packaged"]);
        let json = Json { json: true };
        let add = Cmd::Add(AddArgs {
            name: "x".into(),
            run: Vec::new(),
        });
        let remove = Cmd::Remove { name: "x".into() };
        assert_eq!(writes_shims(&add, w()), w());
        assert_eq!(writes_shims(&remove, w()), w());
        let sync = |dry_run| Cmd::Sync { json, dry_run };
        assert_eq!(writes_shims(&sync(false), w()), w());
        assert!(writes_shims(&sync(true), w()).is_empty());
        assert!(writes_shims(&Cmd::List { json }, w()).is_empty());
        let envelope = output::render(json, true, &serde_json::json!({}), &w(), "");
        let envelope: serde_json::Value = serde_json::from_str(&envelope).unwrap();
        assert_eq!(envelope["warnings"], serde_json::json!(["packaged"]));
    }

    #[test]
    fn shim_add_saves_run_s_options_and_the_command_after_the_separator() {
        fn cli() -> clap::Command {
            #[derive(clap::Parser)]
            enum Cli {
                Run {
                    #[command(flatten)]
                    run: crate::config::RunArgs,
                    /// Required, to show that `shim add` doesn't require it.
                    #[arg(long, value_enum)]
                    browser: crate::config::Browser,
                },
            }
            <Cli as clap::CommandFactory>::command()
        }
        let run = strings(&[
            "https://tc.test",
            "--env=T={token}",
            "--",
            "mise",
            "x",
            "--",
            "teamcity",
        ]);
        // No `--browser`: the file's may do. `check` reads the whole line.
        let site = site_of("ssoxy", "teamcity", run, cli).unwrap();
        assert!(site.browser.is_none());
        assert_eq!(site.url, "https://tc.test");
        assert_eq!(site.env["T"], "{token}");
        assert_eq!(site.command, strings(&["mise", "x", "--", "teamcity"]));
        let site = site_of(
            "ssoxy",
            "teamcity",
            strings(&["https://tc.test", "--", "teamcity"]),
            cli,
        );
        assert!(
            site.unwrap().command.is_empty(),
            "the shim's own name, left out"
        );
        assert!(
            site_of(
                "ssoxy",
                "teamcity",
                strings(&["https://tc.test", "--nope"]),
                cli
            )
            .is_err()
        );
    }

    #[test]
    fn methods_that_ask_on_every_run_cannot_back_a_shim() {
        assert_eq!(refused(Method::Cookies), None);
        assert_eq!(refused(Method::Extension), None);
        assert!(refused(Method::Capture).is_some());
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
        let command = strings(&["tool"]);
        let child_path = without(&path, shims.path());
        assert_eq!(child_path, bin.path().as_os_str());
        let found = real_program("tool", "tool", shims.path(), &child_path, &[&shim]).unwrap();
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
                let found = real_program("tool", "tool", shims.path(), &kept, &[&shim]).unwrap();
                assert_eq!(found, real);
            }
            Err(e) if cfg!(windows) => eprintln!("no directory link here: {e}"),
            Err(e) => panic!("{e}"),
        }
        let args: Vec<OsString> = vec!["tool".into(), "--flag".into(), "https://a.test/x".into()];
        let argv = run_argv("tool", &command, &args, found, child_path.to_str(), true);
        let child_path = format!("PATH={}", bin.path().to_str().unwrap());
        let want: Vec<OsString> = vec![
            "tool".into(),
            "run".into(),
            "tool".into(),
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
        let argv = run_argv("tool", &command, &args, real, None, false);
        assert!(!argv.iter().any(|a| a == "--quiet"), "the config file says");

        let only_shims = std::env::join_paths([shims.path()]).unwrap();
        let none = without(&only_shims, shims.path());
        let err = real_program("tool", "tool", shims.path(), &none, &[&shim]).unwrap_err();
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
        let tool = root.path().join("installs").join("ssoxy");
        let version = tool.join("1.2.3");
        std::fs::create_dir_all(&version).unwrap();
        let exe = version.join("ssoxy");
        std::fs::write(&exe, "").unwrap();
        assert_eq!(stable_exe(&exe), exe, "no link: the binary itself");

        dir_link(&version, &tool.join("latest"));
        assert_eq!(stable_exe(&exe), tool.join("latest").join("ssoxy"));
        dir_link(&version, &tool.join("global"));
        let global = tool.join("global").join("ssoxy");
        assert_eq!(stable_exe(&exe), global, "`mise use -g` comes first");
        assert_eq!(stable_exe(&global), global, "also when run through it");

        let older = tool.join("1.2.2");
        std::fs::create_dir_all(&older).unwrap();
        let older = older.join("ssoxy");
        std::fs::write(&older, "").unwrap();
        assert_eq!(
            stable_exe(&older),
            older,
            "a link to another version is not this binary"
        );

        // Not mise's: another user could plant /tmp/global next to /tmp/x/ssoxy.
        let loose = root.path().join("x");
        std::fs::create_dir_all(&loose).unwrap();
        std::fs::write(loose.join("ssoxy"), "").unwrap();
        dir_link(&loose, &root.path().join("global"));
        let exe = loose.join("ssoxy");
        assert_eq!(
            stable_exe(&exe),
            exe,
            "a link outside an installs directory"
        );
    }

    #[test]
    fn a_restart_runs_the_version_mise_selects_or_the_file_in_place() {
        let root = tempfile::tempdir().unwrap();
        let tool = root.path().join("installs").join("ssoxy");
        let (old, new) = (tool.join("1.2.3"), tool.join("1.3.0"));
        for version in [&old, &new] {
            std::fs::create_dir_all(version).unwrap();
            std::fs::write(version.join("ssoxy"), "").unwrap();
        }
        let (old_exe, new_exe) = (old.join("ssoxy"), new.join("ssoxy"));
        // No link: the file itself, which an install in place replaces.
        assert_eq!(selected_exe(&old_exe), old_exe);
        // `latest` is the newest installed, not what the user chose: only `global` counts.
        dir_link(&new, &tool.join("latest"));
        assert_eq!(selected_exe(&old_exe), old_exe);
        dir_link(&old, &tool.join("global"));
        assert_eq!(selected_exe(&old_exe), tool.join("global").join("ssoxy"));
        // `mise use -g` of the new version moves the link: a restart runs it.
        #[cfg(unix)]
        std::fs::remove_file(tool.join("global")).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(tool.join("global")).unwrap();
        dir_link(&new, &tool.join("global"));
        assert_eq!(
            selected_exe(&old_exe).canonicalize().unwrap(),
            new_exe.canonicalize().unwrap()
        );
        // The file is gone, as Homebrew's and Linux's `(deleted)` leave it: what is on PATH.
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("tool"), "").unwrap();
        let gone = root.path().join("gone").join("tool (deleted)");
        let path = std::env::join_paths([&bin]).unwrap();
        let found = temp_env_path(&path, || selected_exe(&gone));
        assert_eq!(found, bin.join("tool"));
    }

    #[test]
    fn an_exe_that_is_gone_is_not_looked_up_in_a_relative_path_entry() {
        let here = tempfile::tempdir_in(".").unwrap();
        std::fs::write(here.path().join("tool"), "").unwrap();
        let path = std::env::join_paths([here.path().file_name().unwrap()]).unwrap();
        let gone = here.path().join("gone").join("tool");
        assert_eq!(temp_env_path(&path, || selected_exe(&gone)), gone);
    }

    /// Runs `f` with `PATH` set to `path`, under the lock the tests that read it hold.
    fn temp_env_path<T>(path: &std::ffi::OsStr, f: impl FnOnce() -> T) -> T {
        let _guard = PATH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let before = std::env::var_os("PATH");
        // SAFETY: the lock keeps the other tests that change the environment out.
        unsafe { std::env::set_var("PATH", path) };
        let got = f();
        match before {
            // SAFETY: as above.
            Some(before) => unsafe { std::env::set_var("PATH", before) },
            // SAFETY: as above.
            None => unsafe { std::env::remove_var("PATH") },
        }
        got
    }

    static PATH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
}
