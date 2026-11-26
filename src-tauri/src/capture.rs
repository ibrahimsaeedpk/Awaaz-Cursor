use std::collections::BTreeMap;

use awaaz_core_types::context::{
    AppInfo, CursorPosition, HistoryItem, MAX_TRANSCRIPT_CHARS, ScreenContext,
};
use awaaz_core_types::language::Language;
use awaaz_core_types::settings::AppSettings;
use windows_capture::monitor::Monitor;

use crate::foreground::{CaptureGuard, WindowIdentity};
use crate::screenshot::{capture_explain_region, capture_monitor};
use crate::ui_prune::prune_ui;
use crate::uia;

pub(crate) type RuntimeIdMap = BTreeMap<String, Vec<i32>>;

#[derive(Debug)]
pub(crate) struct CapturedContext {
    pub context: ScreenContext,
    pub runtime_ids: RuntimeIdMap,
    pub identity: WindowIdentity,
}

impl CapturedContext {
    pub(crate) fn clone_for_target(&self) -> Self {
        Self {
            context: self.context.clone(),
            runtime_ids: self.runtime_ids.clone(),
            identity: self.identity.clone(),
        }
    }
}

pub(crate) fn capture_context_mode(
    settings: &AppSettings,
    transcript: &str,
    user_language: Language,
    explain: bool,
) -> Result<CapturedContext, String> {
    settings
        .validate()
        .map_err(|error| format!("Settings validation failed: {error}"))?;
    if transcript.len() > MAX_TRANSCRIPT_CHARS * 4 {
        return Err("The question exceeds the safe size limit.".to_owned());
    }

    let (guard, foreground, monitor) = CaptureGuard::new(settings)?;
    let ui = uia::capture_ui(&foreground)?;
    guard.verify(settings)?;
    let pruned = prune_ui(
        ui.elements,
        monitor.cursor,
        monitor.geometry,
        ui.truncated || !ui.focus_known,
    );
    guard.verify(settings)?;

    let image = if should_capture_image(settings, pruned.secure_input, ui.focus_known) {
        let capture = if explain {
            capture_explain_region(
                Monitor::from_raw_hmonitor(monitor.hmonitor.0),
                monitor.cursor,
                monitor.geometry,
            )?
        } else {
            capture_monitor(
                Monitor::from_raw_hmonitor(monitor.hmonitor.0),
                monitor.cursor,
                monitor.geometry,
            )?
        };
        guard.verify(settings)?;
        Some(capture)
    } else {
        None
    };

    let identity = WindowIdentity::capture(&foreground, monitor.hmonitor);
    let context = ScreenContext {
        session_id: uuid::Uuid::new_v4().to_string(),
        transcript: transcript.to_owned(),
        user_language,
        app: AppInfo {
            process: foreground.process_name,
            window_title: foreground.window_title,
        },
        cursor: CursorPosition {
            x: monitor.cursor.x,
            y: monitor.cursor.y,
        },
        monitor: monitor.geometry,
        image,
        elements: pruned.elements,
        truncated: pruned.truncated,
        history: Vec::<HistoryItem>::new(),
        secure_input: pruned.secure_input,
    }
    .sanitize_for_provider()
    .map_err(|_| "The screen context could not be safely prepared.".to_owned())?;

    Ok(CapturedContext {
        context,
        runtime_ids: pruned.runtime_ids,
        identity,
    })
}

fn should_capture_image(settings: &AppSettings, secure_input: bool, focus_known: bool) -> bool {
    settings.privacy.send_screenshots && !secure_input && focus_known
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command};
    use std::sync::{Mutex, Once};
    use std::thread;
    use std::time::{Duration, Instant};

    use awaaz_core_types::language::Language;
    use awaaz_core_types::settings::AppSettings;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindowTextW,
        GetWindowThreadProcessId, IsWindowVisible, SetForegroundWindow,
    };
    use windows::core::BOOL;

    use super::{capture_context_mode, should_capture_image};

    static LIVE_TEST_LOCK: Mutex<()> = Mutex::new(());
    static DPI_CONTEXT: Once = Once::new();

    struct TestWindow {
        process_id: u32,
        expected_title: Vec<u16>,
        hwnd: Option<HWND>,
    }

    unsafe extern "system" fn find_test_window(hwnd: HWND, parameter: LPARAM) -> BOOL {
        let search = unsafe { &mut *(parameter.0 as *mut TestWindow) };
        let mut process_id = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process_id)) };
        if process_id != search.process_id || !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut title = [0u16; 512];
        let written = unsafe { GetWindowTextW(hwnd, &mut title) }.max(0) as usize;
        if written <= title.len() && title[..written] == *search.expected_title.as_slice() {
            search.hwnd = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }

    struct ChildGuard(Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn prepare_live_test() {
        DPI_CONTEXT.call_once(|| {
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
                .expect("Live tests require the application DPI context");
        });
    }

    fn wait_for_window(process_id: u32, title: &str) -> HWND {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let mut search = TestWindow {
                process_id,
                expected_title: title.encode_utf16().collect(),
                hwnd: None,
            };
            unsafe {
                let _ = EnumWindows(Some(find_test_window), LPARAM(&raw mut search as isize));
            }
            if let Some(hwnd) = search.hwnd {
                return hwnd;
            }
            if Instant::now() >= deadline {
                panic!("The test application did not create its window");
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn activate_window(hwnd: HWND) {
        let mut foreground_owner = 0u32;
        let foreground_thread =
            unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut foreground_owner)) };
        let attached =
            unsafe { AttachThreadInput(foreground_thread, GetCurrentThreadId(), true) }.as_bool();
        let _ = unsafe { BringWindowToTop(hwnd) };
        let _ = unsafe { SetForegroundWindow(hwnd) };
        if attached {
            let _ = unsafe { AttachThreadInput(foreground_thread, GetCurrentThreadId(), false) };
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while unsafe { GetForegroundWindow() } != hwnd {
            if Instant::now() >= deadline {
                panic!("The test application did not become the foreground window");
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn private_or_unknown_input_suppresses_screenshots() {
        let settings = AppSettings::default();
        assert!(should_capture_image(&settings, false, true));
        assert!(!should_capture_image(&settings, true, true));
        assert!(!should_capture_image(&settings, false, false));

        let mut disabled = settings;
        disabled.privacy.send_screenshots = false;
        assert!(!should_capture_image(&disabled, false, true));
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly opens Paint"]
    fn captures_a_blank_windows_desktop_item() {
        let _live_guard = LIVE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prepare_live_test();
        let child = ChildGuard(
            Command::new("mspaint.exe")
                .spawn()
                .expect("Paint did not start"),
        );
        let hwnd = wait_for_window(child.0.id(), "Untitled - Paint");
        activate_window(hwnd);

        let captured = capture_context_mode(
            &AppSettings::default(),
            "What is on this screen?",
            Language::English,
            false,
        )
        .expect("Live UIA and screenshot capture failed");
        assert_eq!(captured.context.app.process, "mspaint.exe");
        assert!(!captured.context.secure_input);
        assert!(!captured.context.elements.is_empty());
        assert!(captured.context.image.is_some());
        assert!(!captured.runtime_ids.is_empty());
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly opens a blank password field"]
    fn suppresses_screenshots_for_a_live_password_field() {
        let _live_guard = LIVE_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prepare_live_test();
        let script = r#"
Add-Type -AssemblyName System.Windows.Forms;
Add-Type -AssemblyName System.Drawing;
$form = New-Object Windows.Forms.Form;
$form.Text = 'Awaaz Cursor Secure Input Test';
$form.Size = New-Object System.Drawing.Size(640, 240);
$text = New-Object Windows.Forms.TextBox;
$text.UseSystemPasswordChar = $true;
$text.Location = New-Object System.Drawing.Point(24, 24);
$text.Width = 560;
$form.Controls.Add($text);
$form.Add_Shown({ $text.Focus() });
[void]$form.ShowDialog();
"#;
        let child = ChildGuard(
            Command::new("powershell.exe")
                .args(["-NoLogo", "-NoProfile", "-STA", "-Command", script])
                .spawn()
                .expect("The secure-input test window did not start"),
        );
        let hwnd = wait_for_window(child.0.id(), "Awaaz Cursor Secure Input Test");
        activate_window(hwnd);

        let settings = AppSettings::default();
        let (guard, foreground, _) =
            crate::foreground::CaptureGuard::new(&settings).expect("The test window was rejected");
        let ui = crate::uia::capture_ui(&foreground).expect("The test UI tree could not be read");
        assert!(ui.focus_known);
        assert!(ui.elements.iter().any(|element| element.is_password));
        guard.verify(&settings).expect("The test window changed");

        let captured = capture_context_mode(
            &settings,
            "What is on this screen?",
            Language::English,
            false,
        )
        .expect("Secure-input capture failed");
        assert_eq!(captured.context.app.process, "powershell.exe");
        assert!(captured.context.secure_input);
        assert!(captured.context.image.is_none());
        let private = captured
            .context
            .elements
            .iter()
            .find(|element| element.is_password)
            .expect("The private field was not represented safely");
        assert!(private.private);
        assert_eq!(private.name, "Private field");
        assert!(private.value.is_none());
        assert!(private.automation_id.is_none());
    }
}
