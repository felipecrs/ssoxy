//! Windows: the registry key that points a browser at the host manifest, the browser that started
//! the host and the priority of its background tabs. The current user's SID, the pipe only this
//! user can open and the owner check a client makes are in `ssoxy-endpoint`.
pub use ssoxy_endpoint::{PipeSecurity, UserSid, check_owner};
use ssoxy_endpoint::{check, wide};
use std::{
    collections::HashMap,
    ffi::OsStr,
    io,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr,
    time::Duration,
};
use tokio::sync::watch;
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_ANY, RegDeleteKeyW,
            RegGetValueW, RegSetKeyValueW,
        },
        Threading::{
            GetCurrentProcessId, GetPriorityClass, GetProcessInformation, IDLE_PRIORITY_CLASS,
            NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, ProcessPowerThrottling,
            QueryFullProcessImageNameW, SetPriorityClass,
        },
    },
};

fn hive(machine: bool) -> HKEY {
    if machine {
        HKEY_LOCAL_MACHINE
    } else {
        HKEY_CURRENT_USER
    }
}

/// Sets the value `name` (the default value if `None`) of `HKCU\<subkey>`, or of `HKLM\<subkey>`
/// for the whole machine, creating the key if needed.
pub fn set_registry(
    machine: bool,
    subkey: &str,
    name: Option<&str>,
    value: impl AsRef<OsStr>,
) -> io::Result<()> {
    let value = wide(value);
    let name = name.map(wide);
    // SAFETY: the strings are NUL-terminated; the size is in bytes, terminator included.
    check(unsafe {
        RegSetKeyValueW(
            hive(machine),
            wide(subkey).as_ptr(),
            name.as_ref().map_or(ptr::null(), |n| n.as_ptr()),
            REG_SZ,
            value.as_ptr().cast(),
            (value.len() * 2) as u32,
        )
    })
}

/// Whether `HKCU\<subkey>`, or `HKLM\<subkey>` for the whole machine, has the value `name`.
pub fn registry_has(machine: bool, subkey: &str, name: &str) -> bool {
    // SAFETY: the strings are NUL-terminated; the call reads nothing back.
    let rc = unsafe {
        RegGetValueW(
            hive(machine),
            wide(subkey).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_ANY,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    rc == ERROR_SUCCESS
}

/// Deletes `subkey`, if it is there: whether it was.
pub fn delete_registry(machine: bool, subkey: &str) -> io::Result<bool> {
    // SAFETY: the key name is NUL-terminated.
    match unsafe { RegDeleteKeyW(hive(machine), wide(subkey).as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(false),
        rc => check(rc).map(|()| true),
    }
}

/// The browser that started this host: its process ID and executable. Windows starts a host through
/// `cmd.exe /d /s /c "<host>"` unless the NativeHostsExecutablesLaunchDirectly policy says to start
/// it directly (Chromium's `launch_context_win.cc`: the policy is off by default, and a host
/// started by Brave Origin 159 here was a child of that cmd.exe), so this climbs past a `cmd.exe`.
/// `None` when Windows won't say, such as for a process of another user.
pub fn launcher() -> Option<(u32, PathBuf)> {
    let parents = parents()?;
    // SAFETY: takes nothing.
    let mut pid = unsafe { GetCurrentProcessId() };
    // The host, the cmd.exe, the browser.
    for _ in 0..2 {
        pid = *parents.get(&pid)?;
        let exe = image(&open(pid, 0)?)?;
        if !exe.file_name()?.eq_ignore_ascii_case("cmd.exe") {
            return Some((pid, exe));
        }
    }
    None
}

/// The processes of the browser that runs `exe` as `browser` which [`Raised::raise`] put at the
/// normal priority class, by ID. Chromium runs the renderer of a background tab at the idle class
/// with EcoQoS (`Process::SetPriority` in its `base/process/process_win.cc`), so while every core is
/// busy it gets almost no CPU and a read of the tab times out (ADR 0100).
struct Raised {
    browser: u32,
    exe: PathBuf,
    processes: HashMap<u32, OwnedHandle>,
}

impl Raised {
    /// Raises the browser's children that Chromium holds in the background, those new since the
    /// last call too.
    fn raise(&mut self) {
        let children = parents().into_iter().flatten();
        for (pid, _) in children.filter(|&(_, parent)| parent == self.browser) {
            // Looked at each time: a tab shown and hidden again is back at the idle class.
            // Chromium's processes run its own executable. A child that runs another one is an app
            // it started, an orphan whose parent's ID it now has, or what a shell that started the
            // host runs.
            if let Some(process) = open(pid, PROCESS_SET_INFORMATION)
                && image(&process)
                    .is_some_and(|exe| exe.as_os_str().eq_ignore_ascii_case(&self.exe))
                && background_class(&process) == Some(IDLE_PRIORITY_CLASS)
                && set_class(&process, NORMAL_PRIORITY_CLASS)
            {
                self.processes.insert(pid, process);
            }
        }
    }

    /// Puts back what [`Raised::raise`] took, except where Chromium has set the process since: with
    /// its default features it takes EcoQoS off a tab it shows, and that one stays as it is.
    fn lower(&mut self) {
        for (_, process) in self.processes.drain() {
            give_back(&process, || ());
        }
    }
}

/// Puts `process` back at the idle class, if it is still as [`Raised::raise`] left it. `between`
/// runs between that look and the change: where a test shows the tab.
fn give_back(process: &OwnedHandle, between: impl FnOnce()) {
    if background_class(process) != Some(NORMAL_PRIORITY_CLASS) {
        return;
    }
    between();
    set_class(process, IDLE_PRIORITY_CLASS);
    // Chromium may have shown the tab since the look. It takes EcoQoS off before it sets the class,
    // so this second look sees that, or else Chromium's class comes after ours.
    if background_class(process).is_none() {
        set_class(process, NORMAL_PRIORITY_CLASS);
    }
}

impl Drop for Raised {
    fn drop(&mut self) {
        self.lower();
    }
}

/// Keeps the background processes of the browser `browser` raised while `pages` counts a page
/// request under way, and puts them back when it counts none, or when this is dropped. With no
/// browser to look at, it waits for ever.
pub async fn raise_while(mut pages: watch::Receiver<usize>, browser: Option<(u32, PathBuf)>) {
    let Some((browser, exe)) = browser else {
        return std::future::pending().await;
    };
    let mut raised = Raised {
        browser,
        exe,
        processes: HashMap::new(),
    };
    loop {
        if *pages.borrow_and_update() == 0 {
            raised.lower();
            if pages.changed().await.is_err() {
                return;
            }
            continue;
        }
        raised.raise();
        // A load starts renderers of its own, which Chromium puts in the background at once.
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            changed = pages.changed() => if changed.is_err() {
                return;
            }
        }
    }
}

/// The priority class of `process` when it has EcoQoS on, which Chromium, with its default
/// features, sets on a process it holds in the background (Windows 11 22H2 and later) and on no
/// other.
fn background_class(process: &OwnedHandle) -> Option<u32> {
    let mut state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: 0,
        StateMask: 0,
    };
    // SAFETY: the buffer is the structure the class asks for, and its size is given.
    let read = unsafe {
        GetProcessInformation(
            process.as_raw_handle(),
            ProcessPowerThrottling,
            (&raw mut state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };
    let eco = state.ControlMask & state.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0;
    // SAFETY: the handle is open while `process` is.
    (read != 0 && eco).then(|| unsafe { GetPriorityClass(process.as_raw_handle()) })
}

fn set_class(process: &OwnedHandle, class: u32) -> bool {
    // SAFETY: the handle is open while `process` is.
    unsafe { SetPriorityClass(process.as_raw_handle(), class) != 0 }
}

/// A handle on process `pid` with `access` besides the right to ask about it.
fn open(pid: u32, access: u32) -> Option<OwnedHandle> {
    // SAFETY: a handle Windows returns is this process's to close, which `OwnedHandle` does.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | access, 0, pid);
        (!handle.is_null()).then(|| OwnedHandle::from_raw_handle(handle))
    }
}

/// Each process's parent, by ID, as of now.
fn parents() -> Option<std::collections::HashMap<u32, u32>> {
    // SAFETY: the snapshot handle is closed after the walk, and the entry's `dwSize` is set as the
    // API requires.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut parents = std::collections::HashMap::new();
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        Some(parents)
    }
}

/// The executable `process` runs, if Windows says.
fn image(process: &OwnedHandle) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: the handle is open, and the call is given the buffer's length.
    let done = unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, buf.as_mut_ptr(), &mut len)
    };
    (done != 0).then(|| std::ffi::OsString::from_wide(&buf[..len as usize]).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessInformation};

    /// A child of this process, as a browser's renderer is of the browser.
    struct Renderer(Child, OwnedHandle);

    impl Renderer {
        /// One at the idle class, with EcoQoS when `eco`: with it, as Chromium leaves a tab in the
        /// background.
        fn idle(eco: bool) -> Self {
            Self::of(&["cmd", "/d", "/c", "pause"], eco)
        }

        fn of(command: &[&str], eco: bool) -> Self {
            let child = Command::new(command[0])
                .args(&command[1..])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let process = open(child.id(), PROCESS_SET_INFORMATION).unwrap();
            assert!(set_class(&process, IDLE_PRIORITY_CLASS));
            let renderer = Self(child, process);
            renderer.eco(eco);
            renderer
        }

        fn eco(&self, on: bool) {
            let speed = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
            let state = PROCESS_POWER_THROTTLING_STATE {
                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: if on { speed } else { 0 },
                StateMask: if on { speed } else { 0 },
            };
            // SAFETY: the structure is the one the class takes, and its size is given.
            let set = unsafe {
                SetProcessInformation(
                    self.1.as_raw_handle(),
                    ProcessPowerThrottling,
                    (&raw const state).cast(),
                    size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
                )
            };
            assert_ne!(set, 0, "{}", io::Error::last_os_error());
        }

        fn class(&self) -> u32 {
            // SAFETY: the handle is open while `self` is.
            unsafe { GetPriorityClass(self.1.as_raw_handle()) }
        }

        async fn until(&self, class: u32) {
            for _ in 0..200 {
                if self.class() == class {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("still at class {:#x}, not {class:#x}", self.class());
        }
    }

    impl Drop for Renderer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Whether Windows says which processes have EcoQoS, as [`background_class`] needs: from
    /// Windows 11 22H2 on. Before it the host raises nothing, and these tests have nothing to see.
    fn windows_tells_eco() -> bool {
        let mut state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: 0,
            StateMask: 0,
        };
        // SAFETY: the buffer is the structure the class asks for, and its size is given.
        let told = unsafe {
            GetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                (&raw mut state).cast(),
                size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            )
        } != 0;
        if !told {
            eprintln!("skipping: Windows 11 22H2 and later tell which processes have EcoQoS");
        }
        told
    }

    #[test]
    fn a_tab_shown_while_it_is_given_back_stays_at_the_normal_class() {
        if !windows_tells_eco() {
            return;
        }
        let tab = Renderer::idle(true);
        assert!(set_class(&tab.1, NORMAL_PRIORITY_CLASS));
        // As Chromium shows it: EcoQoS off, then the class.
        give_back(&tab.1, || {
            tab.eco(false);
            assert!(set_class(&tab.1, NORMAL_PRIORITY_CLASS));
        });
        assert_eq!(tab.class(), NORMAL_PRIORITY_CLASS);
    }

    #[tokio::test]
    async fn background_renderers_are_raised_while_a_page_is_read_and_then_given_back() {
        if !windows_tells_eco() {
            return;
        }
        let (hidden, shown) = (Renderer::idle(true), Renderer::idle(true));
        // Idle for a reason of its own, not Chromium's background.
        let other = Renderer::idle(false);
        // Another program the browser started.
        let app = Renderer::of(&["findstr", "x"], true);
        let pages = watch::Sender::new(0);
        // `cmd` stands for the browser's executable.
        let browser = (std::process::id(), image(&hidden.1).unwrap());
        let task = tokio::spawn(raise_while(pages.subscribe(), Some(browser)));
        pages.send_replace(1);
        hidden.until(NORMAL_PRIORITY_CLASS).await;
        shown.until(NORMAL_PRIORITY_CLASS).await;
        assert_eq!(other.class(), IDLE_PRIORITY_CLASS);
        assert_eq!(app.class(), IDLE_PRIORITY_CLASS);
        // Chromium shows a tab: it takes EcoQoS off, and the class is its own from then.
        shown.eco(false);
        pages.send_replace(0);
        hidden.until(IDLE_PRIORITY_CLASS).await;
        assert_eq!(shown.class(), NORMAL_PRIORITY_CLASS);
        // A host that exits mid-read gives the priority back too.
        pages.send_replace(1);
        hidden.until(NORMAL_PRIORITY_CLASS).await;
        task.abort();
        let _ = task.await;
        assert_eq!(hidden.class(), IDLE_PRIORITY_CLASS);
    }
}
