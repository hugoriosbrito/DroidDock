use crate::native_mirror::{FloatGeometry, MirrorBounds};
use std::process::Child;
use std::time::Duration;
use tauri::WebviewWindow;

#[cfg(target_os = "windows")]
pub(crate) use win32::*;

#[cfg(not(target_os = "windows"))]
pub(crate) use elsewhere::*;

#[cfg(target_os = "windows")]
mod win32 {
    use super::*;
    use std::os::windows::io::{AsHandle, AsRawHandle, OwnedHandle};
    use std::ptr::null_mut;
    use std::thread;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
    use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const WINDOW_POLL: Duration = Duration::from_millis(60);

    pub(crate) struct ProcessExit(OwnedHandle);

    impl ProcessExit {
        pub(crate) fn of(child: &Child) -> std::io::Result<Self> {
            child.as_handle().try_clone_to_owned().map(Self)
        }

        pub(crate) fn wait(&self) {
            unsafe { WaitForSingleObject(self.0.as_raw_handle(), INFINITE) };
        }
    }

    struct Search {
        pid: u32,
        hwnd: HWND,
    }

    unsafe extern "system" fn find_by_pid(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam as *mut Search) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == search.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            search.hwnd = hwnd;
            return 0;
        }
        1
    }

    fn find(pid: u32) -> HWND {
        let mut search = Search { pid, hwnd: null_mut() };
        unsafe { EnumWindows(Some(find_by_pid), &mut search as *mut Search as LPARAM) };
        search.hwnd
    }

    pub(crate) fn wait_for_window(child: &mut Child, budget: Duration) -> Result<isize, String> {
        let deadline = Instant::now() + budget;
        loop {
            let hwnd = find(child.id());
            if !hwnd.is_null() {
                return Ok(hwnd as isize);
            }
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("O scrcpy encerrou antes de abrir a janela ({status}). Veja os logs."));
            }
            if Instant::now() >= deadline {
                return Err("O scrcpy não criou uma janela a tempo. Veja os logs.".to_owned());
            }
            thread::sleep(WINDOW_POLL);
        }
    }

    fn round_corners(hwnd: HWND, bounds: &MirrorBounds) {
        let radius = (bounds.width.min(bounds.height) / 13).clamp(18, 32);
        unsafe {
            let region = CreateRoundRectRgn(
                0,
                0,
                bounds.width.max(1) + 1,
                bounds.height.max(1) + 1,
                radius,
                radius,
            );
            SetWindowRgn(hwnd, region, 1);
        }
    }

    pub(crate) fn embed(window: &WebviewWindow, hwnd: isize, bounds: &MirrorBounds) -> Result<(), String> {
        let parent = window
            .hwnd()
            .map_err(|e| format!("Não foi possível obter a janela do DroidDock ({e})."))?
            .0;
        let child = hwnd as HWND;
        unsafe {
            let style = GetWindowLongPtrW(child, GWL_STYLE);
            let docked = (style & !((WS_POPUP | WS_CAPTION | WS_THICKFRAME) as isize)) | (WS_CHILD | WS_VISIBLE) as isize;
            SetWindowLongPtrW(child, GWL_STYLE, docked);
            SetParent(child, parent);
        }
        resize(hwnd, bounds);
        Ok(())
    }

    pub(crate) fn resize(hwnd: isize, bounds: &MirrorBounds) {
        if hwnd == 0 {
            return;
        }
        let hwnd = hwnd as HWND;
        unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOP,
                bounds.x,
                bounds.y,
                bounds.width.max(1),
                bounds.height.max(1),
                SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            );
        }
        round_corners(hwnd, bounds);
    }

    pub(crate) fn set_visible(hwnd: isize, visible: bool) {
        if hwnd != 0 {
            unsafe { ShowWindow(hwnd as HWND, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
        }
    }

    pub(crate) fn release(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        let hwnd = hwnd as HWND;
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let floating = (style & !(WS_CHILD as isize)) | (WS_POPUP | WS_CAPTION | WS_THICKFRAME) as isize;
            SetWindowLongPtrW(hwnd, GWL_STYLE, floating);
            SetParent(hwnd, null_mut());
        }
    }

    pub(crate) fn move_float(hwnd: isize, geometry: &FloatGeometry) -> bool {
        if hwnd == 0 {
            return false;
        }
        unsafe {
            SetWindowPos(
                hwnd as HWND,
                HWND_TOPMOST,
                geometry.x,
                geometry.y,
                geometry.width.max(80),
                geometry.height.max(80),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            ) != 0
        }
    }

    pub(crate) fn set_opacity(hwnd: isize, percent: u32) -> bool {
        if hwnd == 0 {
            return false;
        }
        let hwnd = hwnd as HWND;
        let alpha = (percent.clamp(35, 100) * 255 / 100) as u8;
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let layered = style & WS_EX_LAYERED as isize != 0;
            if alpha == u8::MAX && !layered {
                return true;
            }
            if !layered {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED as isize);
            }
            SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA) != 0
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod elsewhere {
    use super::*;

    pub(crate) struct ProcessExit;

    impl ProcessExit {
        pub(crate) fn of(_: &Child) -> std::io::Result<Self> {
            Err(std::io::ErrorKind::Unsupported.into())
        }

        pub(crate) fn wait(&self) {}
    }

    pub(crate) fn wait_for_window(_: &mut Child, _: Duration) -> Result<isize, String> {
        Err("O espelhamento embutido requer Windows.".to_owned())
    }

    pub(crate) fn embed(_: &WebviewWindow, _: isize, _: &MirrorBounds) -> Result<(), String> {
        Err("O espelhamento embutido requer Windows.".to_owned())
    }

    pub(crate) fn resize(_: isize, _: &MirrorBounds) {}
    pub(crate) fn set_visible(_: isize, _: bool) {}
    pub(crate) fn release(_: isize) {}

    pub(crate) fn move_float(_: isize, _: &FloatGeometry) -> bool {
        false
    }

    pub(crate) fn set_opacity(_: isize, _: u32) -> bool {
        false
    }
}
