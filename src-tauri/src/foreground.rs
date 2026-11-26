use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use awaaz_core_types::settings::{AppSettings, normalize_process_name};
use awaaz_core_types::target::{MonitorGeometry, Point};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindow, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
};

use crate::settings_store::is_process_blocked;

const MAX_WINDOW_TITLE_CHARS: usize = 256;
const MAX_PROCESS_PATH_CHARS: usize = 32767;

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ForegroundWindow {
    pub hwnd: HWND,
    pub process_id: u32,
    pub process_name: String,
    pub window_title: String,
}

#[derive(Clone, Debug)]
pub(crate) struct WindowIdentity {
    hwnd: isize,
    monitor: isize,
    process_id: u32,
    process_name: String,
}

impl WindowIdentity {
    pub fn capture(window: &ForegroundWindow, monitor: HMONITOR) -> Self {
        Self {
            hwnd: window.hwnd.0 as isize,
            monitor: monitor.0 as isize,
            process_id: window.process_id,
            process_name: window.process_name.clone(),
        }
    }

    pub fn matches(&self, window: &ForegroundWindow, monitor: HMONITOR) -> bool {
        self.hwnd == window.hwnd.0 as isize
            && self.monitor == monitor.0 as isize
            && self.process_id == window.process_id
            && self.process_name == window.process_name
    }
}

impl ForegroundWindow {
    pub fn ensure_allowed(&self, settings: &AppSettings) -> Result<(), String> {
        let own_process = std::env::current_exe()
            .map_err(|_| "Awaaz Cursor could not verify its own process.".to_owned())?;
        let own_name = own_process
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| "Awaaz Cursor could not verify its own process.".to_owned())?;
        if self.process_id == std::process::id()
            || is_process_blocked(own_name, settings)
            || is_process_blocked(&self.process_name, settings)
        {
            return Err("Awaaz Cursor cannot capture a private or protected screen.".to_owned());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MonitorSnapshot {
    pub hmonitor: HMONITOR,
    pub cursor: Point,
    pub geometry: MonitorGeometry,
}

pub(crate) struct CaptureGuard {
    foreground: ForegroundWindow,
    monitor: HMONITOR,
}

impl CaptureGuard {
    pub fn new(
        settings: &AppSettings,
    ) -> Result<(Self, ForegroundWindow, MonitorSnapshot), String> {
        let foreground = inspect_foreground()?;
        foreground.ensure_allowed(settings)?;
        let monitor = monitor_under_cursor()?;
        Ok((
            Self {
                foreground: foreground.clone(),
                monitor: monitor.hmonitor,
            },
            foreground,
            monitor,
        ))
    }

    pub fn verify(&self, settings: &AppSettings) -> Result<(), String> {
        let current = inspect_foreground()?;
        current.ensure_allowed(settings)?;
        if current.hwnd != self.foreground.hwnd
            || current.process_id != self.foreground.process_id
            || current.process_name != self.foreground.process_name
        {
            return Err("The foreground app changed during capture.".to_owned());
        }
        let current_monitor = monitor_under_cursor()?;
        if current_monitor.hmonitor != self.monitor {
            return Err("The active monitor changed during capture.".to_owned());
        }
        Ok(())
    }
}

fn process_name(process_id: u32) -> Result<String, String> {
    let handle = OwnedHandle(
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) }
            .map_err(|_| "The foreground process could not be identified.".to_owned())?,
    );
    let mut path = vec![0u16; MAX_PROCESS_PATH_CHARS];
    let mut length = path.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(path.as_mut_ptr()),
            &mut length,
        )
    }
    .map_err(|_| "The foreground process could not be identified.".to_owned())?;
    if length == 0 || length as usize > path.len() {
        return Err("The foreground process path is invalid.".to_owned());
    }
    let path = PathBuf::from(OsString::from_wide(&path[..length as usize]));
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| normalize_process_name(name).ok())
        .ok_or_else(|| "The foreground process name is invalid.".to_owned())
}

fn window_title(hwnd: HWND) -> Result<String, String> {
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    if length < 0 || length as usize > MAX_WINDOW_TITLE_CHARS {
        return Err("The foreground window title is invalid.".to_owned());
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let copied = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    if copied < 0 || copied as usize > length as usize {
        return Err("The foreground window title could not be read.".to_owned());
    }
    String::from_utf16(&buffer[..copied as usize])
        .map_err(|_| "The foreground window title is invalid.".to_owned())
}

pub(crate) fn inspect_foreground() -> Result<ForegroundWindow, String> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() || !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return Err("There is no active window to guide you on.".to_owned());
    }
    let mut process_id = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process_id)) };
    if process_id == 0 {
        return Err("The foreground process could not be identified.".to_owned());
    }
    Ok(ForegroundWindow {
        hwnd,
        process_id,
        process_name: process_name(process_id)?,
        window_title: window_title(hwnd)?,
    })
}

pub(crate) fn monitor_under_cursor() -> Result<MonitorSnapshot, String> {
    let mut point = windows::Win32::Foundation::POINT::default();
    unsafe { GetCursorPos(&mut point) }
        .map_err(|_| "The cursor position could not be read.".to_owned())?;
    let hmonitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    if hmonitor.is_invalid() {
        return Err("The monitor under the cursor could not be identified.".to_owned());
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(hmonitor, &mut info) }.as_bool() {
        return Err("The monitor geometry could not be read.".to_owned());
    }
    monitor_geometry(info.rcMonitor)?;
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
        .map_err(|_| "The monitor scaling could not be read.".to_owned())?;
    if dpi_x != dpi_y || !(48..=768).contains(&dpi_x) {
        return Err("This monitor uses unsupported scaling.".to_owned());
    }
    let geometry = MonitorGeometry {
        left: info.rcMonitor.left,
        top: info.rcMonitor.top,
        width: (info.rcMonitor.right as i64 - info.rcMonitor.left as i64)
            .try_into()
            .map_err(|_| "The monitor width is invalid.".to_owned())?,
        height: (info.rcMonitor.bottom as i64 - info.rcMonitor.top as i64)
            .try_into()
            .map_err(|_| "The monitor height is invalid.".to_owned())?,
        scale: dpi_x as f64 / 96.0,
    };
    geometry
        .validate()
        .map_err(|_| "The monitor geometry is invalid.".to_owned())?;
    Ok(MonitorSnapshot {
        hmonitor,
        cursor: Point {
            x: point.x,
            y: point.y,
        },
        geometry,
    })
}

fn monitor_geometry(rect: RECT) -> Result<(), String> {
    let width = rect.right as i64 - rect.left as i64;
    let height = rect.bottom as i64 - rect.top as i64;
    if width <= 0
        || height <= 0
        || width > i32::MAX as i64
        || height > i32::MAX as i64
        || width as u64 * height as u64 > 40_000_000
    {
        return Err("The monitor resolution is outside the safe capture limit.".to_owned());
    }
    Ok(())
}

pub(crate) fn exclude_from_capture(hwnd: HWND) -> Result<(), String> {
    unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }
        .map_err(|_| "The Awaaz Cursor overlay could not be hidden from captures.".to_owned())
}
