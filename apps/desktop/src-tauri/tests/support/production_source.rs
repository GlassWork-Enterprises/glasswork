//! The one reader of "what ships" for every lock that scans Rust source.
//!
//! A lock that keeps only the text before a file's first `#[cfg(test)]`
//! stops reading at the first test-only import or helper, which in a large
//! file is a few lines in: the rest of the file is then never checked. This
//! reader removes each `#[cfg(test)]` item and keeps everything else.
#![allow(dead_code)]

pub fn indentation(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// `name` when `line` declares an out-of-line module: `mod name;`.
pub fn declared_module(line: &str) -> Option<&str> {
    let declaration = line.trim().strip_suffix(';')?;
    let (visibility, name) = declaration.rsplit_once("mod ")?;
    let visibility = visibility.trim();
    let is_visibility = visibility.is_empty() || visibility.starts_with("pub");
    let is_name = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    (is_visibility && is_name).then_some(name)
}

/// One `#[cfg(test)]` item: the lines it spans and, when it is an
/// out-of-line module, the file or directory that holds it.
pub struct TestItem {
    pub last_line: usize,
    pub module: Option<(String, Option<String>)>,
}

/// Reads the item that the `#[cfg(test)]` on `lines[start]` gates.
///
/// The end of a braced item is found by indentation, not by counting braces:
/// rustfmt (a CI gate) closes an item at the indentation it opened at, while
/// braces inside string and character literals would miscount.
pub fn test_item(lines: &[&str], start: usize, file: &str) -> TestItem {
    let mut first = start + 1;
    let mut path_attribute = None;
    while lines
        .get(first)
        .is_some_and(|line| line.trim().starts_with("#["))
    {
        if let Some(rest) = lines[first].trim().strip_prefix("#[path = \"") {
            path_attribute = rest.strip_suffix("\"]").map(str::to_string);
        }
        first += 1;
    }
    let opening = lines
        .get(first)
        .unwrap_or_else(|| panic!("{file}:{}: #[cfg(test)] gates nothing", start + 1));
    if let Some(name) = declared_module(opening) {
        return TestItem {
            last_line: first,
            module: Some((name.to_string(), path_attribute)),
        };
    }
    if opening.trim_end().ends_with(';') {
        return TestItem {
            last_line: first,
            module: None,
        };
    }
    let indent = indentation(opening);
    let closes = |line: &&str| {
        line.strip_prefix(indent)
            .is_some_and(|rest| matches!(rest.trim_end(), "}" | "};" | "];" | ");"))
    };
    let length = lines[first..].iter().position(closes).unwrap_or_else(|| {
        panic!(
            "{file}:{}: could not find where this test item ends",
            first + 1
        )
    });
    TestItem {
        last_line: first + length,
        module: None,
    }
}

/// `source` without its `#[cfg(test)]` items. Line breaks are kept, so a
/// line number in the result is a line number in the file.
pub fn production_source(source: &str, file: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let mut kept = Vec::with_capacity(lines.len());
    let mut index = 0;
    while index < lines.len() {
        if lines[index].trim() == "#[cfg(test)]" {
            let last = test_item(&lines, index, file).last_line;
            kept.extend(std::iter::repeat_n("", last + 1 - index));
            index = last + 1;
            continue;
        }
        kept.push(lines[index]);
        index += 1;
    }
    kept.join("\n")
}

#[cfg(test)]
mod reader_tests {
    use super::production_source;

    #[test]
    fn keeps_production_code_after_an_early_test_item() {
        let source = "use a;\n#[cfg(test)]\nuse test_only;\nfn shipped() {}\n\
                      #[cfg(test)]\nfn helper() {\n    hidden();\n}\nfn also_shipped() {}\n\
                      #[cfg(test)]\nmod tests {\n    fn t() {}\n}\n";
        let production = production_source(source, "fixture.rs");
        assert!(production.contains("fn shipped()"));
        assert!(production.contains("fn also_shipped()"));
        for hidden in ["test_only", "hidden()", "fn t()"] {
            assert!(!production.contains(hidden), "{hidden}");
        }
        let line_of = |text: &str| text.lines().position(|line| line == "fn also_shipped() {}");
        assert_eq!(line_of(&production), line_of(source), "line numbers hold");
    }
}
