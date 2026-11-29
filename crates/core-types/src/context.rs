use std::collections::BTreeSet;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::language::Language;
use crate::redact::{redact_sensitive_text, sanitize_single_line};
use crate::target::{MonitorGeometry, Rect};

pub const MAX_ELEMENTS: usize = 300;
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_TRANSCRIPT_CHARS: usize = 2000;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AppInfo {
    pub process: String,
    #[serde(rename = "windowTitle")]
    pub window_title: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CursorPosition {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenshotContext {
    pub mime: String,
    pub width: u32,
    pub height: u32,
    #[serde(rename = "scaleBack")]
    pub scale_back: f64,
    pub base64: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UiElement {
    pub id: String,
    #[serde(rename = "type")]
    pub control_type: String,
    pub name: String,
    pub rect: Rect,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation_id: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_password: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub focused: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub private: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn redact_bounded(input: &str, max_len: usize) -> String {
    let scan_limit = max_len.saturating_add(64);
    let normalized = sanitize_single_line(input, scan_limit);
    sanitize_single_line(&redact_sensitive_text(&normalized), max_len)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepOutcome {
    Done,
    Rejected,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryItem {
    pub step: u8,
    pub instruction: String,
    #[serde(rename = "targetId")]
    pub target_id: Option<String>,
    pub outcome: StepOutcome,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScreenContext {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub transcript: String,
    #[serde(rename = "userLanguage")]
    pub user_language: Language,
    pub app: AppInfo,
    pub cursor: CursorPosition,
    pub monitor: MonitorGeometry,
    pub image: Option<ScreenshotContext>,
    pub elements: Vec<UiElement>,
    pub truncated: bool,
    pub history: Vec<HistoryItem>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub secure_input: bool,
}

impl ScreenContext {
    pub fn without_screenshot(mut self) -> Self {
        self.image = None;
        self
    }

    pub fn has_secure_input(&self) -> bool {
        self.secure_input
            || self
                .elements
                .iter()
                .any(|element| element.is_password || element.private)
    }

    pub fn sanitize_for_provider(mut self) -> CoreResult<Self> {
        self.session_id = sanitize_single_line(&self.session_id, 64);
        self.transcript = redact_bounded(&self.transcript, MAX_TRANSCRIPT_CHARS);
        self.app.process = sanitize_single_line(&self.app.process, 128);
        self.app.window_title = redact_bounded(&self.app.window_title, 256);

        let mut secure_input = self.has_secure_input();
        let mut ids = BTreeSet::new();
        for element in &mut self.elements {
            if !ids.insert(element.id.clone()) {
                return Err(CoreError::InvalidContext(
                    "UI element IDs must be unique within a session.".to_owned(),
                ));
            }

            if element.is_password || element.private {
                secure_input = true;
                element.name = "Private field".to_owned();
                element.value = None;
                element.automation_id = None;
                element.private = true;
            } else {
                element.name = redact_bounded(&element.name, 80).replace('|', "/");
                element.value = element
                    .value
                    .take()
                    .map(|value| redact_bounded(&value, 160).replace('|', "/"));
                element.automation_id = element
                    .automation_id
                    .take()
                    .map(|value| redact_bounded(&value, 128).replace('|', "/"));
            }
            element.control_type =
                sanitize_single_line(&element.control_type, 32).replace('|', "/");
        }

        if secure_input {
            self.image = None;
            self.secure_input = true;
        }

        for item in &mut self.history {
            item.instruction = redact_bounded(&item.instruction, 240).replace('|', "/");
        }

        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> CoreResult<()> {
        if self.session_id.is_empty()
            || self.session_id.len() > 64
            || self.session_id.chars().any(char::is_control)
        {
            return Err(CoreError::InvalidContext(
                "Session ID is invalid.".to_owned(),
            ));
        }
        if self.transcript.chars().count() > MAX_TRANSCRIPT_CHARS {
            return Err(CoreError::ContentTooLarge);
        }
        if self.app.process.is_empty()
            || self.app.process.len() > 128
            || self.app.window_title.len() > 256
            || self.elements.len() > MAX_ELEMENTS
            || self.history.len() > 20
        {
            return Err(CoreError::InvalidContext(
                "Screen context exceeds a safe size limit.".to_owned(),
            ));
        }
        self.monitor
            .validate()
            .map_err(|_| CoreError::InvalidContext("Monitor geometry is invalid.".to_owned()))?;

        let mut ids = BTreeSet::new();
        for element in &self.elements {
            if !valid_element_id(&element.id)
                || !ids.insert(&element.id)
                || element.control_type.is_empty()
                || element.control_type.len() > 32
                || element.name.chars().count() > 80
                || element.rect.width <= 0
                || element.rect.height <= 0
                || element
                    .value
                    .as_ref()
                    .is_some_and(|v| v.chars().count() > 160)
                || element
                    .automation_id
                    .as_ref()
                    .is_some_and(|v| v.chars().count() > 128)
            {
                return Err(CoreError::InvalidContext(
                    "A UI element is invalid or exceeds its safe limit.".to_owned(),
                ));
            }
            if element.private && (element.name != "Private field" || element.value.is_some()) {
                return Err(CoreError::InvalidContext(
                    "Private UI fields must be blank before provider use.".to_owned(),
                ));
            }
        }

        if self.has_secure_input() && self.image.is_some() {
            return Err(CoreError::InvalidContext(
                "Screenshots are forbidden when secure input is present.".to_owned(),
            ));
        }

        if let Some(image) = &self.image {
            if image.mime != "image/jpeg"
                || image.width == 0
                || image.height == 0
                || image.width.max(image.height) > 1568
                || !image.scale_back.is_finite()
                || image.scale_back <= 0.0
                || image.base64.len() > MAX_IMAGE_BYTES * 2
            {
                return Err(CoreError::InvalidContext(
                    "Screenshot metadata is invalid or too large.".to_owned(),
                ));
            }
            let decoded = BASE64.decode(&image.base64).map_err(|_| {
                CoreError::InvalidContext("Screenshot is not valid base64.".to_owned())
            })?;
            if decoded.len() > MAX_IMAGE_BYTES {
                return Err(CoreError::ContentTooLarge);
            }
        }

        for item in &self.history {
            if item.step == 0
                || item.instruction.chars().count() > 240
                || item
                    .target_id
                    .as_ref()
                    .is_some_and(|id| !valid_element_id(id))
            {
                return Err(CoreError::InvalidContext(
                    "Session history is invalid.".to_owned(),
                ));
            }
        }

        Ok(())
    }

    pub fn compact_ui_list(&self) -> String {
        self.elements
            .iter()
            .map(|element| {
                let state = if element.private {
                    "private"
                } else if element.enabled {
                    "enabled"
                } else {
                    "disabled"
                };
                format!(
                    "{}|{}|{}|x={},y={},w={},h={}|{}",
                    element.id,
                    element.control_type,
                    element.name,
                    element.rect.x,
                    element.rect.y,
                    element.rect.width,
                    element.rect.height,
                    state
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub fn valid_element_id(id: &str) -> bool {
    let mut chars = id.chars();
    matches!(chars.next(), Some('e'))
        && matches!(chars.next(), Some(digit) if digit.is_ascii_digit())
        && chars.all(|c| c.is_ascii_digit())
        && id.len() <= 16
}

#[cfg(test)]
mod tests {
    use super::{AppInfo, CursorPosition, ScreenContext, UiElement};
    use crate::target::{MonitorGeometry, Rect};

    fn context() -> ScreenContext {
        ScreenContext {
            session_id: "s_test".to_owned(),
            transcript: "How do I attach my CV?".to_owned(),
            user_language: crate::language::Language::Urdu,
            app: AppInfo {
                process: "chrome.exe".to_owned(),
                window_title: "Compose - Gmail".to_owned(),
            },
            cursor: CursorPosition { x: 100, y: 100 },
            monitor: MonitorGeometry {
                left: 0,
                top: 0,
                width: 1920,
                height: 1080,
                scale: 1.0,
            },
            image: None,
            elements: vec![UiElement {
                id: "e1".to_owned(),
                control_type: "Button".to_owned(),
                name: "Attach files".to_owned(),
                rect: Rect::new(100, 100, 40, 40),
                enabled: true,
                value: None,
                automation_id: None,
                is_password: false,
                focused: false,
                private: false,
            }],
            truncated: false,
            history: vec![],
            secure_input: false,
        }
    }

    #[test]
    fn blanks_password_fields_and_refuses_to_keep_an_image() {
        let mut ctx = context();
        ctx.image = Some(super::ScreenshotContext {
            mime: "image/jpeg".to_owned(),
            width: 2,
            height: 2,
            scale_back: 1.0,
            base64: "/9j/".to_owned(),
        });
        ctx.elements[0].is_password = true;
        ctx.elements[0].name = "Password".to_owned();
        ctx.elements[0].value = Some("secret".to_owned());

        let sanitized = ctx.sanitize_for_provider().unwrap();
        assert!(sanitized.image.is_none());
        assert!(sanitized.secure_input);
        assert_eq!(sanitized.elements[0].name, "Private field");
        assert!(sanitized.elements[0].value.is_none());
    }

    #[test]
    fn private_elements_trigger_secure_input_without_password_metadata() {
        let mut ctx = context();
        ctx.elements[0].private = true;

        assert!(ctx.has_secure_input());
    }

    #[test]
    fn redacts_numeric_secrets_in_ui_text() {
        let mut ctx = context();
        ctx.elements[0].name = "CNIC 12345-6789012-3 code 482913".to_owned();
        let sanitized = ctx.sanitize_for_provider().unwrap();
        assert!(!sanitized.elements[0].name.contains("12345"));
        assert!(!sanitized.elements[0].name.contains("482913"));
    }

    #[test]
    fn redacts_complete_numbers_before_truncation() {
        let mut ctx = context();
        let card = "4111111111111111";
        ctx.transcript = format!("{}{card}", "a".repeat(super::MAX_TRANSCRIPT_CHARS - 10));
        ctx.elements[0].name = format!("{}{card}", "b".repeat(70));

        let sanitized = ctx.sanitize_for_provider().unwrap();

        assert!(!sanitized.transcript.contains("4111"));
        assert!(!sanitized.elements[0].name.contains("4111"));
        assert!(
            !sanitized
                .transcript
                .chars()
                .any(|character| character.is_ascii_digit())
        );
        assert!(
            !sanitized.elements[0]
                .name
                .chars()
                .any(|character| character.is_ascii_digit())
        );
    }
}
