//! Shims: a command-line tool run through ssoxy under its own name. `shim add` saves the arguments
//! of a `run` under a name and links `<shim dir>/<name>` to the method binary; started under that
//! name, the binary runs `run` with them and the real program found on `PATH` past the shim
//! directory. See docs/adr/0012-cli-shims.md.
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Set for the child of a shim's `run`, to its name: a shim that finds it set to its own name would
/// start itself again.
const GUARD: &str = "SSOXY_SHIM";

/// `--env` names and values.
type EnvValues = &'static [(&'static str, &'static str)];

/// Tools whose flags are known: the `--token-env` and the `--env` values `shim add` fills in when the
/// user gives no `--token-env`. `{site}` is the site the user gave.
const SHIPPED: &[(&str, &str, EnvValues)] = &[
    (
        "teamcity",
        "TEAMCITY_TOKEN",
        // The hop to ssoxy is plain HTTP on loopback: no need for its warning on every command.
        &[("TEAMCITY_URL", "{site}"), ("TC_INSECURE_SKIP_WARN", "1")],
    ),
    (
        "grafanactl",
        "GRAFANA_TOKEN",
        // grafanactl needs an org (or a Grafana Cloud stack) even with a token; a self-hosted
        // Grafana's first org is 1.
        &[("GRAFANA_SERVER", "{site}"), ("GRAFANA_ORG_ID", "1")],
    ),
    (
        "vault",
        "SSOXY_TOKEN",
        &[
            ("VAULT_ADDR", "{site}"),
            // Vault sends its own token in X-Vault-Token and can add other headers only from this.
            (
                "VAULT_HEADERS",
                r#"{"Authorization":"Bearer ${SSOXY_TOKEN}"}"#,
            ),
        ],
    ),
];

/// `shim`: manage the shims of this method.
#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Save a `run` under NAME and put a NAME shim in the shim directory, so that running NAME runs
    /// the real NAME through ssoxy. Known tools (teamcity, grafanactl, vault) need only the site and
    /// the method's options; others also need `--token-env` and `--env`, as for `run`.
    Add(AddArgs),
    /// List the shims, with what stops any of them from working.
    List,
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
    /// The site and `run`'s options, then `--` and the command when it is not NAME. Leave them out
    /// to make the shim again from its saved profile, for example after updating ssoxy.
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "SITE [OPTIONS] [-- COMMAND...]"
    )]
    pub run: Vec<String>,
}

/// One saved shim: the `run` arguments before `--`, and the command with its leading arguments.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
struct Profile {
    /// The method binary that made the shim, such as `ssoxy-cookies`.
    method: String,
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
        let data = dirs::data_local_dir().context("no local data directory for this user")?;
        Ok(Self {
            profiles: config.join("ssoxy").join("shims.json"),
            shims: data.join("ssoxy").join("shims"),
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
        std::fs::write(&self.profiles, json)
            .with_context(|| format!("writing {}", self.profiles.display()))
    }

    fn shim(&self, name: &str) -> PathBuf {
        self.shims
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    }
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

fn same_name(a: &str, b: &str) -> bool {
    a == b || (cfg!(windows) && a.eq_ignore_ascii_case(b))
}

/// The arguments to parse: the process's own, or, for a binary started under a shim's name, the
/// `run` that shim stands for. `own` is the binary's own name (`env!("CARGO_BIN_NAME")`). A binary
/// renamed to something that is no shim carries on as itself. Exits with an error when the shim
/// cannot run.
pub fn argv(own: &str) -> Vec<OsString> {
    let args: Vec<OsString> = std::env::args_os().collect();
    let Some(name) = args.first().and_then(|a| invoked_name(Path::new(a))) else {
        return args;
    };
    if same_name(&name, own) {
        return args;
    }
    match shim_argv(&name, &args) {
        Ok(Some(run)) => run,
        Ok(None) => args,
        Err(e) => {
            eprintln!("ssoxy: {e:#}");
            std::process::exit(70);
        }
    }
}

fn shim_argv(name: &str, args: &[OsString]) -> Result<Option<Vec<OsString>>> {
    let home = Home::get()?;
    let profiles = home.load()?;
    let Some(profile) = profiles
        .iter()
        .find(|(n, _)| same_name(n, name))
        .map(|(_, p)| p)
    else {
        return Ok(None);
    };
    if std::env::var_os(GUARD).is_some_and(|v| same_name(&v.to_string_lossy(), name)) {
        bail!(
            "the {name} shim started itself: the {name} it found on PATH is another copy of the shim. \
             Remove that copy, or give the real program's path with `shim add {name} ... -- <path>`"
        );
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    run_argv(name, profile, args, &home.shims, &path).map(Some)
}

/// The `run` the shim `name` stands for, with the shim's own arguments `args` at the end. The real
/// program is looked up, and the child runs, with `path` minus the shim directory, as mise does with
/// its own: a tool, or another shim manager, that looks the name up again finds the real program or
/// none. mise's shim of a tool not active in the current directory does exactly that.
fn run_argv(
    name: &str,
    profile: &Profile,
    args: &[OsString],
    shims: &Path,
    path: &OsStr,
) -> Result<Vec<OsString>> {
    let program = &profile.command[0];
    let child_path = without(path, shims);
    let real = find_program(program, &child_path).with_context(|| {
        format!(
            "could not find {program} on PATH outside {}: install it, or give its path with \
             `shim add {name} ... -- <path>`",
            shims.display()
        )
    })?;
    let mut out: Vec<OsString> = vec![args[0].clone(), "run".into()];
    out.extend(profile.run.iter().map(Into::into));
    out.extend(["--env".into(), format!("{GUARD}={name}").into()]);
    // `--env` takes text; a PATH that isn't stays as it is.
    if let Some(p) = child_path.to_str().filter(|_| child_path != path) {
        out.extend(["--env".into(), format!("PATH={p}").into()]);
    }
    out.push("--".into());
    out.push(real.into_os_string());
    out.extend(profile.command[1..].iter().map(Into::into));
    out.extend(args[1..].iter().cloned());
    Ok(out)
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

/// The first `program` on `path`. A program given with a directory is taken as it is. On Windows, a
/// name without an extension is tried with `PATHEXT`'s extensions that a process can start: `.com`,
/// `.exe`, and `.bat` and `.cmd` through `cmd.exe`, which Rust's `Command` quotes safely or refuses.
fn find_program(program: &str, path: &OsStr) -> Option<PathBuf> {
    let p = Path::new(program);
    if p.components().count() > 1 {
        return Some(p.to_owned());
    }
    let names = candidate_names(program);
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|c| is_program(c))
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
    let mut profiles = home.load()?;
    let profile = if args.run.is_empty() {
        let saved = profiles
            .get(&name)
            .with_context(|| format!("no shim named {name}: give its site, as for `run`"))?;
        if saved.method != own {
            bail!(
                "{} made the {name} shim: run `{} shim add {name}`",
                saved.method,
                saved.method
            );
        }
        saved.clone()
    } else {
        profile(own, &name, args.run)
    };
    let mut probe: Vec<OsString> = vec![own.into(), "run".into()];
    probe.extend(profile.run.iter().map(Into::into));
    probe.extend(["--".into(), profile.command[0].clone().into()]);
    check(probe).map_err(|e| anyhow::anyhow!("{}", e.render()))?;

    let exe = std::env::current_exe().context("finding the ssoxy executable")?;
    let shim = home.shim(&name);
    let how = link(&stable_exe(&exe), &shim)?;
    profiles.insert(name.clone(), profile);
    home.save(&profiles)?;
    eprintln!("ssoxy: {} is now a {how} to {own}", shim.display());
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

/// The profile for `shim add <name> <run...>`: `run` up to `--`, filled in from [`SHIPPED`] when it
/// sets no `--token-env` (and no `--env` of the same name), and the command after `--`, `name` by
/// default.
fn profile(own: &str, name: &str, mut run: Vec<String>) -> Profile {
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
    let has_token = run
        .iter()
        .any(|a| a == "--token-env" || a.starts_with("--token-env="));
    if let (false, Some(site), Some((_, token, env))) = (
        has_token,
        run.first().cloned(),
        SHIPPED.iter().find(|(n, ..)| same_name(n, name)),
    ) {
        run.extend(["--token-env".to_owned(), (*token).to_owned()]);
        for (k, v) in *env {
            // The user's own `--env` for the same name wins: the later one would.
            let prefix = format!("{k}=");
            if !run
                .iter()
                .any(|a| a.trim_start_matches("--env=").starts_with(&prefix))
            {
                run.extend([
                    "--env".to_owned(),
                    format!("{prefix}{}", v.replace("{site}", &site)),
                ]);
            }
        }
    }
    Profile {
        method: own.to_owned(),
        run,
        command,
    }
}

/// Make `shim` run `target`: a symlink, or on Windows without the right to make one, a hard link,
/// or a copy. Says which.
fn link(target: &Path, shim: &Path) -> Result<&'static str> {
    let dir = shim.parent().context("no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    match std::fs::remove_file(shim) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(e)
                .with_context(|| format!("replacing {} (is it running?)", shim.display()));
        }
        _ => {}
    }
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
    let current = std::env::current_exe().map(|e| stable_exe(&e)).ok();
    for (name, p) in &profiles {
        println!(
            "{name}: {} run {} -- {}",
            p.method,
            p.run.join(" "),
            p.command.join(" ")
        );
        let shim = home.shim(name);
        for problem in problems(&shim, name, p, own, current.as_deref(), &home.shims, &path) {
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
fn problems(
    shim: &Path,
    name: &str,
    profile: &Profile,
    own: &str,
    current: Option<&Path>,
    shims: &Path,
    path: &OsStr,
) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(meta) = shim.symlink_metadata() else {
        out.push(format!(
            "{} is missing: run `{} shim add {name}`",
            shim.display(),
            profile.method
        ));
        return out;
    };
    if meta.is_symlink() && shim.metadata().is_err() {
        out.push(format!(
            "{} points at a binary that is gone: run `{} shim add {name}`",
            shim.display(),
            profile.method
        ));
    }
    if !meta.is_symlink() && profile.method == own && current.is_some_and(|c| !same_bytes(shim, c))
    {
        out.push(format!(
            "{} is a copy of an older {own}: run `{own} shim add {name}`",
            shim.display()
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
    if find_program(&profile.command[0], &without(path, shims)).is_none() {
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

fn same_bytes(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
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

fn remove(home: &Home, name: &str) -> Result<u8> {
    check_name(name)?;
    let mut profiles = home.load()?;
    let removed = profiles.remove(name).is_some();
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
    fn a_shipped_tool_gets_its_token_and_url_variables() {
        let p = profile(
            "ssoxy-cookies",
            "teamcity",
            strings(&["https://tc.example.org", "--browser", "brave"]),
        );
        assert_eq!(
            p.run,
            strings(&[
                "https://tc.example.org",
                "--browser",
                "brave",
                "--token-env",
                "TEAMCITY_TOKEN",
                "--env",
                "TEAMCITY_URL=https://tc.example.org",
                "--env",
                "TC_INSECURE_SKIP_WARN=1",
            ])
        );
        assert_eq!(p.command, ["teamcity"]);
        let vault = profile("ssoxy-cookies", "vault", strings(&["https://v.test"]));
        assert!(
            vault
                .run
                .contains(&r#"VAULT_HEADERS={"Authorization":"Bearer ${SSOXY_TOKEN}"}"#.to_owned())
        );
    }

    #[test]
    fn the_user_s_token_env_and_command_win() {
        let p = profile(
            "ssoxy-cookies",
            "teamcity",
            strings(&[
                "https://tc.test",
                "--token-env=MY",
                "--",
                "mise",
                "x",
                "--",
                "teamcity",
            ]),
        );
        assert_eq!(p.run, strings(&["https://tc.test", "--token-env=MY"]));
        assert_eq!(p.command, strings(&["mise", "x", "--", "teamcity"]));
        let org = profile(
            "ssoxy-cookies",
            "grafanactl",
            strings(&["https://g.test", "--env", "GRAFANA_ORG_ID=2"]),
        );
        assert!(org.run.contains(&"GRAFANA_ORG_ID=2".to_owned()));
        assert!(
            !org.run.contains(&"GRAFANA_ORG_ID=1".to_owned()),
            "{:?}",
            org.run
        );
        assert!(
            org.run
                .contains(&"GRAFANA_SERVER=https://g.test".to_owned())
        );
        let other = profile("ssoxy-cookies", "tool", strings(&["https://a.test"]));
        assert_eq!(other.run, ["https://a.test"], "nothing to fill in");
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
            assert!(same_name("teamcity", "TeamCity"));
        }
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
        program(shims.path(), "tool");
        let real = program(bin.path(), "tool");
        let path = std::env::join_paths([shims.path(), bin.path()]).unwrap();
        assert_eq!(
            find_program("tool", &path).unwrap().parent(),
            Some(shims.path()),
            "the shim comes first on PATH"
        );
        let profile = Profile {
            method: "ssoxy-cookies".into(),
            run: vec!["https://a.test".into()],
            command: vec!["tool".into()],
        };
        let args: Vec<OsString> = vec!["tool".into(), "--flag".into()];
        let argv = run_argv("tool", &profile, &args, shims.path(), &path).unwrap();
        let child_path = format!("PATH={}", bin.path().to_str().unwrap());
        let want: Vec<OsString> = vec![
            "tool".into(),
            "run".into(),
            "https://a.test".into(),
            "--env".into(),
            "SSOXY_SHIM=tool".into(),
            "--env".into(),
            child_path.into(),
            "--".into(),
            real.into(),
            "--flag".into(),
        ];
        assert_eq!(argv, want);

        let only_shims = std::env::join_paths([shims.path()]).unwrap();
        let err = run_argv("tool", &profile, &args, shims.path(), &only_shims).unwrap_err();
        assert!(
            err.to_string().contains("could not find tool on PATH"),
            "{err}"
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
