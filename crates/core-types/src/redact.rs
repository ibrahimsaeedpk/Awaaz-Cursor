use std::sync::OnceLock;

use fancy_regex::Regex;

const REDACTED: &str = "[redacted]";

fn cnic_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?<!\d)\d{5}-\d{7}-\d(?!\d)").unwrap())
}

fn long_number_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?<!\d)(?:\d[ -]?){8,}\d(?!\d)").unwrap())
}

fn otp_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?<!\d)\d{4,8}(?!\d)").unwrap())
}

pub fn redact_sensitive_text(input: &str) -> String {
    let without_cnic = cnic_pattern().replace_all(input, REDACTED);
    let without_cards = long_number_pattern().replace_all(&without_cnic, REDACTED);
    otp_pattern()
        .replace_all(&without_cards, REDACTED)
        .into_owned()
}

pub fn sanitize_single_line(input: &str, max_len: usize) -> String {
    if max_len == 0 {
        return String::new();
    }

    let mut output = String::with_capacity(input.len().min(max_len));
    let mut was_space = false;
    let mut length = 0;

    for ch in input.chars() {
        let ch = if ch.is_control() { ' ' } else { ch };
        if ch.is_whitespace() {
            if !was_space {
                output.push(' ');
            }
            was_space = true;
        } else {
            output.push(ch);
            was_space = false;
        }
        length += 1;
        if length >= max_len {
            break;
        }
    }

    output.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::redact_sensitive_text;

    #[test]
    fn redacts_cnic_card_and_otp_patterns() {
        let input = "CNIC 12345-6789012-3 card 4111 1111 1111 1111 code 482913";
        let output = redact_sensitive_text(input);
        assert!(!output.contains("12345-6789012-3"));
        assert!(!output.contains("4111 1111 1111 1111"));
        assert!(!output.contains("482913"));
        assert_eq!(output.matches("[redacted]").count(), 3);
    }

    #[test]
    fn preserves_ordinary_ui_text() {
        assert_eq!(
            redact_sensitive_text("Attach files and choose Save as PDF"),
            "Attach files and choose Save as PDF"
        );
        assert_eq!(
            redact_sensitive_text("There are 123 pages in this document."),
            "There are 123 pages in this document."
        );
    }

    #[test]
    fn redacts_phone_account_and_long_numeric_identifiers() {
        for input in [
            "Call 0300-1234567",
            "Account 123456789",
            "Reference 12345678901234567890",
        ] {
            let output = redact_sensitive_text(input);
            assert_eq!(output.matches("[redacted]").count(), 1, "{input}");
            assert!(
                !output.chars().any(|character| character.is_ascii_digit()),
                "{output}"
            );
        }
    }
}
