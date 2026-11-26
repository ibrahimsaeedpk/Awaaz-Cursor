use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awaaz_core_types::target::{MonitorGeometry, Rect};
use tauri::{AppHandle, Emitter, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, IsWindowVisible, SW_HIDE, SW_SHOWNOACTIVATE, SetWindowLongPtrW,
    ShowWindow, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};
use windows::core::BOOL;

use crate::foreground::exclude_from_capture;
use crate::session_model::{OverlayState, SessionPhase, SessionSnapshot};

const MAX_MONITORS: usize = 16;
const TERMINAL_OVERLAY_MS: u64 = 4_000;

struct OverlayWindow {
    label: String,
    monitor: MonitorGeometry,
    window: WebviewWindow,
}

pub(crate) struct OverlayDisplay {
    pub monitor: MonitorGeometry,
    pub cursor: (i32, i32),
    pub target: Option<Rect>,
    pub dim: bool,
    pub caption_size: u8,
}

pub(crate) struct OverlayManager {
    windows: Arc<Mutex<Vec<OverlayWindow>>>,
    generation: Arc<AtomicU64>,
}

impl OverlayManager {
    pub fn new(app: &AppHandle) -> Result<Self, String> {
        let monitors = enumerate_monitors()?;
        let mut windows = Vec::with_capacity(monitors.len());
        for (index, monitor) in monitors.into_iter().enumerate() {
            let label = format!("overlay-{index}");
            let window =
                WebviewWindowBuilder::new(app, &label, WebviewUrl::App("overlay.html".into()))
                    .title("Awaaz Cursor Guide")
                    .position(
                        monitor.left as f64 / monitor.scale,
                        monitor.top as f64 / monitor.scale,
                    )
                    .inner_size(
                        monitor.width as f64 / monitor.scale,
                        monitor.height as f64 / monitor.scale,
                    )
                    .decorations(false)
                    .resizable(false)
                    .transparent(true)
                    .always_on_top(true)
                    .skip_taskbar(true)
                    .focused(false)
                    .visible(false)
                    .build()
                    .map_err(|_| "A guide overlay could not be created.".to_owned())?;
            configure_overlay_window(&window)?;
            windows.push(OverlayWindow {
                label,
                monitor,
                window,
            });
        }
        Ok(Self {
            windows: Arc::new(Mutex::new(windows)),
            generation: Arc::new(AtomicU64::new(0)),
        })
    }

    pub fn show(
        &self,
        app: &AppHandle,
        snapshot: &SessionSnapshot,
        display: OverlayDisplay,
    ) -> Result<(), String> {
        let state = OverlayState::new(
            snapshot,
            display.monitor,
            display.cursor,
            display.target,
            display.dim,
            display.caption_size,
        );
        let generation = self.generation.fetch_add(1, Ordering::Release);
        let windows = self
            .windows
            .lock()
            .map_err(|_| "Guide overlays are unavailable.".to_owned())?;
        for overlay in windows.iter() {
            if overlay.monitor == display.monitor {
                app.emit_to(&overlay.label, "overlay-state", &state)
                    .map_err(|_| "The guide overlay could not be updated.".to_owned())?;
                show_without_activation(
                    overlay
                        .window
                        .hwnd()
                        .map_err(|_| "The guide overlay is unavailable.".to_owned())?,
                )?;
            } else {
                hide(
                    overlay
                        .window
                        .hwnd()
                        .map_err(|_| "The guide overlay is unavailable.".to_owned())?,
                )?;
            }
        }
        if matches!(
            state.phase,
            SessionPhase::Done | SessionPhase::Error | SessionPhase::Cancelled
        ) {
            let windows = Arc::clone(&self.windows);
            let generations = Arc::clone(&self.generation);
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(TERMINAL_OVERLAY_MS)).await;
                if generations.load(Ordering::Acquire) != generation {
                    return;
                }
                if let Ok(overlays) = windows.lock() {
                    for overlay in overlays.iter() {
                        if let Ok(hwnd) = overlay.window.hwnd() {
                            let _ = hide(hwnd);
                        }
                    }
                }
            });
        }
        Ok(())
    }

    pub fn hide_all(&self) -> Result<(), String> {
        self.generation.fetch_add(1, Ordering::Release);
        let windows = self
            .windows
            .lock()
            .map_err(|_| "Guide overlays are unavailable.".to_owned())?;
        for overlay in windows.iter() {
            hide(
                overlay
                    .window
                    .hwnd()
                    .map_err(|_| "The guide overlay is unavailable.".to_owned())?,
            )?;
        }
        Ok(())
    }
}

fn configure_overlay_window(window: &WebviewWindow) -> Result<(), String> {
    window
        .set_ignore_cursor_events(true)
        .map_err(|_| "The guide overlay could not be made click-through.".to_owned())?;
    let hwnd = window
        .hwnd()
        .map_err(|_| "The guide overlay is unavailable.".to_owned())?;
    exclude_from_capture(hwnd)?;
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            style
                | WS_EX_TRANSPARENT.0 as isize
                | WS_EX_NOACTIVATE.0 as isize
                | WS_EX_TOOLWINDOW.0 as isize,
        );
    }
    Ok(())
}

fn show_without_activation(hwnd: HWND) -> Result<(), String> {
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    if unsafe { IsWindowVisible(hwnd) }.as_bool() {
        Ok(())
    } else {
        Err("The guide overlay could not be shown.".to_owned())
    }
}

fn hide(hwnd: HWND) -> Result<(), String> {
    let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
    Ok(())
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _: HDC,
    rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let displays = unsafe { &mut *(data.0 as *mut Vec<(HMONITOR, RECT)>) };
    if displays.len() < MAX_MONITORS {
        if let Some(rect) = unsafe { rect.as_ref() } {
            displays.push((monitor, *rect));
        }
    }
    BOOL(1)
}

fn enumerate_monitors() -> Result<Vec<MonitorGeometry>, String> {
    let mut displays: Vec<(HMONITOR, RECT)> = Vec::new();
    let enumerated = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(&raw mut displays as isize),
        )
    }
    .as_bool();
    if !enumerated {
        return Err("The connected monitors could not be identified.".to_owned());
    }
    if displays.is_empty() || displays.len() > MAX_MONITORS {
        return Err("The monitor layout is outside the safe limit.".to_owned());
    }
    displays
        .into_iter()
        .map(|(monitor, _rect)| {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
                return Err("A monitor's geometry could not be read.".to_owned());
            }
            let mut dpi_x = 0u32;
            let mut dpi_y = 0u32;
            unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
                .map_err(|_| "A monitor's scaling could not be read.".to_owned())?;
            if dpi_x != dpi_y || !(48..=768).contains(&dpi_x) {
                return Err("A monitor uses unsupported scaling.".to_owned());
            }
            let geometry = MonitorGeometry {
                left: info.rcMonitor.left,
                top: info.rcMonitor.top,
                width: (info.rcMonitor.right as i64 - info.rcMonitor.left as i64)
                    .try_into()
                    .map_err(|_| "A monitor width is invalid.".to_owned())?,
                height: (info.rcMonitor.bottom as i64 - info.rcMonitor.top as i64)
                    .try_into()
                    .map_err(|_| "A monitor height is invalid.".to_owned())?,
                scale: dpi_x as f64 / 96.0,
            };
            geometry
                .validate()
                .map_err(|_| "A monitor geometry is invalid.".to_owned())?;
            Ok(geometry)
        })
        .collect()
}
