use std::cell::RefCell;
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use awaaz_core_types::target::Point;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_F1, VK_LCONTROL, VK_LEFT, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_MENU, VK_OEM_MINUS, VK_P, VK_R, VK_RCONTROL, VK_RIGHT, VK_RMENU,
    VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_T,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, KillTimer,
    LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, LLMHF_INJECTED, LLMHF_LOWER_IL_INJECTED, MSG,
    MSLLHOOKSTRUCT, PostThreadMessageW, SetTimer, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN,
    WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
};

const DOUBLE_PRESS_WINDOW: Duration = Duration::from_millis(400);
const LONG_PRESS_DELAY: Duration = Duration::from_millis(650);
const LONG_PRESS_POLL_MS: u32 = 25;
const TIMER_ID: usize = 1;

const INJECTED_KEYBOARD_FLAGS: u32 = LLKHF_INJECTED.0 | LLKHF_LOWER_IL_INJECTED.0;
const INJECTED_MOUSE_FLAGS: u32 = LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED;

#[derive(Clone, Debug)]
pub struct InputConfig {
    pub hotkey: String,
    pub paused: bool,
}

pub trait InputActions: Send + Sync {
    fn voice_started(&self, explain: bool);
    fn voice_finished(&self);
    fn cancelled(&self);
    fn advance(&self);
    fn back(&self);
    fn repeat(&self);
    fn typed_fallback(&self);
    fn pause_changed(&self, paused: bool);
    fn target_at(&self, point: Point) -> bool;
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hotkey {
    pub key: u16,
    pub modifiers: Modifiers,
}

impl Hotkey {
    pub fn matches(&self, key: u16, modifiers: Modifiers) -> bool {
        self.key == key && self.modifiers == modifiers
    }

    pub const fn is_default(&self) -> bool {
        self.key == VK_SPACE.0
            && self.modifiers.ctrl
            && self.modifiers.alt
            && !self.modifiers.shift
            && !self.modifiers.win
    }
}

/// Parses a modifier prefix followed by one main key, such as `Ctrl+Alt+Space`.
pub fn parse_hotkey(value: &str) -> Result<Hotkey, String> {
    if value.is_empty() || value.len() > 64 || value.chars().any(char::is_control) {
        return Err("Hotkey must be 1 to 64 printable characters.".to_owned());
    }

    let parts: Vec<_> = value.split('+').map(str::trim).collect();
    if !(2..=5).contains(&parts.len()) || parts.iter().any(|part| part.is_empty()) {
        return Err("Hotkey must contain unique modifiers and one main key.".to_owned());
    }

    let mut modifiers = Modifiers::default();
    let mut seen = 0u8;
    for part in &parts[..parts.len() - 1] {
        let (bit, modifier) = match part.to_ascii_lowercase().as_str() {
            "ctrl" => (1u8, &mut modifiers.ctrl),
            "alt" => (2u8, &mut modifiers.alt),
            "shift" => (4u8, &mut modifiers.shift),
            "win" => (8u8, &mut modifiers.win),
            _ => return Err("Hotkey contains an unsupported modifier.".to_owned()),
        };
        if seen & bit != 0 {
            return Err("Hotkey modifiers must be unique.".to_owned());
        }
        seen |= bit;
        *modifier = true;
    }

    let main_key = parts.last().copied().unwrap_or_default();
    let key = parse_main_key(main_key).ok_or_else(|| "Hotkey main key is invalid.".to_owned())?;
    if main_key == "_" {
        // Windows reports minus and underscore with the same virtual key.
        modifiers.shift = true;
    }

    Ok(Hotkey { key, modifiers })
}

fn parse_main_key(token: &str) -> Option<u16> {
    if token.eq_ignore_ascii_case("space") {
        return Some(VK_SPACE.0);
    }

    let bytes = token.as_bytes();
    if bytes.len() == 1 {
        let byte = bytes[0];
        if byte.is_ascii_alphabetic() || byte.is_ascii_digit() {
            return Some(u16::from(byte));
        }
        return match byte {
            b'-' | b'_' => Some(VK_OEM_MINUS.0),
            _ => None,
        };
    }

    if (2..=3).contains(&bytes.len())
        && matches!(bytes[0], b'F' | b'f')
        && bytes[1..].iter().all(u8::is_ascii_digit)
        && bytes[1] != b'0'
    {
        let number = token[1..].parse::<u8>().ok()?;
        if (1..=24).contains(&number) {
            return Some(VK_F1.0 + u16::from(number) - 1);
        }
    }

    None
}

pub struct InputHooks {
    thread_id: u32,
}

impl InputHooks {
    pub fn spawn(
        actions: Arc<dyn InputActions>,
        config: Arc<RwLock<InputConfig>>,
    ) -> Result<Self, String> {
        {
            let config = config
                .read()
                .map_err(|_| "Input configuration is unavailable.".to_owned())?;
            parse_hotkey(&config.hotkey)?;
        }

        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("Awaaz Cursor input hooks".to_owned())
            .spawn(move || {
                let thread_id = unsafe { GetCurrentThreadId() };
                #[allow(clippy::arc_with_non_send_sync)]
                let context = Arc::new(HookContext {
                    actions,
                    config,
                    state: RefCell::new(HookState::default()),
                });
                set_context(Arc::clone(&context));

                match HookHandles::install() {
                    Ok(mut handles) => match handles.start_timer() {
                        Ok(timer_id) => {
                            if ready_tx.send(Ok(thread_id)).is_ok() {
                                run_message_loop(&context, timer_id);
                            }
                        }
                        Err(error) => {
                            let _ = ready_tx.send(Err(error));
                        }
                    },
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                    }
                }

                clear_context();
            })
            .map_err(|error| format!("Could not start the input hook thread: {error}"))?;

        let thread_id = match ready_rx.recv() {
            Ok(Ok(thread_id)) => thread_id,
            Ok(Err(error)) => {
                let _ = thread.join();
                return Err(error);
            }
            Err(error) => {
                let _ = thread.join();
                return Err(format!(
                    "The input hook thread stopped during startup: {error}"
                ));
            }
        };

        Ok(Self { thread_id })
    }
}

impl Drop for InputHooks {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

struct HookHandles {
    keyboard: HHOOK,
    mouse: HHOOK,
    timer_id: Option<usize>,
}

impl HookHandles {
    fn install() -> Result<Self, String> {
        let keyboard = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), None, 0) }
            .map_err(|error| format!("Could not install the keyboard hook: {error}"))?;

        let mouse = match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0) } {
            Ok(mouse) => mouse,
            Err(error) => {
                unsafe {
                    let _ = UnhookWindowsHookEx(keyboard);
                }
                return Err(format!("Could not install the mouse hook: {error}"));
            }
        };

        Ok(Self {
            keyboard,
            mouse,
            timer_id: None,
        })
    }

    fn start_timer(&mut self) -> Result<usize, String> {
        let timer_id = unsafe { SetTimer(None, TIMER_ID, LONG_PRESS_POLL_MS, None) };
        if timer_id == 0 {
            return Err("Could not start the long-press timer.".to_owned());
        }
        self.timer_id = Some(timer_id);
        Ok(timer_id)
    }
}

impl Drop for HookHandles {
    fn drop(&mut self) {
        unsafe {
            if let Some(timer_id) = self.timer_id.take() {
                let _ = KillTimer(None, timer_id);
            }
            let _ = UnhookWindowsHookEx(self.mouse);
            let _ = UnhookWindowsHookEx(self.keyboard);
        }
    }
}

struct HookContext {
    actions: Arc<dyn InputActions>,
    config: Arc<RwLock<InputConfig>>,
    state: RefCell<HookState>,
}

#[derive(Default)]
struct HookState {
    pressed_keys: HashSet<u16>,
    active_voice: Option<VoiceSession>,
    last_hotkey_release: Option<Instant>,
    right_ctrl_pressed_at: Option<Instant>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum VoiceSource {
    Hotkey,
    RightCtrl,
}

#[derive(Clone, Copy)]
struct VoiceSession {
    source: VoiceSource,
    key: Option<u16>,
}

#[derive(Clone, Copy)]
enum Effect {
    VoiceStarted(bool),
    VoiceFinished,
    Cancelled,
    Advance,
    Back,
    Repeat,
    TypedFallback,
    PauseChanged(bool),
}

thread_local! {
    static HOOK_CONTEXT: RefCell<Option<Arc<HookContext>>> = const { RefCell::new(None) };
}

fn set_context(context: Arc<HookContext>) {
    let _ = HOOK_CONTEXT.try_with(|slot| *slot.borrow_mut() = Some(context));
}

fn clear_context() {
    let _ = HOOK_CONTEXT.try_with(|slot| *slot.borrow_mut() = None);
}

fn current_context() -> Option<Arc<HookContext>> {
    HOOK_CONTEXT
        .try_with(|slot| slot.borrow().clone())
        .ok()
        .flatten()
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        if let Some(context) = current_context() {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                context.handle_keyboard(wparam, lparam);
            }));
        }
    }

    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        if let Some(context) = current_context() {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                context.handle_mouse(wparam, lparam);
            }));
        }
    }

    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn run_message_loop(context: &Arc<HookContext>, timer_id: usize) {
    let mut message = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == 0 || result.0 == -1 {
            break;
        }

        if message.message == WM_TIMER && message.wParam.0 == timer_id {
            if let Some(effect) = context.long_press_effect() {
                context.apply_effect(effect);
            }
        }

        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

impl HookContext {
    fn handle_keyboard(&self, wparam: WPARAM, lparam: LPARAM) {
        if lparam.0 == 0 {
            return;
        }
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if event.flags.0 & INJECTED_KEYBOARD_FLAGS != 0 || event.vkCode > u16::MAX as u32 {
            return;
        }

        let message = wparam.0 as u32;
        let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
        let up = matches!(message, WM_KEYUP | WM_SYSKEYUP);
        if down || up {
            self.apply_effects(self.keyboard_effects(down, event.vkCode as u16));
        }
    }

    fn handle_mouse(&self, wparam: WPARAM, lparam: LPARAM) {
        if wparam.0 as u32 != WM_LBUTTONDOWN || lparam.0 == 0 {
            return;
        }
        let event = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if event.flags & INJECTED_MOUSE_FLAGS != 0 {
            return;
        }

        let point = Point {
            x: event.pt.x,
            y: event.pt.y,
        };
        if self.actions.target_at(point) {
            self.actions.advance();
        }
    }

    fn config_snapshot(&self) -> (Option<Hotkey>, bool) {
        self.config
            .read()
            .map(|config| (parse_hotkey(&config.hotkey).ok(), config.paused))
            .unwrap_or((None, true))
    }

    fn toggle_pause(&self) -> Option<bool> {
        let mut config = self.config.write().ok()?;
        config.paused = !config.paused;
        Some(config.paused)
    }

    fn keyboard_effects(&self, down: bool, key: u16) -> Vec<Effect> {
        let mut effects = Vec::new();
        let now = Instant::now();
        let mut state = self.state.borrow_mut();

        if !down {
            if !state.pressed_keys.remove(&key) {
                return effects;
            }

            if key == VK_RCONTROL.0 {
                state.right_ctrl_pressed_at = None;
            }

            match state.active_voice {
                Some(session)
                    if session.source == VoiceSource::Hotkey && session.key == Some(key) =>
                {
                    state.active_voice = None;
                    state.last_hotkey_release = Some(now);
                    effects.push(Effect::VoiceFinished);
                }
                Some(session)
                    if session.source == VoiceSource::RightCtrl && key == VK_RCONTROL.0 =>
                {
                    state.active_voice = None;
                    effects.push(Effect::VoiceFinished);
                }
                _ => {}
            }
            return effects;
        }

        let (hotkey, mut paused) = self.config_snapshot();
        let modifiers = current_modifiers();
        if !state.pressed_keys.insert(key) {
            return effects;
        }

        if key != VK_RCONTROL.0 {
            state.right_ctrl_pressed_at = None;
        }

        if key == VK_ESCAPE.0 {
            state.active_voice = None;
            state.last_hotkey_release = None;
            state.right_ctrl_pressed_at = None;
            effects.push(Effect::Cancelled);
        }

        if key == VK_P.0 && is_ctrl_alt(modifiers) {
            if let Some(new_paused) = self.toggle_pause() {
                paused = new_paused;
                effects.push(Effect::PauseChanged(new_paused));
            }
        }

        if key == VK_T.0 && is_ctrl_alt(modifiers) {
            effects.push(Effect::TypedFallback);
        }

        if let Some(hotkey) = hotkey {
            if hotkey.matches(key, modifiers) {
                if state.active_voice.take().is_some() {
                    effects.push(Effect::VoiceFinished);
                }
                if paused {
                    state.last_hotkey_release = None;
                } else {
                    let explain = state.last_hotkey_release.is_some_and(|released| {
                        now.saturating_duration_since(released) <= DOUBLE_PRESS_WINDOW
                    });
                    state.active_voice = Some(VoiceSession {
                        source: VoiceSource::Hotkey,
                        key: Some(key),
                    });
                    effects.push(Effect::VoiceStarted(explain));
                }
            }
        }

        if key == VK_RCONTROL.0 {
            let only_modifiers_down = state
                .pressed_keys
                .iter()
                .all(|pressed| is_modifier_key(*pressed));
            let can_long_press = !paused
                && state.active_voice.is_none()
                && hotkey.is_some_and(|hotkey| hotkey.is_default())
                && only_modifiers_down;
            state.right_ctrl_pressed_at = can_long_press.then_some(now);
        }

        if key == VK_R.0 && !modifiers.ctrl && !modifiers.alt && !modifiers.win {
            effects.push(Effect::Repeat);
        }
        if key == VK_RIGHT.0 {
            effects.push(Effect::Advance);
        }
        if key == VK_LEFT.0 {
            effects.push(Effect::Back);
        }

        effects
    }

    fn long_press_effect(&self) -> Option<Effect> {
        let (hotkey, paused) = self.config_snapshot();
        if paused || !hotkey.is_some_and(|hotkey| hotkey.is_default()) {
            return None;
        }

        let mut state = self.state.borrow_mut();
        let pressed_at = state.right_ctrl_pressed_at?;
        if !virtual_key_down(VK_RCONTROL) {
            state.right_ctrl_pressed_at = None;
            return None;
        }
        if Instant::now().saturating_duration_since(pressed_at) < LONG_PRESS_DELAY {
            return None;
        }

        state.right_ctrl_pressed_at = None;
        if state.active_voice.is_some() {
            return None;
        }
        state.active_voice = Some(VoiceSession {
            source: VoiceSource::RightCtrl,
            key: None,
        });
        Some(Effect::VoiceStarted(false))
    }

    fn apply_effects(&self, effects: Vec<Effect>) {
        for effect in effects {
            self.apply_effect(effect);
        }
    }

    fn apply_effect(&self, effect: Effect) {
        match effect {
            Effect::VoiceStarted(explain) => self.actions.voice_started(explain),
            Effect::VoiceFinished => self.actions.voice_finished(),
            Effect::Cancelled => self.actions.cancelled(),
            Effect::Advance => self.actions.advance(),
            Effect::Back => self.actions.back(),
            Effect::Repeat => self.actions.repeat(),
            Effect::TypedFallback => self.actions.typed_fallback(),
            Effect::PauseChanged(paused) => self.actions.pause_changed(paused),
        }
    }
}

fn virtual_key_down(key: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(key.0 as i32) < 0 }
}

fn current_modifiers() -> Modifiers {
    Modifiers {
        ctrl: virtual_key_down(VK_CONTROL),
        alt: virtual_key_down(VK_MENU),
        shift: virtual_key_down(VK_SHIFT),
        win: virtual_key_down(VK_LWIN) || virtual_key_down(VK_RWIN),
    }
}

fn is_ctrl_alt(modifiers: Modifiers) -> bool {
    modifiers.ctrl && modifiers.alt && !modifiers.shift && !modifiers.win
}

fn is_modifier_key(key: u16) -> bool {
    matches!(
        key,
        key if key == VK_CONTROL.0
            || key == VK_LCONTROL.0
            || key == VK_RCONTROL.0
            || key == VK_MENU.0
            || key == VK_LMENU.0
            || key == VK_RMENU.0
            || key == VK_SHIFT.0
            || key == VK_LSHIFT.0
            || key == VK_RSHIFT.0
            || key == VK_LWIN.0
            || key == VK_RWIN.0
    )
}

#[cfg(test)]
mod tests {
    use super::{Hotkey, Modifiers, parse_hotkey};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        VK_F1, VK_F24, VK_OEM_MINUS, VK_SPACE, VK_T,
    };

    const CTRL_ALT: Modifiers = Modifiers {
        ctrl: true,
        alt: true,
        shift: false,
        win: false,
    };

    #[test]
    fn parses_supported_hotkeys() {
        for value in [
            "Ctrl+Alt+Space",
            " ctrl + alt + t ",
            "Ctrl+Shift+A",
            "Alt+F1",
            "Win+F24",
            "Ctrl+7",
            "Ctrl+-",
            "Ctrl+_",
        ] {
            assert!(parse_hotkey(value).is_ok(), "failed to parse {value:?}");
        }
    }

    #[test]
    fn rejects_invalid_hotkeys() {
        for value in [
            "",
            "Space",
            "Ctrl",
            "Ctrl+",
            "+T",
            "Ctrl++T",
            "Ctrl+Alt",
            "Ctrl+Ctrl+T",
            "T+Ctrl",
            "Ctrl+Alt+Space+T",
            "Ctrl+F0",
            "Ctrl+F25",
            "Ctrl+F01",
            "Ctrl+Enter",
            "Ctrl+é",
        ] {
            assert!(parse_hotkey(value).is_err(), "accepted {value:?}");
        }
    }

    #[test]
    fn matches_main_key_and_exact_modifiers() {
        let hotkey = parse_hotkey("Ctrl+Alt+Space").unwrap();
        assert!(hotkey.matches(VK_SPACE.0, CTRL_ALT));
        assert!(!hotkey.matches(
            VK_SPACE.0,
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            }
        ));
        assert!(!hotkey.matches(
            VK_SPACE.0,
            Modifiers {
                shift: true,
                ..CTRL_ALT
            }
        ));
        assert!(!hotkey.matches(VK_T.0, CTRL_ALT));
        assert!(hotkey.is_default());
    }

    #[test]
    fn maps_function_keys_punctuation_and_implicit_underscore_shift() {
        assert_eq!(parse_hotkey("Alt+F1").unwrap().key, VK_F1.0);
        assert_eq!(parse_hotkey("Alt+F24").unwrap().key, VK_F24.0);
        assert_eq!(parse_hotkey("Ctrl+-").unwrap().key, VK_OEM_MINUS.0);

        let underscore: Hotkey = parse_hotkey("Ctrl+_").unwrap();
        assert!(underscore.matches(
            VK_OEM_MINUS.0,
            Modifiers {
                ctrl: true,
                shift: true,
                ..Modifiers::default()
            }
        ));
        assert!(!underscore.matches(
            VK_OEM_MINUS.0,
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            }
        ));
    }
}
