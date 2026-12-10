//! Runs `ssoxy` as a hidden child for the commands the dashboard does not do in process: the slow
//! check of the Health tab and the registrations of the Extension tab. No window opens for it,
//! nothing may ask, and it is killed after [`TIMEOUT`] or when `cancel` is set.
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const TIMEOUT: Duration = Duration::from_secs(30);

/// What `exe` with `args` printed on stdout, once it has ended, or why it did not run.
pub fn run(exe: &Path, args: &[&str], cancel: &AtomicBool) -> Result<String, String> {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args)
        .env("SSOXY_ASK", "never")
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_NO_OPEN", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: a console child of a console app shares its window anyway; this keeps
        // it from ever making one of its own.
        cmd.creation_flags(0x0800_0000);
    }
    let what = args.first().copied().unwrap_or_default();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not run {}: {e}", exe.display()))?;
    let mut stdout = child.stdout.take().ok_or("no output to read")?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut text);
        text
    });
    let began = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(e) => return Err(format!("could not wait for {what}: {e}")),
        }
        let why = match (cancel.load(Ordering::Relaxed), began.elapsed() > TIMEOUT) {
            (true, _) => "stopped",
            (_, true) => "stopped: it took more than 30 seconds",
            _ => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("`ssoxy {what}` was {why}"));
    }
    Ok(reader.join().unwrap_or_default())
}
