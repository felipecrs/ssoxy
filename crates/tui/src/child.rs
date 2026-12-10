//! Runs `ssoxy` as a hidden child for the commands the dashboard does not do in process: the slow
//! check of the Health tab and the registrations of the Extension tab. No window opens for it,
//! nothing may ask, and it is killed after [`TIMEOUT`] or as soon as [`Job::stop`] is called, from
//! the thread that calls it (the quit path included), not at the next turn of a loop.
use std::path::Path;
use std::process::Child;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const TIMEOUT: Duration = Duration::from_secs(30);

/// One run of a child, which another thread can stop.
#[derive(Default)]
pub struct Job {
    stopped: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl Job {
    /// Kills the child now, if it is running, and keeps a child that has yet to start from running.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

/// What `exe` with `args` printed on stdout, once it has ended, or why it did not run.
pub fn run(exe: &Path, args: &[&str], job: &Job) -> Result<String, String> {
    run_for(exe, args, job, TIMEOUT)
}

fn run_for(exe: &Path, args: &[&str], job: &Job, timeout: Duration) -> Result<String, String> {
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
    *job.child.lock().unwrap() = Some(child);
    // Stopped before the child was in the job: it was not killed by `stop`.
    if job.stopped() {
        job.stop();
    }
    let began = Instant::now();
    let why = loop {
        let ended = match job.child.lock().unwrap().as_mut().map(Child::try_wait) {
            Some(Ok(Some(_))) => true,
            Some(Ok(None)) => false,
            Some(Err(e)) => return Err(format!("could not wait for {what}: {e}")),
            None => true,
        };
        if job.stopped() {
            break "stopped";
        }
        if ended {
            return Ok(reader.join().unwrap_or_default());
        }
        if began.elapsed() > timeout {
            break "stopped: it took too long";
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if let Some(child) = job.child.lock().unwrap().as_mut() {
        let _ = child.kill();
        let _ = child.wait();
    }
    Err(format!("`ssoxy {what}` was {why}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test binary itself is the fake child: started with this variable set and the name of
    /// the ignored test below, it sleeps for a minute, as a hung `ssoxy setup` would.
    const FAKE: &str = "SSOXY_TUI_FAKE_CHILD";

    #[test]
    #[ignore = "the child of the tests below, not a test"]
    fn fake_child() {
        if std::env::var_os(FAKE).is_some() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    fn fake(args: &[&str], job: &Job, timeout: Duration) -> (Result<String, String>, Duration) {
        // Inherited by the child, which `run_for` otherwise leaves as it finds it.
        unsafe { std::env::set_var(FAKE, "1") };
        let exe = std::env::current_exe().unwrap();
        let began = Instant::now();
        let r = run_for(&exe, args, job, timeout);
        (r, began.elapsed())
    }

    const SLEEP: &[&str] = &[
        "--ignored",
        "--exact",
        "child::tests::fake_child",
        "--nocapture",
    ];

    #[test]
    fn a_child_that_takes_too_long_is_killed() {
        let (r, took) = fake(SLEEP, &Job::default(), Duration::from_millis(400));
        assert!(r.unwrap_err().contains("took too long"));
        assert!(took < Duration::from_secs(20), "{took:?}");
    }

    /// Quitting calls `stop` from the main thread: the child is killed there and then, and the
    /// run ends at once, not at the end of a poll.
    #[test]
    fn stop_kills_the_child_from_the_calling_thread() {
        let job = std::sync::Arc::new(Job::default());
        let stopper = job.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            stopper.stop();
        });
        let (r, took) = fake(SLEEP, &job, Duration::from_secs(50));
        t.join().unwrap();
        assert!(r.unwrap_err().contains("was stopped"));
        assert!(took < Duration::from_secs(20), "{took:?}");
        assert!(job.stopped());
    }

    #[test]
    fn a_child_stopped_before_it_started_is_never_left_running() {
        let job = Job::default();
        job.stop();
        let (r, took) = fake(SLEEP, &job, Duration::from_secs(50));
        assert!(r.is_err());
        assert!(took < Duration::from_secs(20), "{took:?}");
    }

    #[test]
    fn a_child_that_ends_gives_its_output_and_one_that_is_not_there_says_so() {
        let exe = std::env::current_exe().unwrap();
        // Not the fake: the variable is unset in a child that is told to run nothing.
        let r = run_for(&exe, &["--list"], &Job::default(), Duration::from_secs(50)).unwrap();
        assert!(r.contains("tests"), "{r}");
        let e = run(Path::new("no-such-ssoxy-here"), &[], &Job::default()).unwrap_err();
        assert!(e.contains("could not run"), "{e}");
    }
}
