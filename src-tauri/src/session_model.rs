use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use awaaz_core_types::context::MAX_TRANSCRIPT_CHARS;
use awaaz_core_types::language::Language;
use awaaz_core_types::target::{MonitorGeometry, Rect};

const MAX_QUESTION_CHARS: usize = MAX_TRANSCRIPT_CHARS;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionPhase {
    Idle,
    Listening,
    Transcribing,
    Thinking,
    Guiding,
    Waiting,
    Done,
    Cancelled,
    Error,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionOutcome {
    Completed,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionHistoryEntry {
    pub session_id: String,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub question: String,
    pub answer: String,
    pub summary: String,
    pub steps: Vec<String>,
    pub outcome: SessionOutcome,
    pub steps_completed: u16,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshot {
    pub session_id: Option<String>,
    pub phase: SessionPhase,
    pub language: Language,
    pub transcript: String,
    pub summary: String,
    pub caption: String,
    pub step: u16,
    pub total_steps: u16,
    pub can_advance: bool,
    pub can_back: bool,
    pub can_repeat: bool,
    pub can_cancel: bool,
    pub can_retry: bool,
    pub paused: bool,
    pub error: Option<String>,
    pub history: Vec<SessionHistoryEntry>,
}

impl SessionSnapshot {
    pub fn set_waiting_step(&mut self, step: u16, total_steps: u16, can_back: bool) {
        self.step = step;
        self.total_steps = total_steps;
        self.can_advance = true;
        self.can_back = can_back;
        self.can_repeat = true;
        self.can_retry = true;
        self.can_cancel = !self.paused;
    }

    pub fn idle(language: Language, paused: bool) -> Self {
        Self {
            session_id: None,
            phase: SessionPhase::Idle,
            language,
            transcript: String::new(),
            summary: String::new(),
            caption: String::new(),
            step: 0,
            total_steps: 0,
            can_advance: false,
            can_back: false,
            can_repeat: false,
            can_cancel: false,
            can_retry: false,
            paused,
            error: None,
            history: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayState {
    pub visible: bool,
    pub phase: SessionPhase,
    pub monitor: MonitorGeometry,
    pub cursor: [i32; 2],
    pub target: Option<[i32; 4]>,
    pub caption: String,
    pub language: Language,
    pub step: u16,
    pub total_steps: u16,
    pub dim: bool,
    pub caption_size: u8,
}

impl OverlayState {
    pub fn new(
        snapshot: &SessionSnapshot,
        monitor: MonitorGeometry,
        cursor: (i32, i32),
        target: Option<Rect>,
        dim: bool,
        caption_size: u8,
    ) -> Self {
        Self {
            visible: !matches!(snapshot.phase, SessionPhase::Idle),
            phase: snapshot.phase,
            monitor,
            cursor: [cursor.0, cursor.1],
            target: target.map(|rect| [rect.x, rect.y, rect.width, rect.height]),
            caption: snapshot.caption.clone(),
            language: snapshot.language,
            step: snapshot.step,
            total_steps: snapshot.total_steps,
            dim,
            caption_size,
        }
    }
}

#[derive(Debug)]
pub struct SessionHistory(VecDeque<SessionHistoryEntry>);

impl SessionHistory {
    pub fn new() -> Self {
        Self(VecDeque::with_capacity(20))
    }

    pub fn push(&mut self, entry: SessionHistoryEntry) {
        while self.0.len() >= 20 {
            self.0.pop_front();
        }
        self.0.push_back(entry);
    }

    pub fn entries(&self) -> Vec<SessionHistoryEntry> {
        self.0.iter().cloned().collect()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

pub fn normalize_question(input: &str) -> Result<String, String> {
    let normalized = input.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return Err("Enter a question before asking for help.".to_owned());
    }
    if normalized.chars().count() > MAX_QUESTION_CHARS || normalized.chars().any(char::is_control) {
        return Err("The question exceeds the safe size limit.".to_owned());
    }
    Ok(normalized)
}

pub fn error_message(error: &str, language: Language) -> String {
    if error == "Awaaz Cursor cannot capture a private or protected screen." {
        return blocked_screen_message(language).to_owned();
    }
    if error.is_empty() || error.len() > 300 || error.chars().any(char::is_control) {
        return generic_error(language).to_owned();
    }
    error.to_owned()
}

pub fn generic_error(language: Language) -> &'static str {
    match language {
        Language::Urdu => "کچھ غلط ہو گیا۔ دوبارہ کوشش کریں۔",
        Language::English => "Something went wrong. Please try again.",
        Language::RomanUrdu => "Kuch ghalat ho gaya. Dobara koshish karein.",
    }
}

pub fn blocked_screen_message(language: Language) -> &'static str {
    match language {
        Language::Urdu => "یہ محفوظ اسکرین ہے۔ میں اس پر مدد نہیں کر سکتا۔",
        Language::English => "This is a protected screen. I cannot help here.",
        Language::RomanUrdu => "Ye mehfooz screen hai. Main is par madad nahi kar sakta.",
    }
}

pub fn private_screen_message(language: Language) -> &'static str {
    match language {
        Language::Urdu => "پاس ورڈ والی اسکرین پر تصویر نہیں بھیجی جاتی۔",
        Language::English => "Screenshots are not sent when a password field is present.",
        Language::RomanUrdu => "Password wali screen par tasveer nahi bheji jati.",
    }
}

pub fn retry_question(text: &str) -> bool {
    let normalized = text.trim().to_ascii_lowercase();
    [
        "not this",
        "that's wrong",
        "wrong target",
        "یہ نہیں",
        "غلط جگہ",
    ]
    .iter()
    .any(|phrase| normalized == *phrase)
}

pub fn status_text(phase: SessionPhase, language: Language) -> &'static str {
    match (phase, language) {
        (SessionPhase::Listening, Language::Urdu) => "سن رہا ہوں…",
        (SessionPhase::Listening, Language::English) => "Listening…",
        (SessionPhase::Listening, Language::RomanUrdu) => "Sun raha hoon…",
        (SessionPhase::Transcribing | SessionPhase::Thinking, Language::Urdu) => "سوچ رہا ہوں…",
        (SessionPhase::Transcribing | SessionPhase::Thinking, Language::English) => "Thinking…",
        (SessionPhase::Transcribing | SessionPhase::Thinking, Language::RomanUrdu) => {
            "Soch raha hoon…"
        }
        (SessionPhase::Done, Language::Urdu) => "ہو گیا",
        (SessionPhase::Done, Language::English) => "Done",
        (SessionPhase::Done, Language::RomanUrdu) => "Ho gaya",
        (SessionPhase::Cancelled, Language::Urdu) => "منسوخ",
        (SessionPhase::Cancelled, Language::English) => "Cancelled",
        (SessionPhase::Cancelled, Language::RomanUrdu) => "Cancel ho gaya",
        (_, Language::Urdu) => "کچھ غلط ہو گیا",
        (_, Language::English) => "Something went wrong",
        (_, Language::RomanUrdu) => "Kuch ghalat ho gaya",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_steps_enable_all_manual_controls() {
        let mut snapshot = SessionSnapshot::idle(Language::Urdu, false);
        assert!(!snapshot.can_advance);
        assert!(!snapshot.can_repeat);
        assert!(!snapshot.can_retry);

        snapshot.phase = SessionPhase::Waiting;
        snapshot.set_waiting_step(2, 4, true);

        assert_eq!(snapshot.step, 2);
        assert_eq!(snapshot.total_steps, 4);
        assert!(snapshot.can_advance);
        assert!(snapshot.can_back);
        assert!(snapshot.can_repeat);
        assert!(snapshot.can_retry);
        assert!(snapshot.can_cancel);
    }

    #[test]
    fn typed_questions_are_bounded_and_single_spaced() {
        assert_eq!(
            normalize_question("  where   is Start? ").unwrap(),
            "where is Start?"
        );
        assert!(normalize_question("   ").is_err());
        assert!(normalize_question(&"a".repeat(MAX_QUESTION_CHARS + 1)).is_err());
        assert!(normalize_question("hello\u{0007}").is_err());
    }

    #[test]
    fn history_is_in_memory_and_bounded_to_twenty() {
        let mut history = SessionHistory::new();
        for index in 0..25 {
            history.push(SessionHistoryEntry {
                session_id: format!("s{index}"),
                started_at_ms: 0,
                ended_at_ms: 1,
                question: "q".to_owned(),
                answer: "a".to_owned(),
                summary: "s".to_owned(),
                steps: vec!["first".to_owned()],
                outcome: SessionOutcome::Completed,
                steps_completed: 1,
            });
        }
        let entries = history.entries();
        assert_eq!(entries.len(), 20);
        assert_eq!(entries[0].session_id, "s5");
        assert_eq!(entries[19].session_id, "s24");
        assert_eq!(entries[19].answer, "a");
        assert_eq!(entries[19].steps, ["first"]);
    }

    #[test]
    fn rejects_bounded_retry_phrases_only() {
        assert!(retry_question("Not this"));
        assert!(retry_question("یہ نہیں"));
        assert!(!retry_question("do not click this"));
    }

    #[test]
    fn errors_never_expose_unbounded_or_control_text() {
        assert_eq!(
            error_message("bad\nurl", Language::English),
            generic_error(Language::English)
        );
        assert_eq!(
            error_message("safe provider error", Language::English),
            "safe provider error"
        );
    }
}
