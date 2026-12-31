//! What ssoxy can see of the computer the browser runs on, for a page read that got no answer in
//! time and for `status` (ADR 0107). The native messaging host measures it: the browser started
//! the host, so it runs in the browser's own session. A field stays `None` where nothing was
//! measured, which is every one but the processors' and the page loads' outside Windows.

use serde::{Deserialize, Serialize};

/// Input idle this long is worth saying.
const IDLE_S: u64 = 5 * 60;
/// Processors this busy are worth saying.
const BUSY_PERCENT: u8 = 90;

/// The computer the browser runs on, as ssoxy saw it: only what it could measure.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(default)]
pub struct Computer {
    /// Whether the user's session is locked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
    /// Whether the display is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_off: Option<bool>,
    /// Seconds since the last keyboard or mouse input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_s: Option<u64>,
    /// How busy the processors were, 0 to 100: while the read waited, or just now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<u8>,
    /// Page loads ssoxy has under way in the browser, for every ssoxy process.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_loads: Option<usize>,
}

impl Computer {
    /// Whether nobody is looking at the computer: the session is locked or the display off.
    pub fn away(&self) -> bool {
        self.locked == Some(true) || self.display_off == Some(true)
    }

    /// Whether the processors were busy enough to slow a tab.
    pub fn busy(&self) -> bool {
        self.cpu_percent.is_some_and(|cpu| cpu >= BUSY_PERCENT)
    }

    /// What stands out, as a phrase; `None` when nothing does.
    pub fn notable(&self) -> Option<String> {
        let mut said = Vec::new();
        if self.locked == Some(true) {
            said.push("the session is locked".to_owned());
        }
        if self.display_off == Some(true) {
            said.push("the display is off".to_owned());
        }
        if let Some(idle) = self.idle_s.filter(|&s| s >= IDLE_S) {
            said.push(format!("no keyboard or mouse input for {} min", idle / 60));
        }
        if let Some(cpu) = self.cpu_percent.filter(|_| self.busy()) {
            said.push(format!("the CPU {cpu}% busy"));
        }
        if let Some(loads) = self.page_loads.filter(|&n| n > 1) {
            said.push(format!("{loads} page loads under way"));
        }
        (!said.is_empty()).then(|| said.join(", "))
    }
}

/// Processor time since boot, in the OS's own units: two of them give the busy share between.
#[derive(Clone, Copy)]
pub(crate) struct Times {
    idle: u64,
    total: u64,
}

/// The percent of the time between `a` and `b` that the processors were not idle.
fn busy_between(a: Times, b: Times) -> Option<u8> {
    let total = b.total.checked_sub(a.total).filter(|&t| t > 0)?;
    let busy = total.saturating_sub(b.idle.checked_sub(a.idle)?);
    u8::try_from(busy * 100 / total).ok()
}

pub(crate) use os::{times, watch_display};

/// The computer now, with the processors' load since `since` and `page_loads` under way.
pub(crate) fn measure(since: Option<Times>, page_loads: usize) -> Computer {
    Computer {
        locked: os::locked(),
        display_off: os::display_off(),
        idle_s: os::idle_s(),
        cpu_percent: since.and_then(|a| busy_between(a, times()?)),
        page_loads: Some(page_loads),
    }
}

/// How far the last input's tick can be ahead of the tick count and still mean "just now":
/// `SendInput` brings a time of its own (`GetLastInputInfo`'s remarks).
#[cfg(any(windows, test))]
const AHEAD_MS: u32 = 60_000;

/// Milliseconds since the last input, both in `GetTickCount`'s 32 bits, which wrap every 49.7 days.
#[cfg(any(windows, test))]
fn idle_ms(now: u32, last: u32) -> u32 {
    match last.wrapping_sub(now) <= AHEAD_MS {
        true => 0,
        false => now.wrapping_sub(last),
    }
}

/// `/proc/stat`'s first line: the time in each state, of all processors together.
#[cfg(any(not(windows), test))]
fn proc_stat(text: &str) -> Option<Times> {
    // user nice system idle iowait irq softirq steal, then guest times already in user and nice.
    let fields: Vec<u64> = (text.lines().next()?.strip_prefix("cpu ")?)
        .split_whitespace()
        .take(8)
        .map_while(|f| f.parse().ok())
        .collect();
    Some(Times {
        idle: fields.get(3)? + fields.get(4)?,
        total: fields.iter().sum(),
    })
}

#[cfg(windows)]
mod os {
    use super::Times;
    use std::{
        ffi::c_void,
        ptr,
        sync::{
            Once,
            atomic::{AtomicU8, Ordering},
        },
    };
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            Power::{
                DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, POWERBROADCAST_SETTING,
                PowerSettingRegisterNotification,
            },
            RemoteDesktop::{
                WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSFreeMemory, WTSINFOEXW,
                WTSQuerySessionInformationW, WTSSessionInfoEx,
            },
            SystemInformation::GetTickCount,
            SystemServices::GUID_SESSION_DISPLAY_STATUS,
            Threading::GetSystemTimes,
        },
        UI::{
            Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
            WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_POWERSETTINGCHANGE},
        },
    };

    /// The display's state as Windows last said it (`MONITOR_DISPLAY_STATE`: 0 off, 1 on, 2
    /// dimmed), or [`UNSAID`].
    static DISPLAY: AtomicU8 = AtomicU8::new(UNSAID);
    const UNSAID: u8 = u8::MAX;

    /// What Windows calls with the display's state, at once and at each change.
    unsafe extern "system" fn changed(_: *const c_void, kind: u32, setting: *const c_void) -> u32 {
        if kind == PBT_POWERSETTINGCHANGE && !setting.is_null() {
            let setting = setting.cast::<POWERBROADCAST_SETTING>();
            // SAFETY: with this kind Windows passes a POWERBROADCAST_SETTING, whose data for this
            // setting is a DWORD.
            let state = unsafe {
                ((*setting).DataLength >= 4)
                    .then(|| (&raw const (*setting).Data).cast::<u32>().read_unaligned())
            };
            if let Some(state) = state {
                DISPLAY.store(u8::try_from(state).unwrap_or(UNSAID), Ordering::Relaxed);
            }
        }
        0
    }

    /// Asks Windows to say the display's state, for as long as this process runs. Windows calls
    /// back with the current one at once (`PowerSettingRegisterNotification`'s remarks).
    pub(crate) fn watch_display() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let to = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(changed),
                Context: ptr::null_mut(),
            }));
            let mut registration = ptr::null_mut();
            // SAFETY: the parameters and the callback live as long as the process. A failure
            // leaves the state unsaid, which is what is reported then.
            unsafe {
                PowerSettingRegisterNotification(
                    &GUID_SESSION_DISPLAY_STATUS,
                    DEVICE_NOTIFY_CALLBACK,
                    ptr::from_mut(to).cast(),
                    &mut registration,
                )
            };
        });
    }

    pub(super) fn display_off() -> Option<bool> {
        match DISPLAY.load(Ordering::Relaxed) {
            UNSAID => None,
            state => Some(state == 0),
        }
    }

    pub(super) fn locked() -> Option<bool> {
        let mut buffer = ptr::null_mut();
        let mut bytes = 0;
        // SAFETY: the out parameters are valid, and what comes back is freed below.
        let got = unsafe {
            WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                WTS_CURRENT_SESSION,
                WTSSessionInfoEx,
                &mut buffer,
                &mut bytes,
            )
        };
        if got == 0 {
            return None;
        }
        // SAFETY: the buffer is read only when it is as long as the structure, then freed.
        let info = unsafe {
            let info = (bytes as usize >= size_of::<WTSINFOEXW>())
                .then(|| buffer.cast::<WTSINFOEXW>().read_unaligned());
            WTSFreeMemory(buffer.cast());
            info.filter(|i| i.Level == 1)?
        };
        // SAFETY: level 1 is the one member of the union.
        match unsafe { info.Data.WTSInfoExLevel1.SessionFlags } {
            // WTS_SESSIONSTATE_LOCK and _UNLOCK, which Windows 7 had the other way round.
            0 => Some(true),
            1 => Some(false),
            _ => None,
        }
    }

    pub(super) fn idle_s() -> Option<u64> {
        let mut last = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: `cbSize` is set as the API requires.
        if unsafe { GetLastInputInfo(&mut last) } == 0 {
            return None;
        }
        // SAFETY: takes nothing.
        let now = unsafe { GetTickCount() };
        Some(u64::from(super::idle_ms(now, last.dwTime)) / 1000)
    }

    pub(crate) fn times() -> Option<Times> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut idle, mut kernel, mut user) = (zero, zero, zero);
        // SAFETY: the three out parameters are valid.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return None;
        }
        let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        // Kernel time includes idle time.
        Some(Times {
            idle: ticks(idle),
            total: ticks(kernel) + ticks(user),
        })
    }
}

#[cfg(not(windows))]
mod os {
    use super::Times;

    pub(crate) fn watch_display() {}

    pub(super) fn display_off() -> Option<bool> {
        None
    }

    pub(super) fn locked() -> Option<bool> {
        None
    }

    pub(super) fn idle_s() -> Option<u64> {
        None
    }

    /// Linux has `/proc/stat`; macOS has none, and says nothing.
    pub(crate) fn times() -> Option<Times> {
        super::proc_stat(&std::fs::read_to_string("/proc/stat").ok()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_was_measured_and_stands_out_is_said() {
        assert_eq!(Computer::default().notable(), None);
        let quiet = Computer {
            locked: Some(false),
            display_off: Some(false),
            idle_s: Some(IDLE_S - 1),
            cpu_percent: Some(BUSY_PERCENT - 1),
            page_loads: Some(1),
        };
        assert_eq!((quiet.notable(), quiet.away()), (None, false));
        let away = Computer {
            locked: Some(true),
            display_off: Some(true),
            idle_s: Some(12 * 60 + 30),
            cpu_percent: Some(97),
            page_loads: Some(9),
        };
        assert!(away.away() && away.busy());
        assert_eq!(
            away.notable().unwrap(),
            "the session is locked, the display is off, no keyboard or mouse input for 12 min, \
             the CPU 97% busy, 9 page loads under way"
        );
    }

    #[test]
    fn the_idle_time_counts_past_24_days_and_across_the_wrap() {
        const DAY: u32 = 24 * 60 * 60 * 1000;
        assert_eq!(idle_ms(1000, 1000), 0);
        assert_eq!(idle_ms(1000, 1005), 0, "an input ahead of the count");
        assert_eq!(idle_ms(30 * DAY, 0), 30 * DAY);
        assert_eq!(idle_ms(5, u32::MAX - 4), 10);
    }

    #[test]
    fn the_busy_share_is_of_the_time_that_passed() {
        let a = proc_stat("cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 1 2 3").unwrap();
        let b = proc_stat("cpu  180 0 190 720 110 0 0 0 0 0").unwrap();
        assert_eq!(busy_between(a, b), Some(85));
        assert_eq!(busy_between(a, a), None);
        assert!(proc_stat("intr 1 2").is_none());
    }

    /// What this computer says: every part that Windows can tell is told, and the display's state
    /// comes right after asking to watch it.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_tells_the_lock_the_display_the_idle_time_and_the_load() {
        watch_display();
        let since = times();
        for _ in 0..100 {
            if os::display_off().is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let seen = measure(since, 1);
        eprintln!("{seen:?}");
        assert!(
            seen.idle_s.is_some() && seen.cpu_percent.is_some(),
            "{seen:?}"
        );
        // A CI runner's session has no console to have a display or a lock state of.
        if std::env::var_os("CI").is_none() {
            assert!(
                seen.locked.is_some() && seen.display_off.is_some(),
                "{seen:?}"
            );
        }
    }
}
