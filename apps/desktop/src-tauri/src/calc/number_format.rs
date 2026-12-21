//! Engine-owned spreadsheet number formatting.
//!
//! IronCalc types stop here. Renderers submit only an engine-neutral number
//! and an Excel-compatible format code and receive either rendered text or
//! `None` when the engine rejects the code.

use ironcalc_base::{
    formatter::{
        format::format_number,
        lexer::{Lexer, Token},
    },
    locale::get_default_locale,
};

pub fn format_number_with_code(value: f64, code: &str) -> Option<String> {
    if let Some(formatted) = format_general_with_literals(value, code) {
        return Some(formatted);
    }
    let formatted = format_number(value, code, get_default_locale());
    formatted.error.is_none().then_some(formatted.text)
}

/// IronCalc's General parser returns before retaining surrounding literals.
/// Reuse its lexer and numeric rendering for that gap; all other codes keep
/// the existing formatter. General precision/exponent limits are unchanged.
/// The engine's warm display (`IronCalcEngine::formatted_value`) calls this
/// too, so cold and warm cells render the same text, and the display
/// adapter (spreadsheet/render/display.rs) renders the stored number with it
/// instead of re-formatting that engine text.
pub fn format_general_with_literals(value: f64, code: &str) -> Option<String> {
    if code.eq_ignore_ascii_case("general")
        || !code
            .as_bytes()
            .windows(b"general".len())
            .any(|token| token.eq_ignore_ascii_case(b"general"))
    {
        return None;
    }
    let mut lexer = Lexer::new(code);
    let mut sections = vec![Vec::new()];
    loop {
        match lexer.next_token() {
            Token::EOF => break,
            Token::Separator if sections.len() < 4 => sections.push(Vec::new()),
            Token::Separator | Token::ILLEGAL | Token::Condition(..) => return None,
            token => sections.last_mut()?.push(token),
        }
    }
    let index = if value < 0.0 && sections.len() > 1 {
        1
    } else if value == 0.0 && sections.len() > 2 {
        2
    } else {
        0
    };
    let section = &sections[index];
    if !section.iter().any(|token| matches!(token, Token::General)) {
        return None;
    }
    let magnitude = if index == 1 { value.abs() } else { value };
    let number = format_number(magnitude, "General", get_default_locale());
    if number.error.is_some() {
        return None;
    }
    let mut output = String::new();
    for token in section {
        match token {
            Token::General => output.push_str(&number.text),
            Token::Text(text) => output.push_str(text),
            Token::Literal(character) | Token::Currency(character) => output.push(*character),
            Token::Color(_) | Token::Ghost(_) | Token::Spacer(_) => {}
            _ => return None,
        }
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_negative_percent_keeps_its_sign() {
        assert_eq!(
            format_number_with_code(-0.001, "0.0%"),
            Some("-0.1%".into())
        );
        assert_eq!(
            format_number_with_code(-0.0009, "0.0%"),
            Some("-0.1%".into())
        );
    }

    #[test]
    fn general_literals_keep_the_substrates_numeric_precision_policy() {
        for value in [1e-10, 1e20] {
            let plain = format_number_with_code(value, "General").unwrap();
            assert_eq!(
                format_number_with_code(value, "General\" units\""),
                Some(format!("{plain} units"))
            );
        }
    }

    #[test]
    fn text_only_sections_render_their_literals() {
        // A selected section without a General token falls back to IronCalc's
        // base formatter, which renders the section's literals: Excel shows
        // `zero` (not `0`) for the zero section of `General;General;"zero"`.
        assert_eq!(
            format_number_with_code(0.0, "General;General;\"zero\""),
            Some("zero".to_string())
        );
        assert_eq!(
            format_number_with_code(-1.0, "General;\"N/A\""),
            Some("N/A".to_string())
        );
    }
}
