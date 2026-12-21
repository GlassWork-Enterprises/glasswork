//! Deterministic saved list labels, independent of browser counters and pagination.
//! OOXML lvlRestart is one-based; startOverride applies initially and on restart.
use std::collections::HashMap;

use quick_xml::{events::Event, Reader};

use super::{
    attribute, package::Package, styles::ParagraphStyles, wml, DocxListLabel, DocxParagraph,
};

#[derive(Clone)]
struct Level {
    start: u32,
    format: String,
    text: String,
    suffix: String,
    restart: Option<usize>,
    legal: bool,
    /// `w:rPr/w:lang/@w:val` of the level: the language of its label run,
    /// over the paragraph mark's.
    language: Option<String>,
}
impl Default for Level {
    fn default() -> Self {
        Self {
            start: 1,
            format: "decimal".into(),
            text: "%1.".into(),
            suffix: "tab".into(),
            restart: None,
            legal: false,
            language: None,
        }
    }
}
#[derive(Default)]
struct Instance {
    abstract_id: String,
    overrides: HashMap<usize, Level>,
    starts: HashMap<usize, u32>,
}
#[derive(Default)]
struct Numbering {
    definitions: HashMap<String, HashMap<usize, Level>>,
    instances: HashMap<String, Instance>,
}
impl Numbering {
    fn parse(xml: &str) -> Result<Self, String> {
        let mut result = Self::default();
        let mut reader = Reader::from_str(xml);
        let mut path = Vec::new();
        let mut abstract_id = None;
        let mut num_id = None;
        let mut override_level = None;
        let mut level: Option<(usize, Level)> = None;
        loop {
            let event = reader
                .read_event()
                .map_err(|e| format!("Invalid numbering.xml: {e}"))?;
            let empty = matches!(&event, Event::Empty(_));
            match event {
                Event::Start(element) | Event::Empty(element) => {
                    let name = super::wml::local_name(element.name().as_ref());
                    let val = attribute(&element, b"val")?;
                    match name.as_str() {
                        "abstractNum" if path == ["numbering"] => {
                            abstract_id = attribute(&element, b"abstractNumId")?;
                        }
                        "num" if path == ["numbering"] => {
                            num_id = attribute(&element, b"numId")?;
                            if let Some(id) = &num_id {
                                result.instances.entry(id.clone()).or_default();
                            }
                        }
                        "abstractNumId" if path == ["numbering", "num"] => {
                            if let Some(instance) =
                                num_id.as_ref().and_then(|id| result.instances.get_mut(id))
                            {
                                instance.abstract_id = val.unwrap_or_default();
                            }
                        }
                        "lvlOverride" if path == ["numbering", "num"] => {
                            override_level = attribute(&element, b"ilvl")?
                                .and_then(|v| v.parse::<usize>().ok())
                                .filter(|v| *v < 9);
                        }
                        "startOverride" if path == ["numbering", "num", "lvlOverride"] => {
                            if let (Some(instance), Some(index), Some(start)) = (
                                num_id.as_ref().and_then(|id| result.instances.get_mut(id)),
                                override_level,
                                val.and_then(|v| v.parse().ok()),
                            ) {
                                instance.starts.insert(index, start);
                            }
                        }
                        "lvl"
                            if path == ["numbering", "abstractNum"]
                                || path == ["numbering", "num", "lvlOverride"] =>
                        {
                            level = attribute(&element, b"ilvl")?
                                .and_then(|v| v.parse::<usize>().ok())
                                .filter(|v| *v < 9)
                                .map(|index| {
                                    (
                                        index,
                                        Level {
                                            text: format!("%{}.", index + 1),
                                            ..Level::default()
                                        },
                                    )
                                });
                        }
                        "lang" if path.ends_with(&["lvl".to_string(), "rPr".to_string()]) => {
                            if let Some((_, current)) = &mut level {
                                current.language = val;
                            }
                        }
                        _ if path.last().map(String::as_str) == Some("lvl") => {
                            if let Some((_, current)) = &mut level {
                                match name.as_str() {
                                    "start" => {
                                        current.start =
                                            val.and_then(|v| v.parse().ok()).unwrap_or(1)
                                    }
                                    "numFmt" => current.format = val.unwrap_or_default(),
                                    "lvlText" => current.text = val.unwrap_or_default(),
                                    "suff" => current.suffix = val.unwrap_or_else(|| "tab".into()),
                                    "lvlRestart" => {
                                        current.restart = val.and_then(|v| v.parse().ok())
                                    }
                                    "isLgl" => {
                                        current.legal =
                                            !matches!(val.as_deref(), Some("0" | "false" | "off"))
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                    if !empty {
                        path.push(name);
                    }
                }
                Event::End(element) => {
                    match element.local_name().as_ref() {
                        b"lvl" => {
                            if let Some((index, definition)) = level.take() {
                                if let (Some(id), Some(target)) = (&num_id, override_level) {
                                    result
                                        .instances
                                        .entry(id.clone())
                                        .or_default()
                                        .overrides
                                        .insert(target, definition);
                                } else if let Some(id) = &abstract_id {
                                    result
                                        .definitions
                                        .entry(id.clone())
                                        .or_default()
                                        .insert(index, definition);
                                }
                            }
                        }
                        b"abstractNum" => abstract_id = None,
                        b"num" => num_id = None,
                        b"lvlOverride" => override_level = None,
                        _ => {}
                    }
                    path.pop();
                }
                Event::Eof if !path.is_empty() => {
                    return Err("Invalid numbering.xml: unclosed elements".into())
                }
                Event::Eof => break,
                _ => {}
            }
        }
        Ok(result)
    }
    fn level(&self, id: &str, index: usize) -> Option<Level> {
        let instance = self.instances.get(id)?;
        let mut result = instance
            .overrides
            .get(&index)
            .or_else(|| self.definitions.get(&instance.abstract_id)?.get(&index))?
            .clone();
        if let Some(start) = instance.starts.get(&index) {
            result.start = *start;
        }
        Some(result)
    }
    /// The label of a paragraph at level `index`. `language` gives the
    /// language of the paragraph's mark; it is asked only when a format
    /// spells the number in the label run's language and the level itself
    /// names none.
    fn label(
        &self,
        id: &str,
        index: usize,
        counters: &mut [Option<u32>; 9],
        language: &mut dyn FnMut() -> Result<Option<String>, String>,
    ) -> DocxListLabel {
        let mut result = DocxListLabel {
            level: index,
            text: None,
            suffix: "tab".into(),
            format: String::new(),
            warning: None,
        };
        let Some(level) = self.level(id, index).filter(|_| index < 9) else {
            result.warning = Some(
                "List definition is missing or unsupported; using the renderer's saved layout."
                    .into(),
            );
            return result;
        };
        result.suffix = level.suffix;
        result.format = level.format.clone();
        let current = counters[index].map_or(Some(level.start), |value| value.checked_add(1));
        counters[index] = current;
        for (child, counter) in counters.iter_mut().enumerate().skip(index + 1) {
            if let Some(definition) = self.level(id, child) {
                if definition.restart.unwrap_or(child) == index + 1 {
                    *counter = None;
                }
            }
        }
        let mut text = String::new();
        let mut pattern = level.text.chars().peekable();
        while let Some(ch) = pattern.next() {
            if ch == '%' && pattern.peek().is_some_and(|c| ('1'..='9').contains(c)) {
                let reference = pattern.next().unwrap() as usize - '1' as usize;
                // A placeholder from a deeper level is ignored by Word.
                if reference > index {
                    continue;
                }
                let Some(definition) = self.level(id, reference) else {
                    result.warning = Some("List label references a missing level.".into());
                    return result;
                };
                let value = counters[reference].unwrap_or(definition.start);
                let format = if level.legal {
                    "decimal"
                } else {
                    &definition.format
                };
                let number = match format_number(value, format) {
                    Ok(Formatted::Text(number)) => number,
                    Ok(Formatted::Plain { text, warning }) => {
                        result.warning.get_or_insert(warning);
                        text
                    }
                    Ok(Formatted::English(number)) => {
                        let language = match level.language.clone() {
                            Some(language) => Ok(Some(language)),
                            None => language(),
                        };
                        match language {
                            Ok(Some(tag)) if is_english(&tag) => number,
                            Ok(None) => {
                                result.warning.get_or_insert(format!(
                                    "List number format '{format}' is spelled in the label's \
                                     language, which the document does not declare; it reads \
                                     in English."
                                ));
                                number
                            }
                            Ok(Some(tag)) => {
                                result.warning = Some(format!(
                                    "List number format '{format}' is spelled in the label's \
                                     language ({tag}); GlassDocx spells English only, so it is \
                                     preserved but not calculated."
                                ));
                                return result;
                            }
                            Err(error) => {
                                result.warning = Some(error);
                                return result;
                            }
                        }
                    }
                    Err(warning) => {
                        result.warning = Some(warning);
                        return result;
                    }
                };
                text.push_str(&number);
            } else {
                // Word's common Symbol bullet is a private-use glyph, not text.
                text.push(if level.format == "bullet" && ch == '\u{f0b7}' {
                    '•'
                } else {
                    ch
                });
            }
        }
        if current.is_none() {
            result.warning = Some("List counter exceeds the supported range.".into());
        } else {
            result.text = Some(if level.format == "none" {
                String::new()
            } else {
                text
            });
        }
        result
    }
}

/// One counter written in its level's number format.
#[derive(Debug, PartialEq, Eq)]
enum Formatted {
    /// The label in every language.
    Text(String),
    /// ECMA-376 spells this in the label run's language; this is English.
    English(String),
    /// The plain number where readers differ; the warning says so.
    Plain { text: String, warning: String },
}

/// Past 100, English spellings differ by variant ("one hundred and one" in
/// en-GB, "one hundred one" in en-US), so `cardinalText` and `ordinalText`
/// are calculated only up to it.
const SPELLED_MAX: u32 = 100;
/// A `chicago` label repeats one symbol once per four counts; past 1,000
/// (250 symbols) it is not calculated, so a hostile start value cannot
/// make the reader build an enormous label.
const CHICAGO_MAX: u32 = 1000;
/// `decimalEnclosedCircle` and `decimalEnclosedParen` have a glyph for 1 to
/// 20 (U+2460 and U+2474 onward); ECMA-376 lets a reader write larger
/// numbers plainly.
const ENCLOSED_MAX: u32 = 20;

/// `value` in the ECMA-376 number format `format`, or why it is preserved
/// but not calculated.
fn format_number(value: u32, format: &str) -> Result<Formatted, String> {
    let only = |band: &str| {
        format!(
            "List number format '{format}' is calculated only for {band}; this label is \
             preserved but not calculated."
        )
    };
    let enclosed = |first: u32| match (1..=ENCLOSED_MAX)
        .contains(&value)
        .then(|| char::from_u32(first + value - 1))
        .flatten()
    {
        Some(glyph) => Formatted::Text(glyph.into()),
        None => Formatted::Plain {
            text: value.to_string(),
            warning: format!(
                "List number format '{format}' encloses only 1 to {ENCLOSED_MAX}; this number \
                 reads as plain digits, and other readers may enclose it."
            ),
        },
    };
    let text = match format {
        "decimal" => value.to_string(),
        "decimalZero" => format!("{value:02}"),
        "none" => String::new(),
        "upperLetter" | "lowerLetter" if value > 0 => {
            let mut digits = Vec::new();
            let mut remaining = value;
            while remaining > 0 {
                remaining -= 1;
                digits.push((b'A' + (remaining % 26) as u8) as char);
                remaining /= 26;
            }
            let label: String = digits.into_iter().rev().collect();
            if format == "lowerLetter" {
                label.to_lowercase()
            } else {
                label
            }
        }
        "upperRoman" | "lowerRoman" if (1..=3999).contains(&value) => {
            let mut remaining = value;
            let mut label = String::new();
            for (number, token) in [
                (1000, "M"),
                (900, "CM"),
                (500, "D"),
                (400, "CD"),
                (100, "C"),
                (90, "XC"),
                (50, "L"),
                (40, "XL"),
                (10, "X"),
                (9, "IX"),
                (5, "V"),
                (4, "IV"),
                (1, "I"),
            ] {
                while remaining >= number {
                    label.push_str(token);
                    remaining -= number;
                }
            }
            if format == "lowerRoman" {
                label.to_lowercase()
            } else {
                label
            }
        }
        "ordinal" if value > 0 => {
            let suffix = match (value % 100, value % 10) {
                (11..=13, _) => "th",
                (_, 1) => "st",
                (_, 2) => "nd",
                (_, 3) => "rd",
                _ => "th",
            };
            return Ok(Formatted::English(format!("{value}{suffix}")));
        }
        "ordinal" => return Err(only("1 and above")),
        "cardinalText" | "ordinalText" if (1..=SPELLED_MAX).contains(&value) => {
            return Ok(Formatted::English(spell(value, format == "ordinalText")));
        }
        "cardinalText" | "ordinalText" => return Err(only(&format!("1 to {SPELLED_MAX}"))),
        "chicago" if (1..=CHICAGO_MAX).contains(&value) => {
            ["*", "†", "‡", "§"][(value - 1) as usize % 4].repeat((value as usize - 1) / 4 + 1)
        }
        "chicago" => return Err(only(&format!("1 to {CHICAGO_MAX}"))),
        "decimalEnclosedCircle" => return Ok(enclosed(0x2460)),
        "decimalEnclosedParen" => return Ok(enclosed(0x2474)),
        "decimalFullWidth" => value
            .to_string()
            .chars()
            .map(|digit| {
                digit
                    .to_digit(10)
                    .and_then(|digit| char::from_u32(0xFF10 + digit))
                    .unwrap_or(digit)
            })
            .collect(),
        // Upper case, as Word's own `\* Hex` field switch writes 458 as 1CA.
        "hex" => format!("{value:X}"),
        _ => {
            return Err(format!(
                "List number format '{format}' is preserved but not calculated."
            ))
        }
    };
    Ok(Formatted::Text(text))
}

/// English words for 1 to 100 with the first letter capitalised, as list
/// labels begin: "Twenty-one", "Twenty-first", "One hundred".
fn spell(value: u32, ordinal: bool) -> String {
    const ONES: [&str; 20] = [
        "",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const ONES_ORDINAL: [&str; 20] = [
        "",
        "first",
        "second",
        "third",
        "fourth",
        "fifth",
        "sixth",
        "seventh",
        "eighth",
        "ninth",
        "tenth",
        "eleventh",
        "twelfth",
        "thirteenth",
        "fourteenth",
        "fifteenth",
        "sixteenth",
        "seventeenth",
        "eighteenth",
        "nineteenth",
    ];
    const TENS: [&str; 10] = [
        "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    const TENS_ORDINAL: [&str; 10] = [
        "",
        "",
        "twentieth",
        "thirtieth",
        "fortieth",
        "fiftieth",
        "sixtieth",
        "seventieth",
        "eightieth",
        "ninetieth",
    ];
    let (ones, tens) = if ordinal {
        (ONES_ORDINAL, TENS_ORDINAL)
    } else {
        (ONES, TENS)
    };
    let words = match value {
        100 if ordinal => "one hundredth".to_string(),
        100 => "one hundred".to_string(),
        0..=19 => ones[value as usize].to_string(),
        _ if value.is_multiple_of(10) => tens[value as usize / 10].to_string(),
        _ => format!(
            "{}-{}",
            TENS[value as usize / 10],
            ones[value as usize % 10]
        ),
    };
    let mut letters = words.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// A BCP 47 tag whose primary language is English (`en`, `en-GB`, …).
fn is_english(tag: &str) -> bool {
    tag.split(['-', '_'])
        .next()
        .is_some_and(|primary| primary.eq_ignore_ascii_case("en"))
}

/// Each paragraph's mark language (`w:pPr/w:rPr/w:lang/@w:val`) in `part`,
/// in reader order. `expected` is how many paragraphs the reader found
/// there; a walk that finds another count refuses rather than guess.
fn mark_languages(
    package: &Package,
    part: &str,
    expected: usize,
) -> Result<Vec<Option<String>>, String> {
    let xml = package.xml(part)?;
    let spans = wml::paragraph_spans(xml)?;
    if spans.len() != expected {
        return Err(format!(
            "List label language: the paragraph mapping diverged in {part}."
        ));
    }
    let child = |xml: &str, name: &str| -> Result<Option<(usize, usize)>, String> {
        Ok(wml::child_spans(xml)?
            .into_iter()
            .find(|child| child.name == name)
            .map(|child| (child.span.start, child.span.end)))
    };
    spans
        .iter()
        .map(|span| {
            let paragraph = &xml[span.start..span.end];
            let Some((start, end)) = child(paragraph, "pPr")? else {
                return Ok(None);
            };
            let properties = &paragraph[start..end];
            let Some((start, end)) = child(properties, "rPr")? else {
                return Ok(None);
            };
            let mark = &properties[start..end];
            let Some((start, end)) = child(mark, "lang")? else {
                return Ok(None);
            };
            match Reader::from_str(&mark[start..end]).read_event() {
                Ok(Event::Start(element) | Event::Empty(element)) => attribute(&element, b"val"),
                _ => Ok(None),
            }
        })
        .collect()
}

/// Refuse to put a paragraph at `level` of list `num_id` unless the list
/// defines that level, in its abstract definition or an override: Word
/// draws an undefined level as it pleases, so the core never writes one.
pub(super) fn require_level(package: &Package, num_id: &str, level: usize) -> Result<(), String> {
    let numbering = if package.has_part("word/numbering.xml") {
        Numbering::parse(package.xml("word/numbering.xml")?)?
    } else {
        Numbering::default()
    };
    let defined: Vec<usize> = (0..wml::LIST_LEVELS)
        .filter(|index| numbering.level(num_id, *index).is_some())
        .collect();
    if defined.contains(&level) {
        return Ok(());
    }
    let has = if defined.is_empty() {
        "no level GlassDocx can read (it may take its levels from a numbering style)".to_string()
    } else {
        let names: Vec<String> = defined.iter().map(usize::to_string).collect();
        format!("list_level {} only", names.join(", "))
    };
    Err(format!(
        "list {num_id} does not define list_level {level}: it defines {has}, and GlassDocx does \
         not add levels to an existing list"
    ))
}

pub(super) fn apply(
    package: &Package,
    styles: &ParagraphStyles,
    paragraphs: &mut [DocxParagraph],
) -> Result<(), String> {
    let numbering = if package.has_part("word/numbering.xml") {
        Numbering::parse(package.xml("word/numbering.xml")?)?
    } else {
        Numbering::default()
    };
    let mut counts = HashMap::<String, usize>::new();
    for paragraph in paragraphs.iter() {
        *counts.entry(paragraph.anchor.part.clone()).or_default() += 1;
    }
    // Read a part's mark languages only when one of its labels needs them.
    let mut marks = HashMap::<String, Result<Vec<Option<String>>, String>>::new();
    let mut positions = HashMap::<String, usize>::new();
    let mut counters = HashMap::<(String, String), [Option<u32>; 9]>::new();
    for paragraph in paragraphs.iter_mut() {
        let position = positions.entry(paragraph.anchor.part.clone()).or_default();
        let at = *position;
        *position += 1;
        let Some(id) = &paragraph.numbering_id else {
            continue;
        };
        let part = &paragraph.anchor.part;
        let style = paragraph.style_id.as_deref();
        let state = counters
            .entry((part.clone(), id.clone()))
            .or_insert([None; 9]);
        let label = numbering.label(
            id,
            paragraph.numbering_level.unwrap_or(0),
            state,
            &mut || {
                let languages = marks
                    .entry(part.clone())
                    .or_insert_with(|| mark_languages(package, part, counts[part]))
                    .as_ref()
                    .map_err(Clone::clone)?;
                Ok(languages[at]
                    .clone()
                    .or_else(|| styles.language(style).map(str::to_string)))
            },
        );
        paragraph.list_label = Some(label);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A label run whose language is English, as `create` declares.
    fn english() -> Result<Option<String>, String> {
        Ok(Some("en-US".into()))
    }
    fn numbering(extra: &str) -> Numbering {
        Numbering::parse(&format!(r#"<w:numbering xmlns:w="w"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="upperRoman"/><w:lvlText w:val="%1."/></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%1.%2)"/></w:lvl></w:abstractNum><w:num w:numId="8"><w:abstractNumId w:val="0"/>{extra}</w:num></w:numbering>"#)).unwrap()
    }
    #[test]
    fn created_documents_resolve_style_inherited_numbers_and_symbol_bullets() {
        use super::super::{DocxCreateSpec, DocxDocument, DocxNewParagraph};
        let document = DocxDocument::create(&DocxCreateSpec {
            paragraphs: [
                "ListNumber",
                "ListNumber",
                "ListBullet",
                "Normal",
                "ListNumber",
            ]
            .iter()
            .map(|style| DocxNewParagraph {
                text: "item".into(),
                style: Some((*style).into()),
            })
            .collect(),
            ..DocxCreateSpec::default()
        })
        .unwrap();
        let labels: Vec<_> = document
            .descriptor()
            .paragraphs
            .iter()
            .map(|p| p.list_label.as_ref().and_then(|l| l.text.as_deref()))
            .collect();
        assert_eq!(
            labels,
            [Some("1."), Some("2."), Some("•"), None, Some("3.")]
        );
    }
    #[test]
    fn multilevel_counters_restart_and_keep_reference_formats() {
        let numbering = numbering("");
        let mut state = [None; 9];
        for (level, text) in [
            (0, "I."),
            (1, "I.a)"),
            (1, "I.b)"),
            (0, "II."),
            (1, "II.a)"),
        ] {
            assert_eq!(
                numbering
                    .label("8", level, &mut state, &mut english)
                    .text
                    .as_deref(),
                Some(text)
            );
        }
    }
    #[test]
    fn start_override_applies_after_restart_and_legal_style_is_decimal() {
        let numbering = numbering(
            r#"<w:lvlOverride w:ilvl="1"><w:startOverride w:val="3"/><w:lvl w:ilvl="1"><w:start w:val="9"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%1.%2"/><w:isLgl/></w:lvl></w:lvlOverride>"#,
        );
        let mut state = [None; 9];
        numbering.label("8", 0, &mut state, &mut english);
        assert_eq!(
            numbering
                .label("8", 1, &mut state, &mut english)
                .text
                .as_deref(),
            Some("1.3")
        );
        numbering.label("8", 0, &mut state, &mut english);
        assert_eq!(
            numbering
                .label("8", 1, &mut state, &mut english)
                .text
                .as_deref(),
            Some("2.3")
        );
    }
    #[test]
    fn never_restart_and_unsupported_formats_are_explicit() {
        let numbering = numbering(
            r#"<w:lvlOverride w:ilvl="1"><w:lvl w:ilvl="1"><w:lvlRestart w:val="0"/><w:lvlText w:val="%2"/><w:numFmt w:val="decimal"/></w:lvl></w:lvlOverride>"#,
        );
        let mut state = [None; 9];
        assert_eq!(
            numbering
                .label("8", 1, &mut state, &mut english)
                .text
                .as_deref(),
            Some("1")
        );
        numbering.label("8", 0, &mut state, &mut english);
        assert_eq!(
            numbering
                .label("8", 1, &mut state, &mut english)
                .text
                .as_deref(),
            Some("2")
        );
        assert!(numbering
            .label("unknown", 0, &mut state, &mut english)
            .warning
            .is_some());
        assert!(format_number(3, "chineseCounting").is_err());
        assert_eq!(text(27, "lowerLetter"), "aa");
        assert_eq!(text(49, "upperRoman"), "XLIX");
    }

    fn text(value: u32, format: &str) -> String {
        match format_number(value, format) {
            Ok(Formatted::Text(text) | Formatted::English(text)) => text,
            other => panic!("{format} {value}: {other:?}"),
        }
    }
    fn plain(value: u32, format: &str) -> String {
        match format_number(value, format) {
            Ok(Formatted::Plain { text, warning }) => {
                assert!(warning.contains(format), "{warning}");
                text
            }
            other => panic!("{format} {value}: {other:?}"),
        }
    }
    fn refused(value: u32, format: &str) -> String {
        format_number(value, format).expect_err(&format!("{format} {value}"))
    }

    #[test]
    fn ordinals_take_english_suffixes_from_one() {
        for (value, label) in [
            (1, "1st"),
            (2, "2nd"),
            (3, "3rd"),
            (4, "4th"),
            (11, "11th"),
            (12, "12th"),
            (13, "13th"),
            (20, "20th"),
            (21, "21st"),
            (22, "22nd"),
            (23, "23rd"),
            (101, "101st"),
            (111, "111th"),
            (112, "112th"),
            (113, "113th"),
            (1000, "1000th"),
        ] {
            assert_eq!(
                format_number(value, "ordinal"),
                Ok(Formatted::English(label.into()))
            );
        }
        assert!(refused(0, "ordinal").contains("1 and above"));
    }

    #[test]
    fn cardinal_and_ordinal_text_spell_one_to_a_hundred() {
        for (value, cardinal, ordinal) in [
            (1, "One", "First"),
            (2, "Two", "Second"),
            (3, "Three", "Third"),
            (5, "Five", "Fifth"),
            (8, "Eight", "Eighth"),
            (9, "Nine", "Ninth"),
            (12, "Twelve", "Twelfth"),
            (13, "Thirteen", "Thirteenth"),
            (19, "Nineteen", "Nineteenth"),
            (20, "Twenty", "Twentieth"),
            (21, "Twenty-one", "Twenty-first"),
            (40, "Forty", "Fortieth"),
            (42, "Forty-two", "Forty-second"),
            (99, "Ninety-nine", "Ninety-ninth"),
            (100, "One hundred", "One hundredth"),
        ] {
            assert_eq!(
                format_number(value, "cardinalText"),
                Ok(Formatted::English(cardinal.into()))
            );
            assert_eq!(
                format_number(value, "ordinalText"),
                Ok(Formatted::English(ordinal.into()))
            );
        }
        for format in ["cardinalText", "ordinalText"] {
            for value in [0, 101, 1000, u32::MAX] {
                assert!(
                    refused(value, format).contains("1 to 100"),
                    "{format} {value}"
                );
            }
        }
    }

    #[test]
    fn chicago_repeats_its_four_symbols_up_to_a_thousand() {
        for (value, label) in [
            (1, "*"),
            (2, "†"),
            (3, "‡"),
            (4, "§"),
            (5, "**"),
            (8, "§§"),
            (9, "***"),
            (20, "§§§§§"),
            (21, "******"),
        ] {
            assert_eq!(text(value, "chicago"), label);
        }
        assert_eq!(text(1000, "chicago"), "§".repeat(250));
        for value in [0, 1001, u32::MAX] {
            assert!(refused(value, "chicago").contains("1 to 1000"), "{value}");
        }
    }

    #[test]
    fn enclosed_numbers_have_glyphs_to_twenty_then_read_plain() {
        for (value, circle, paren) in [(1, "①", "⑴"), (10, "⑩", "⑽"), (20, "⑳", "⒇")] {
            assert_eq!(text(value, "decimalEnclosedCircle"), circle);
            assert_eq!(text(value, "decimalEnclosedParen"), paren);
        }
        for format in ["decimalEnclosedCircle", "decimalEnclosedParen"] {
            assert_eq!(plain(0, format), "0");
            assert_eq!(plain(21, format), "21");
            assert_eq!(plain(1000, format), "1000");
            assert_eq!(plain(u32::MAX, format), u32::MAX.to_string());
        }
    }

    #[test]
    fn full_width_and_hex_write_every_value() {
        for (value, full_width, hex) in [
            (0, "０", "0"),
            (1, "１", "1"),
            (9, "９", "9"),
            (10, "１０", "A"),
            (15, "１５", "F"),
            (16, "１６", "10"),
            (20, "２０", "14"),
            (21, "２１", "15"),
            (458, "４５８", "1CA"),
            (1000, "１０００", "3E8"),
        ] {
            assert_eq!(text(value, "decimalFullWidth"), full_width);
            assert_eq!(text(value, "hex"), hex);
        }
        assert_eq!(text(u32::MAX, "hex"), "FFFFFFFF");
    }

    /// Spelled formats read in the label run's language: the level's own,
    /// else the paragraph's. Other formats never ask for it.
    #[test]
    fn spelled_labels_are_english_only_and_say_so_otherwise() {
        let definitions = |language: &str| {
            Numbering::parse(&format!(
                r#"<w:numbering xmlns:w="w"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="cardinalText"/><w:lvlText w:val="%1:"/>{language}</w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="hex"/><w:lvlText w:val="%2"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
            ))
            .unwrap()
        };
        let label = |numbering: &Numbering, level, answer: Result<Option<&str>, &str>| {
            let mut asked = false;
            let label = numbering.label("1", level, &mut [None; 9], &mut || {
                asked = true;
                answer
                    .map(|tag| tag.map(str::to_string))
                    .map_err(str::to_string)
            });
            (label.text, label.warning, asked)
        };
        let plain = definitions("");
        for tag in ["en-US", "en-GB", "EN", "en_AU"] {
            assert_eq!(
                label(&plain, 0, Ok(Some(tag))),
                (Some("One:".into()), None, true)
            );
        }
        let (text, warning, _) = label(&plain, 0, Ok(Some("de-DE")));
        assert_eq!(text, None);
        assert!(warning.unwrap().contains("(de-DE)"));
        let (text, warning, _) = label(&plain, 0, Ok(None));
        assert_eq!(text.as_deref(), Some("One:"));
        assert!(warning.unwrap().contains("does not declare"));
        let (text, warning, _) = label(&plain, 0, Err("mapping diverged"));
        assert_eq!((text, warning.as_deref()), (None, Some("mapping diverged")));
        assert_eq!(
            label(&plain, 1, Ok(Some("de-DE"))),
            (Some("1".into()), None, false)
        );
        // The level's own language wins, and the paragraph is not asked.
        let french = definitions(r#"<w:rPr><w:lang w:val="fr-FR"/></w:rPr>"#);
        let (text, warning, asked) = label(&french, 0, Ok(Some("en-US")));
        assert_eq!((text, asked), (None, false));
        assert!(warning.unwrap().contains("(fr-FR)"));
        let english = definitions(r#"<w:rPr><w:lang w:val="en-GB"/></w:rPr>"#);
        assert_eq!(
            label(&english, 0, Ok(Some("de-DE"))),
            (Some("One:".into()), None, false)
        );
    }

    /// The label run's language comes from the paragraph mark, then its
    /// style chain, then the document defaults: never from a run.
    #[test]
    fn a_paragraphs_language_comes_from_its_mark_style_or_defaults() {
        use super::super::DocxDocument;
        let body = [
            ("", "Plain"),
            (r#"<w:rPr><w:lang w:val="de-DE"/></w:rPr>"#, "Mark"),
            (r#"<w:pStyle w:val="German"/>"#, "Style"),
            (r#"<w:pStyle w:val="Swiss"/>"#, "Inherited"),
            (r#"<w:pStyle w:val="German"/><w:rPr><w:lang w:val="en-GB"/></w:rPr>"#, "Mark over style"),
        ]
        .iter()
        .map(|(properties, text)| {
            format!(
                r#"<w:p><w:pPr>{properties}<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:rPr><w:lang w:val="fr-FR"/></w:rPr><w:t>{text}</w:t></w:r></w:p>"#
            )
        })
        .collect::<String>();
        let open = |defaults: &str| {
            use std::io::Write;
            let mut bytes = std::io::Cursor::new(Vec::new());
            let mut zip = zip::ZipWriter::new(&mut bytes);
            for (name, content) in [
                (
                    "[Content_Types].xml",
                    r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_string(),
                ),
                (
                    "_rels/.rels",
                    r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_string(),
                ),
                (
                    "word/document.xml",
                    format!(r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#),
                ),
                (
                    "word/numbering.xml",
                    r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="21"/><w:numFmt w:val="ordinalText"/><w:lvlText w:val="%1"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#.into(),
                ),
                (
                    "word/styles.xml",
                    format!(r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{defaults}<w:style w:type="paragraph" w:styleId="German"><w:rPr><w:lang w:val="de-DE"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Swiss"><w:basedOn w:val="German"/></w:style></w:styles>"#),
                ),
            ] {
                zip.start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(content.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
            let package = bytes.into_inner();
            DocxDocument::open(package)
                .unwrap()
                .descriptor()
                .paragraphs
                .iter()
                .map(|p| {
                    let label = p.list_label.clone().unwrap();
                    (label.text, label.warning.is_some())
                })
                .collect::<Vec<_>>()
        };
        let english = r#"<w:docDefaults><w:rPrDefault><w:rPr><w:lang w:val="en-US"/></w:rPr></w:rPrDefault></w:docDefaults>"#;
        let spelled = |value: &str| (Some(value.to_string()), false);
        let refused = (None, true);
        assert_eq!(
            open(english),
            [
                spelled("Twenty-first"),
                refused.clone(),
                refused.clone(),
                refused.clone(),
                spelled("Twenty-fifth"),
            ]
        );
        // Undeclared everywhere: English, with a warning.
        assert_eq!(open("")[0], (Some("Twenty-first".into()), true));
    }
}
