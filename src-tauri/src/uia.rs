use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use awaaz_core_types::context::MAX_ELEMENTS;
use awaaz_core_types::target::{Point, Rect};
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayDestroy, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
};
use windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationTreeWalker,
    IUIAutomationValuePattern, TreeScope_Element, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId, UIA_CONTROLTYPE_ID,
    UIA_CalendarControlTypeId, UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId,
    UIA_ControlTypePropertyId, UIA_CustomControlTypeId, UIA_DataItemControlTypeId,
    UIA_DocumentControlTypeId, UIA_E_ELEMENTNOTAVAILABLE, UIA_E_INVALIDOPERATION,
    UIA_E_NOTSUPPORTED, UIA_EditControlTypeId, UIA_GroupControlTypeId,
    UIA_HasKeyboardFocusPropertyId, UIA_HeaderControlTypeId, UIA_HeaderItemControlTypeId,
    UIA_HelpTextPropertyId, UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId,
    UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
    UIA_ListControlTypeId, UIA_ListItemControlTypeId, UIA_MenuBarControlTypeId,
    UIA_MenuControlTypeId, UIA_MenuItemControlTypeId, UIA_NamePropertyId, UIA_PaneControlTypeId,
    UIA_ProcessIdPropertyId, UIA_ProgressBarControlTypeId, UIA_RadioButtonControlTypeId,
    UIA_ScrollBarControlTypeId, UIA_SemanticZoomControlTypeId, UIA_SeparatorControlTypeId,
    UIA_SliderControlTypeId, UIA_SpinnerControlTypeId, UIA_SplitButtonControlTypeId,
    UIA_StatusBarControlTypeId, UIA_TabControlTypeId, UIA_TabItemControlTypeId,
    UIA_TableControlTypeId, UIA_TextControlTypeId, UIA_ThumbControlTypeId,
    UIA_TitleBarControlTypeId, UIA_ToolBarControlTypeId, UIA_ToolTipControlTypeId,
    UIA_TreeControlTypeId, UIA_TreeItemControlTypeId, UIA_ValuePatternId, UIA_WindowControlTypeId,
};
use windows::core::BSTR;

use crate::foreground::ForegroundWindow;
use crate::ui_prune::RawUiElement;

const MAX_DEPTH: usize = 25;
const MAX_VISITED: usize = MAX_ELEMENTS * 4;
const WALK_BUDGET: Duration = Duration::from_millis(300);
const MAX_TEXT_CHARS: usize = 512;
const MAX_RUNTIME_IDS: usize = 32;

#[derive(Debug)]
pub(crate) struct UiCapture {
    pub elements: Vec<RawUiElement>,
    pub truncated: bool,
    pub focus_known: bool,
}

struct ComGuard;

impl ComGuard {
    fn new() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|_| "Windows UI Automation could not be initialized.".to_owned())?;
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct SafeArrayHandle(*mut SAFEARRAY);

impl Drop for SafeArrayHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = SafeArrayDestroy(self.0);
        }
    }
}

struct WalkState {
    process_id: u32,
    deadline: Instant,
    visited: usize,
    truncated: bool,
    elements: Vec<RawUiElement>,
    seen_runtime_ids: BTreeSet<Vec<i32>>,
}

enum ElementRead {
    Captured(RawUiElement),
    OtherProcess,
    Failed,
}

pub(crate) fn capture_ui(window: &ForegroundWindow) -> Result<UiCapture, String> {
    let (_com, automation, cache) = automation_context()?;
    let condition = unsafe { automation.ControlViewCondition() }
        .map_err(|_| "The UI Automation tree could not be configured.".to_owned())?;
    let walker = unsafe { automation.CreateTreeWalker(&condition) }
        .map_err(|_| "The UI Automation tree walker is unavailable.".to_owned())?;
    let root = unsafe { automation.ElementFromHandleBuildCache(window.hwnd, &cache) }
        .map_err(|_| "The active window does not expose an accessibility tree.".to_owned())?;
    ensure_same_process(&root, window.process_id)?;

    let mut state = WalkState {
        process_id: window.process_id,
        deadline: Instant::now() + WALK_BUDGET,
        visited: 0,
        truncated: false,
        elements: Vec::with_capacity(MAX_ELEMENTS),
        seen_runtime_ids: BTreeSet::new(),
    };

    let focus_known = match unsafe { automation.GetFocusedElementBuildCache(&cache) } {
        Ok(focused) => match extract_element(&focused, state.process_id) {
            ElementRead::Captured(raw) => {
                insert_raw(&mut state, raw);
                unsafe { focused.CachedHasKeyboardFocus() }.is_ok()
            }
            ElementRead::OtherProcess | ElementRead::Failed => false,
        },
        Err(_) => false,
    };

    visit_element(&root, 0, &walker, &cache, &mut state);

    Ok(UiCapture {
        elements: state.elements,
        truncated: state.truncated,
        focus_known,
    })
}

fn automation_context() -> Result<(ComGuard, IUIAutomation, IUIAutomationCacheRequest), String> {
    let com = ComGuard::new()?;
    let automation = unsafe {
        CoCreateInstance::<_, IUIAutomation>(
            &windows::core::GUID::from_u128(0xff48dba4_60ef_4201_aa87_54103eef594e),
            None,
            CLSCTX_INPROC_SERVER,
        )
    }
    .map_err(|_| "Windows UI Automation is unavailable.".to_owned())?;
    let cache = create_cache_request(&automation)?;
    Ok((com, automation, cache))
}

fn create_cache_request(automation: &IUIAutomation) -> Result<IUIAutomationCacheRequest, String> {
    let cache = unsafe { automation.CreateCacheRequest() }
        .map_err(|_| "A UI Automation cache request could not be created.".to_owned())?;
    unsafe { cache.SetTreeScope(TreeScope_Element) }
        .map_err(|_| "The UI Automation cache scope is invalid.".to_owned())?;
    for property in [
        UIA_NamePropertyId,
        UIA_ControlTypePropertyId,
        UIA_BoundingRectanglePropertyId,
        UIA_IsEnabledPropertyId,
        UIA_IsOffscreenPropertyId,
        UIA_AutomationIdPropertyId,
        UIA_HelpTextPropertyId,
        UIA_IsPasswordPropertyId,
        UIA_HasKeyboardFocusPropertyId,
        UIA_ProcessIdPropertyId,
    ] {
        unsafe { cache.AddProperty(property) }
            .map_err(|_| "A UI Automation property could not be cached.".to_owned())?;
    }
    unsafe { cache.AddPattern(UIA_ValuePatternId) }
        .map_err(|_| "The UI Automation value pattern could not be cached.".to_owned())?;
    Ok(cache)
}

fn visit_element(
    element: &IUIAutomationElement,
    depth: usize,
    walker: &IUIAutomationTreeWalker,
    cache: &IUIAutomationCacheRequest,
    state: &mut WalkState,
) {
    if Instant::now() >= state.deadline {
        state.truncated = true;
        return;
    }
    state.visited += 1;
    if state.visited > MAX_VISITED {
        state.truncated = true;
        return;
    }

    match extract_element(element, state.process_id) {
        ElementRead::Captured(raw) => insert_raw(state, raw),
        ElementRead::OtherProcess => return,
        ElementRead::Failed => state.truncated = true,
    }

    if depth >= MAX_DEPTH {
        state.truncated = true;
        return;
    }

    let mut child = match unsafe { walker.GetFirstChildElementBuildCache(element, cache) } {
        Ok(child) => child,
        Err(error) if is_missing_element(&error) => return,
        Err(_) => {
            state.truncated = true;
            return;
        }
    };

    loop {
        if Instant::now() >= state.deadline || state.visited >= MAX_VISITED {
            state.truncated = true;
            return;
        }
        visit_element(&child, depth + 1, walker, cache, state);
        if Instant::now() >= state.deadline || state.visited >= MAX_VISITED {
            state.truncated = true;
            return;
        }
        match unsafe { walker.GetNextSiblingElementBuildCache(&child, cache) } {
            Ok(next) => child = next,
            Err(error) if is_missing_element(&error) => return,
            Err(_) => {
                state.truncated = true;
                return;
            }
        }
    }
}

fn insert_raw(state: &mut WalkState, raw: RawUiElement) {
    if raw.process_id != state.process_id {
        return;
    }
    if let Some(runtime_id) = &raw.runtime_id {
        if !state.seen_runtime_ids.insert(runtime_id.clone()) {
            return;
        }
    }
    state.elements.push(raw);
}

fn extract_element(element: &IUIAutomationElement, process_id: u32) -> ElementRead {
    let Ok(owner) = (unsafe { element.CachedProcessId() }) else {
        return ElementRead::Failed;
    };
    let Ok(owner) = u32::try_from(owner) else {
        return ElementRead::Failed;
    };
    if owner == 0 {
        return ElementRead::Failed;
    }
    if owner != process_id {
        return ElementRead::OtherProcess;
    }

    let Ok(is_password) = (unsafe { element.CachedIsPassword() }) else {
        return ElementRead::Failed;
    };
    let is_password = is_password.as_bool();
    let Ok(native_type) = (unsafe { element.CachedControlType() }) else {
        return ElementRead::Failed;
    };
    let Some(control_type) = control_type_name(native_type) else {
        return ElementRead::Failed;
    };
    let control_type = control_type.to_owned();

    let name = if is_password {
        "Private field".to_owned()
    } else {
        let name = unsafe { element.CachedName() }
            .ok()
            .and_then(|value| bounded_bstr(value, MAX_TEXT_CHARS))
            .unwrap_or_default();
        if name.is_empty() {
            unsafe { element.CachedHelpText() }
                .ok()
                .and_then(|value| bounded_bstr(value, MAX_TEXT_CHARS))
                .unwrap_or_default()
        } else {
            name
        }
    };
    let rect = unsafe { element.CachedBoundingRectangle() }
        .ok()
        .and_then(convert_rect)
        .unwrap_or_else(|| Rect::new(0, 0, 1, 1));
    let runtime_id = runtime_id(element);

    let value = if is_password {
        None
    } else {
        unsafe { element.GetCachedPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
            .ok()
            .and_then(|pattern| unsafe { pattern.CachedValue() }.ok())
            .and_then(|value| bounded_bstr(value, 512))
    };

    ElementRead::Captured(RawUiElement {
        process_id: owner,
        control_type,
        name,
        rect,
        enabled: unsafe { element.CachedIsEnabled() }.map_or(true, |value| value.as_bool()),
        offscreen: unsafe { element.CachedIsOffscreen() }.map_or(true, |value| value.as_bool()),
        value,
        automation_id: if is_password {
            None
        } else {
            unsafe { element.CachedAutomationId() }
                .ok()
                .and_then(|value| bounded_bstr(value, 128))
        },
        is_password,
        focused: unsafe { element.CachedHasKeyboardFocus() }.is_ok_and(|value| value.as_bool()),
        runtime_id,
    })
}

fn ensure_same_process(element: &IUIAutomationElement, process_id: u32) -> Result<(), String> {
    let owner = unsafe { element.CachedProcessId() }
        .ok()
        .and_then(|owner| u32::try_from(owner).ok())
        .filter(|owner| *owner != 0)
        .ok_or_else(|| "The accessibility element owner could not be verified.".to_owned())?;
    if owner != process_id {
        return Err("The accessibility element belongs to another process.".to_owned());
    }
    Ok(())
}

pub(crate) fn element_at_point(
    window: &ForegroundWindow,
    point: Point,
) -> Result<Option<RawUiElement>, String> {
    let (_com, automation, cache) = automation_context()?;
    let element = unsafe {
        automation.ElementFromPointBuildCache(
            POINT {
                x: point.x,
                y: point.y,
            },
            &cache,
        )
    }
    .map_err(|_| "No accessibility element exists at that point.".to_owned())?;
    ensure_same_process(&element, window.process_id)?;
    Ok(match extract_element(&element, window.process_id) {
        ElementRead::Captured(raw) => Some(raw),
        ElementRead::OtherProcess | ElementRead::Failed => None,
    })
}

pub(crate) fn resolve_runtime_element(
    window: &ForegroundWindow,
    runtime_id: &[i32],
) -> Result<Option<RawUiElement>, String> {
    if runtime_id.is_empty() || runtime_id.len() > MAX_RUNTIME_IDS {
        return Ok(None);
    }
    let (_com, automation, cache) = automation_context()?;
    let condition = unsafe { automation.ControlViewCondition() }
        .map_err(|_| "The UI Automation tree could not be configured.".to_owned())?;
    let walker = unsafe { automation.CreateTreeWalker(&condition) }
        .map_err(|_| "The UI Automation tree walker is unavailable.".to_owned())?;
    let root = unsafe { automation.ElementFromHandleBuildCache(window.hwnd, &cache) }
        .map_err(|_| "The active window does not expose an accessibility tree.".to_owned())?;
    ensure_same_process(&root, window.process_id)?;
    let mut state = WalkState {
        process_id: window.process_id,
        deadline: Instant::now() + WALK_BUDGET,
        visited: 0,
        truncated: false,
        elements: Vec::new(),
        seen_runtime_ids: BTreeSet::new(),
    };
    visit_element(&root, 0, &walker, &cache, &mut state);
    Ok(state
        .elements
        .into_iter()
        .find(|raw| raw.runtime_id.as_deref() == Some(runtime_id)))
}

#[allow(non_upper_case_globals)]
fn control_type_name(control_type: UIA_CONTROLTYPE_ID) -> Option<&'static str> {
    match control_type {
        UIA_ButtonControlTypeId => Some("Button"),
        UIA_CalendarControlTypeId => Some("Calendar"),
        UIA_CheckBoxControlTypeId => Some("CheckBox"),
        UIA_ComboBoxControlTypeId => Some("ComboBox"),
        UIA_CustomControlTypeId => Some("Custom"),
        UIA_DataItemControlTypeId => Some("DataItem"),
        UIA_DocumentControlTypeId => Some("Document"),
        UIA_EditControlTypeId => Some("Edit"),
        UIA_GroupControlTypeId => Some("Group"),
        UIA_HeaderControlTypeId => Some("Header"),
        UIA_HeaderItemControlTypeId => Some("HeaderItem"),
        UIA_HyperlinkControlTypeId => Some("Hyperlink"),
        UIA_ImageControlTypeId => Some("Image"),
        UIA_ListControlTypeId => Some("List"),
        UIA_ListItemControlTypeId => Some("ListItem"),
        UIA_MenuBarControlTypeId => Some("MenuBar"),
        UIA_MenuControlTypeId => Some("Menu"),
        UIA_MenuItemControlTypeId => Some("MenuItem"),
        UIA_PaneControlTypeId => Some("Pane"),
        UIA_ProgressBarControlTypeId => Some("ProgressBar"),
        UIA_RadioButtonControlTypeId => Some("RadioButton"),
        UIA_ScrollBarControlTypeId => Some("ScrollBar"),
        UIA_SemanticZoomControlTypeId => Some("Slider"),
        UIA_SeparatorControlTypeId => Some("Separator"),
        UIA_SliderControlTypeId => Some("Slider"),
        UIA_SpinnerControlTypeId => Some("Spinner"),
        UIA_SplitButtonControlTypeId => Some("Button"),
        UIA_StatusBarControlTypeId => Some("StatusBar"),
        UIA_TabControlTypeId => Some("Tab"),
        UIA_TabItemControlTypeId => Some("TabItem"),
        UIA_TableControlTypeId => Some("Table"),
        UIA_TextControlTypeId => Some("Text"),
        UIA_ThumbControlTypeId => Some("Slider"),
        UIA_TitleBarControlTypeId => Some("TitleBar"),
        UIA_ToolBarControlTypeId => Some("ToolBar"),
        UIA_ToolTipControlTypeId => Some("ToolTip"),
        UIA_TreeControlTypeId => Some("Tree"),
        UIA_TreeItemControlTypeId => Some("TreeItem"),
        UIA_WindowControlTypeId => Some("Window"),
        _ => None,
    }
}

fn bounded_bstr(value: BSTR, max_chars: usize) -> Option<String> {
    if value.len() > max_chars {
        return None;
    }
    String::from_utf16(&value)
        .ok()
        .map(|text| text.chars().take(max_chars).collect())
}

fn convert_rect(rect: RECT) -> Option<Rect> {
    let width = rect.right as i64 - rect.left as i64;
    let height = rect.bottom as i64 - rect.top as i64;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(Rect::new(
        rect.left,
        rect.top,
        width.min(i32::MAX as i64) as i32,
        height.min(i32::MAX as i64) as i32,
    ))
}

fn runtime_id(element: &IUIAutomationElement) -> Option<Vec<i32>> {
    let pointer = unsafe { element.GetRuntimeId() }.ok()?;
    if pointer.is_null() {
        return None;
    }
    let array = SafeArrayHandle(pointer);
    unsafe {
        if SafeArrayGetDim(array.0) != 1 {
            return None;
        }
        let lower = SafeArrayGetLBound(array.0, 1).ok()?;
        let upper = SafeArrayGetUBound(array.0, 1).ok()?;
        let length = upper as i64 - lower as i64 + 1;
        if length <= 0 || length > MAX_RUNTIME_IDS as i64 {
            return None;
        }
        let mut result = Vec::with_capacity(length as usize);
        for index in 0..length as i32 {
            let mut item = 0i32;
            SafeArrayGetElement(array.0, &(lower + index), (&raw mut item).cast()).ok()?;
            result.push(item);
        }
        Some(result)
    }
}

fn is_missing_element(error: &windows::core::Error) -> bool {
    let code = error.code().0 as u32;
    code == UIA_E_ELEMENTNOTAVAILABLE
        || code == UIA_E_INVALIDOPERATION
        || code == UIA_E_NOTSUPPORTED
}

#[cfg(test)]
mod tests {
    use super::{MAX_TEXT_CHARS, bounded_bstr, control_type_name, convert_rect};
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::Accessibility::{
        UIA_ButtonControlTypeId, UIA_CONTROLTYPE_ID, UIA_WindowControlTypeId,
    };
    use windows::core::BSTR;

    #[test]
    fn maps_native_control_types_to_stable_english_labels() {
        assert_eq!(control_type_name(UIA_ButtonControlTypeId), Some("Button"));
        assert_eq!(control_type_name(UIA_WindowControlTypeId), Some("Window"));
        assert_eq!(control_type_name(UIA_CONTROLTYPE_ID(-1)), None);
    }

    #[test]
    fn bounds_untrusted_uia_strings() {
        let oversized = BSTR::from_wide(&vec![u16::from(b'a'); MAX_TEXT_CHARS + 1]);
        assert!(bounded_bstr(oversized, MAX_TEXT_CHARS).is_none());
    }

    #[test]
    fn converts_positive_uia_rectangles() {
        let rect = convert_rect(RECT {
            left: -10,
            top: 20,
            right: 30,
            bottom: 70,
        });
        assert_eq!(
            rect.map(|rect| (rect.x, rect.y, rect.width, rect.height)),
            Some((-10, 20, 40, 50))
        );
    }

    #[test]
    fn rejects_invalid_uia_rectangles() {
        assert!(
            convert_rect(RECT {
                left: 10,
                top: 20,
                right: 10,
                bottom: 30,
            })
            .is_none()
        );
    }
}
