//! The Windows window: a layered popup (`UpdateLayeredWindow` takes premultiplied BGRA and gives the
//! card its per-pixel transparency), topmost, a tool window (no taskbar button), shown without
//! activation so it never takes the focus from what the user is typing in. A click on it does focus
//! it, and then Esc closes it.
use super::{Env, Input, Surface, TITLE, Waker};
use crate::Frame;
use std::{cell::RefCell, io, ptr, time::Duration};

/// `WM_MOUSELEAVE`, which `windows-sys` does not define.
const WM_MOUSELEAVE_ID: u32 = 0x02A3;
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
            HBITMAP, HDC, ReleaseDC, SelectObject,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
            RemoteDesktop::ProcessIdToSessionId,
            Threading::GetCurrentProcessId,
        },
        UI::{
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
                SetProcessDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE},
            WindowsAndMessaging::{
                ASFW_ANY, AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW,
                DispatchMessageW, HWND_TOPMOST, IDC_ARROW, IDC_HAND, LoadCursorW, MSG,
                MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostMessageW, QS_ALLINPUT,
                RegisterClassW, SM_CXSCREEN, SPI_GETCLIENTAREAANIMATION, SPI_GETWORKAREA, SW_HIDE,
                SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetCursor, SetWindowPos,
                ShowWindow, SystemParametersInfoW, TranslateMessage, ULW_ALPHA,
                UpdateLayeredWindow, WM_APP, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
                WM_MOUSEMOVE, WM_SETCURSOR, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    w,
};

thread_local! {
    static INPUT: RefCell<Vec<Input>> = const { RefCell::new(Vec::new()) };
    /// Whether the pointer is over something clickable, for the cursor, and the scale the window's
    /// mouse coordinates are divided by.
    static STATE: RefCell<(bool, f32)> = const { RefCell::new((false, 1.0)) };
}

fn push(i: Input) {
    INPUT.with(|q| q.borrow_mut().push(i));
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: Windows calls this with a live window and the message's own parameters.
    unsafe {
        match msg {
            WM_MOUSEMOVE => {
                let (x, y) = (
                    (lparam & 0xffff) as i16 as f32,
                    ((lparam >> 16) & 0xffff) as i16 as f32,
                );
                let scale = STATE.with(|s| s.borrow().1);
                push(Input::Moved(Some((x / scale, y / scale))));
                // Ask for a WM_MOUSELEAVE, so the hover ends when the pointer leaves.
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
                0
            }
            x if x == WM_MOUSELEAVE_ID => {
                push(Input::Moved(None));
                0
            }
            WM_LBUTTONDOWN => {
                // This process has the user's input, and so the right to bring a window forward. The
                // click may open a browser (ssoxy does that, not the overlay): let it come to the
                // front instead of opening behind the window the user was in. Unverified on a desktop.
                AllowSetForegroundWindow(ASFW_ANY);
                push(Input::Button(true));
                0
            }
            WM_LBUTTONUP => {
                push(Input::Button(false));
                0
            }
            WM_KEYDOWN if wparam == VK_ESCAPE as usize => {
                push(Input::Escape);
                0
            }
            WM_SETCURSOR => {
                let hand = STATE.with(|s| s.borrow().0);
                SetCursor(LoadCursorW(
                    ptr::null_mut(),
                    if hand { IDC_HAND } else { IDC_ARROW },
                ));
                1
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

pub fn display_available() -> bool {
    let mut session = 0;
    // SAFETY: `session` outlives the call that writes it. Session 0 is where services run: no one
    // sees a window there.
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) != 0 && session != 0 }
}

pub struct Window {
    hwnd: HWND,
    mem: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    size: (u32, u32),
    shown: bool,
    env: (Env, std::time::Instant),
}

impl Window {
    pub fn new() -> io::Result<Self> {
        // SAFETY: plain window-system calls with valid arguments; the class name and title are static.
        unsafe {
            // Sharp on a scaled display, and a size we can compute: the window is in physical pixels.
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let hinstance = GetModuleHandleW(ptr::null());
            let class = w!("ssoxy-overlay");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: ptr::null_mut(),
                hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: class,
            };
            RegisterClassW(&wc);
            let title: Vec<u16> = TITLE.encode_utf16().chain([0]).collect();
            // Topmost and a tool window (no taskbar button, no Alt-Tab entry). Not WS_EX_NOACTIVATE: a
            // click on the card then focuses it, and Esc works from there. It never takes the focus by itself.
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class,
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                ptr::null_mut(),
                ptr::null_mut(),
                hinstance,
                ptr::null(),
            );
            if hwnd.is_null() {
                return Err(io::Error::last_os_error());
            }
            let screen = GetDC(ptr::null_mut());
            let mem = CreateCompatibleDC(screen);
            ReleaseDC(ptr::null_mut(), screen);
            let env = (read_env(hwnd), std::time::Instant::now());
            STATE.with(|s| s.borrow_mut().1 = env.0.scale);
            Ok(Self {
                hwnd,
                mem,
                bitmap: ptr::null_mut(),
                bits: ptr::null_mut(),
                size: (0, 0),
                shown: false,
                env,
            })
        }
    }

    /// A bitmap of `w` x `h` the window's pixels are written into.
    fn resize(&mut self, w: u32, h: u32) -> io::Result<()> {
        if self.size == (w, h) && !self.bitmap.is_null() {
            return Ok(());
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [windows_sys::Win32::Graphics::Gdi::RGBQUAD {
                rgbBlue: 0,
                rgbGreen: 0,
                rgbRed: 0,
                rgbReserved: 0,
            }],
        };
        let mut bits = ptr::null_mut();
        // SAFETY: `info` describes a top-down 32-bit bitmap; Windows allocates the pixels.
        unsafe {
            let bitmap = CreateDIBSection(
                self.mem,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                ptr::null_mut(),
                0,
            );
            if bitmap.is_null() {
                return Err(io::Error::last_os_error());
            }
            SelectObject(self.mem, bitmap);
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            self.bitmap = bitmap;
        }
        self.bits = bits.cast();
        self.size = (w, h);
        Ok(())
    }
}

fn read_env(hwnd: HWND) -> Env {
    // SAFETY: plain queries with valid out parameters.
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let mut light: u32 = 1;
        let mut len = 4u32;
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            (&raw mut light).cast(),
            &mut len,
        );
        // SPI_GETCLIENTAREAANIMATION is false when the user turned animations off.
        let mut animations: i32 = 1;
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&raw mut animations).cast(),
            0,
        );
        Env {
            scale: if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 },
            dark: light == 0,
            reduce_motion: animations == 0,
        }
    }
}

impl Surface for Window {
    fn env(&mut self) -> Env {
        if self.env.1.elapsed() > Duration::from_secs(5) {
            self.env = (read_env(self.hwnd), std::time::Instant::now());
            STATE.with(|s| s.borrow_mut().1 = self.env.0.scale);
        }
        self.env.0
    }

    fn waker(&self) -> Waker {
        let hwnd = self.hwnd as usize;
        // PostMessage is safe to call from any thread: it only queues a message.
        Box::new(move || unsafe {
            PostMessageW(hwnd as HWND, WM_APP, 0, 0);
        })
    }

    fn wait(&mut self, timeout: Duration) -> io::Result<Vec<Input>> {
        // SAFETY: the message loop of the thread that made the window.
        unsafe {
            MsgWaitForMultipleObjects(
                0,
                ptr::null(),
                0,
                timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32,
                QS_ALLINPUT,
            );
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(INPUT.with(|q| std::mem::take(&mut *q.borrow_mut())))
    }

    fn present(&mut self, frame: &Frame) -> io::Result<()> {
        if frame.width <= 1 && frame.height <= 1 {
            if self.shown {
                // SAFETY: the window is ours.
                unsafe { ShowWindow(self.hwnd, SW_HIDE) };
                self.shown = false;
            }
            return Ok(());
        }
        STATE.with(|s| s.borrow_mut().0 = frame.pointing);
        if self.resize(frame.width, frame.height).is_err() {
            return Ok(());
        }
        // SAFETY: `bits` is the bitmap's pixels, `width * height` long; the window and DCs are ours.
        unsafe {
            let dst =
                std::slice::from_raw_parts_mut(self.bits, (frame.width * frame.height) as usize);
            for (d, p) in dst.iter_mut().zip(&frame.pixels) {
                // RGBA premultiplied to BGRA premultiplied, which is what UpdateLayeredWindow reads.
                *d = u32::from(p[3]) << 24
                    | u32::from(p[0]) << 16
                    | u32::from(p[1]) << 8
                    | u32::from(p[2]);
            }
            // The bottom right corner of the work area (the screen without the taskbar). The
            // card's own margin is the space around it.
            let mut work: RECT = std::mem::zeroed();
            if SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut work).cast(), 0) == 0 {
                work = RECT {
                    left: 0,
                    top: 0,
                    right: windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
                        SM_CXSCREEN,
                    ),
                    bottom: 768,
                };
            }
            let at = POINT {
                x: work.right - frame.width as i32,
                y: work.bottom - frame.height as i32,
            };
            let size = SIZE {
                cx: frame.width as i32,
                cy: frame.height as i32,
            };
            let from = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let screen = GetDC(ptr::null_mut());
            UpdateLayeredWindow(
                self.hwnd, screen, &at, &size, self.mem, &from, 0, &blend, ULW_ALPHA,
            );
            ReleaseDC(ptr::null_mut(), screen);
            if !self.shown {
                // Without activation: the user keeps the focus.
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
                self.shown = true;
            }
        }
        Ok(())
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: both are ours and not used again.
        unsafe {
            DeleteDC(self.mem);
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
        }
    }
}
