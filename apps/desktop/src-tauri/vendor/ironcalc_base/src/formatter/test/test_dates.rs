// This file has been modified by GlassWork Enterprises Inc. relative to
// upstream IronCalc Base 0.8.3. It adds a test for case-insensitive date
// tokens; see ../../../PATCHES.md (patch 4).
// Redistributed under the MIT license, elected from upstream's
// "MIT OR Apache-2.0" offer.

#![allow(clippy::unwrap_used)]
#![allow(clippy::expect_used)]

use crate::{
    formatter::format::format_number,
    locale::{get_locale, Locale},
};

fn get_default_locale() -> &'static Locale {
    get_locale("de").unwrap()
}

#[test]
fn simple_test() {
    let locale = get_default_locale();
    let b = format_number(46015.0, "m.d.yy", locale);
    assert_eq!(b.text, "12.24.25");
}

#[test]
fn date_time_tokens_ignore_case_but_literals_keep_their_case() {
    let locale = get_default_locale();
    for code in ["YYYY/MM/DD", "YyYy/Mm/Dd"] {
        let formatted = format_number(46015.0, code, locale);
        assert_eq!(formatted.text, "2025/12/24", "{code}");
    }
    let formatted = format_number(46015.5, "YYYY/MM/DD HH:MM:SS", locale);
    assert_eq!(formatted.text, "2025/12/24 12:00:00");
    let formatted = format_number(46015.0, r#""YyMmDd" \Y YYYY/MM/DD"#, locale);
    assert_eq!(formatted.text, "YyMmDd Y 2025/12/24");
}
