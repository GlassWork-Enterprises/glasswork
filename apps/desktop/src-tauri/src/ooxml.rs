//! Office Open XML packaging: the one module that knows Office documents
//! (docx/pptx/xlsx) are zip archives of XML parts.
//!
//! Everything OPC-shaped lives here — XML text escaping, reading parts out
//! of a package, rewriting a package while preserving unknown parts, and the
//! minimal package skeletons GlassWork writes from scratch. Callers own
//! document *content*; this module owns package *structure*. A change to
//! content types, relationship wiring, or part naming belongs here and
//! nowhere else.

use std::collections::BTreeMap;
use std::io::{Read, Seek, Write};
use std::path::Path;

#[cfg(test)]
use regex::Regex;

/// Escape text for inclusion in an XML text node or attribute value.
pub fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Whether XML 1.0 allows `character` anywhere in a document (its `Char`
/// production). Rust strings hold no surrogates, so only the C0 controls
/// other than tab, line feed and carriage return, and U+FFFE/U+FFFF, fail.
pub fn is_xml_char(character: char) -> bool {
    !matches!(
        character,
        '\u{0}'..='\u{8}' | '\u{B}' | '\u{C}' | '\u{E}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}'
    )
}

/// Whether `bytes` opens with an OOXML ST_Xstring escape: `_x`, four hex
/// digits, `_`.
fn starts_xstring_escape(bytes: &[u8]) -> bool {
    bytes.len() >= 7
        && bytes[0] == b'_'
        && bytes[1] == b'x'
        && bytes[2..6].iter().all(u8::is_ascii_hexdigit)
        && bytes[6] == b'_'
}

/// Escape text for an OOXML ST_Xstring element (a string item's `<t>`, a
/// cached `<v>`) the way Excel writes it: XML-escaped as [`escape_xml`],
/// every character XML 1.0 forbids written as `_xHHHH_`, a carriage return
/// as `_x000D_` (XML readers turn a raw one into a line feed), and the
/// underscore of literal `_xHHHH_`-shaped text as `_x005F_`, so
/// [`unescape_xstring`] reads every string back exactly.
pub fn escape_xstring(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for (index, character) in value.char_indices() {
        if !is_xml_char(character) || character == '\r' {
            out.push_str(&format!("_x{:04X}_", u32::from(character)));
        } else if character == '_' && starts_xstring_escape(&value.as_bytes()[index..]) {
            out.push_str("_x005F_");
        } else {
            out.push(character);
        }
    }
    escape_xml(&out)
}

/// Decode OOXML ST_Xstring escapes in text an XML reader already
/// unescaped: each `_xHHHH_` stands for that character, so `_x000D_` is a
/// carriage return and `_x005F_x0041_` the literal text `_x0041_`. Escapes
/// that name no character (a lone surrogate) stay as written. Adjacent high/low
/// surrogate escapes decode together to their Unicode scalar.
pub fn unescape_xstring(value: &str) -> std::borrow::Cow<'_, str> {
    if !value.contains("_x") {
        return value.into();
    }
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut index = 0;
    while index < value.len() {
        if starts_xstring_escape(&bytes[index..]) {
            let unit = u32::from_str_radix(&value[index + 2..index + 6], 16)
                .expect("escape contains four hex digits");
            if (0xD800..=0xDBFF).contains(&unit) && starts_xstring_escape(&bytes[index + 7..]) {
                let low = u32::from_str_radix(&value[index + 9..index + 13], 16)
                    .expect("escape contains four hex digits");
                if (0xDC00..=0xDFFF).contains(&low) {
                    let scalar = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                    out.push(char::from_u32(scalar).expect("valid UTF-16 surrogate pair"));
                    index += 14;
                    continue;
                }
            }
            if let Some(character) = char::from_u32(unit) {
                out.push(character);
                index += 7;
                continue;
            }
        }
        let character = value[index..].chars().next().expect("char boundary");
        out.push(character);
        index += character.len_utf8();
    }
    out.into()
}

/// Why `xml` is not a part every Office reader accepts, or `None`: it must
/// parse as XML 1.0 to its end with one root and every element closed, hold
/// no character XML forbids (raw, in a character reference, or in an
/// attribute value), and bind every element and attribute prefix it uses.
/// quick-xml checks none of the character rules on its own.
pub fn xml_part_problem(xml: &str) -> Option<String> {
    use quick_xml::events::Event;
    use quick_xml::name::ResolveResult;

    let forbidden = |text: &str| {
        text.chars()
            .find(|character| !is_xml_char(*character))
            .map(|character| {
                format!(
                    "character U+{:04X} is not allowed in XML",
                    u32::from(character)
                )
            })
    };
    if let Some(problem) = forbidden(xml) {
        return Some(problem);
    }
    let mut reader = quick_xml::NsReader::from_str(xml);
    let (mut depth, mut roots) = (0usize, 0usize);
    loop {
        let event = match reader.read_resolved_event() {
            Ok((ResolveResult::Unknown(prefix), _)) => {
                return Some(format!(
                    "prefix {} is not declared",
                    String::from_utf8_lossy(&prefix)
                ))
            }
            Ok((_, event)) => event,
            Err(error) => return Some(error.to_string()),
        };
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                if depth == 0 {
                    roots += 1;
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
                for attribute in start.attributes() {
                    let attribute = match attribute {
                        Ok(attribute) => attribute,
                        Err(error) => return Some(error.to_string()),
                    };
                    if let (ResolveResult::Unknown(prefix), _) =
                        reader.resolver().resolve_attribute(attribute.key)
                    {
                        return Some(format!(
                            "prefix {} is not declared",
                            String::from_utf8_lossy(&prefix)
                        ));
                    }
                    match unescaped_value(&attribute, reader.decoder()) {
                        Ok(value) => {
                            if let Some(problem) = forbidden(&value) {
                                return Some(problem);
                            }
                        }
                        Err(error) => return Some(error.to_string()),
                    }
                }
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::GeneralRef(ref reference) => match event_text(&event) {
                Ok(text) => {
                    if let Some(problem) = forbidden(&text) {
                        return Some(problem);
                    }
                }
                Err(error) => {
                    return Some(format!(
                        "reference &{}; does not resolve: {error}",
                        String::from_utf8_lossy(reference.as_ref())
                    ))
                }
            },
            Event::Eof => break,
            _ => {}
        }
    }
    if depth != 0 {
        return Some("an element is not closed".to_string());
    }
    (roots != 1).then(|| format!("the part has {roots} root elements, not one"))
}

/// The first XML part of an Office package (`.xml` and `.rels`) that
/// [`xml_part_problem`] rejects, as "part: problem", or `None`. A part that
/// is not UTF-8 (a UTF-16 custom XML item) is not checked.
///
/// Each part is read whole, so the package is refused before any part is
/// read when its entries declare more than `max_expanded_bytes` in all;
/// zip 9 stops each part at the size it declares, so no read here inflates
/// past that budget.
pub fn first_malformed_part<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    max_expanded_bytes: u64,
) -> Result<Option<String>, String> {
    let mut declared_bytes = 0u64;
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|error| format!("Could not inspect package part {index}: {error}"))?;
        declared_bytes = declared_bytes.saturating_add(entry.size());
    }
    if declared_bytes > max_expanded_bytes {
        return Err(format!(
            "The package declares {declared_bytes} expanded bytes, more than the \
             {max_expanded_bytes} its readers accept, so its parts were not read."
        ));
    }
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| format!("Could not open package part {index}: {error}"))?;
        let name = entry
            .name()
            .map_err(|error| error.to_string())?
            .into_owned();
        if !(name.ends_with(".xml") || name.ends_with(".rels")) {
            continue;
        }
        let mut bytes = Vec::new();
        entry
            .read_to_end(&mut bytes)
            .map_err(|error| format!("Could not read package part {name}: {error}"))?;
        let Ok(xml) = String::from_utf8(bytes) else {
            continue;
        };
        if let Some(problem) = xml_part_problem(&xml) {
            return Ok(Some(format!("{name}: {problem}")));
        }
    }
    Ok(None)
}

/// The characters a text event adds to its element: a text node's own, or
/// the one a reference such as `&amp;` or `&#x20;` stands for. quick-xml
/// reports each reference as its own `Event::GeneralRef` between the text
/// around it, so every reader that collects text matches both variants and
/// reads them here; any other event adds nothing.
pub fn event_text<'a>(
    event: &quick_xml::events::Event<'a>,
) -> Result<std::borrow::Cow<'a, str>, quick_xml::Error> {
    use quick_xml::events::Event;
    Ok(match event {
        Event::Text(text) => text.decode()?,
        Event::GeneralRef(reference) => {
            let reference = format!("&{};", reference.decode()?);
            quick_xml::escape::unescape(&reference)?.into_owned().into()
        }
        _ => "".into(),
    })
}

/// An attribute's value decoded and unescaped, nothing more: quick-xml's
/// `decoded_and_normalized_value` also turns raw tabs and line breaks into
/// spaces (XML 1.0 §3.3.3), which would change what an import reads.
pub fn unescaped_value(
    attribute: &quick_xml::events::attributes::Attribute<'_>,
    decoder: quick_xml::Decoder,
) -> Result<String, quick_xml::Error> {
    let decoded = decoder.decode(attribute.value.as_ref())?;
    Ok(quick_xml::escape::unescape(&decoded)?.into_owned())
}

/// List every entry name in a zip package, in archive order.
pub fn zip_names<R: Read + Seek>(archive: &mut zip::ZipArchive<R>) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for index in 0..archive.len() {
        names.push(
            archive
                .by_index(index)
                .map_err(|error| error.to_string())?
                .name()
                .map_err(|error| error.to_string())?
                .into_owned(),
        );
    }
    Ok(names)
}

/// Read one part of a zip package as UTF-8 text. The error names the part,
/// so callers can surface it without extra context.
pub fn zip_text<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<String, String> {
    let mut file = archive
        .by_name(name)
        .map_err(|error| format!("Missing zip part {name}: {error}"))?;
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|error| format!("Could not read zip part {name}: {error}"))?;
    Ok(text)
}

/// Read one part as UTF-8 text, or `None` when the package has no part with
/// that name. Read failures on a part that does exist are still errors.
pub fn zip_text_optional<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<Option<String>, String> {
    let mut file = match archive.by_name(name) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(format!("Could not open zip part {name}: {error}")),
    };
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|error| format!("Could not read zip part {name}: {error}"))?;
    Ok(Some(text))
}

/// Write one text part into an open zip writer.
#[cfg(test)]
pub fn write_zip_text<W: Write + Seek>(
    zip: &mut zip::ZipWriter<W>,
    name: &str,
    body: &str,
    options: zip::write::SimpleFileOptions,
) -> Result<(), String> {
    zip.start_file(name, options)
        .map_err(|error| error.to_string())?;
    zip.write_all(body.as_bytes())
        .map_err(|error| error.to_string())
}

/// Copy the package at `source` to `output`, replacing the parts named in
/// `replacements` and appending any replacement whose part does not exist.
/// Every other part is preserved byte-for-byte, which is what keeps macros,
/// themes, media, and other authoring state intact across edits. The write
/// is atomic: a sibling temp file is renamed over `output`, so a failure
/// never leaves a truncated package. `output` may equal `source` for
/// in-place rewrites.
pub fn rewrite_zip_with_replacements(
    source: &Path,
    output: &Path,
    replacements: BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create dir: {error}"))?;
    }
    let mut replacements = replacements;
    let mut archive =
        zip::ZipArchive::new(std::fs::File::open(source).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    let temp_path = output.with_extension(format!(
        "{}.tmp",
        output
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("zip")
    ));
    let file = std::fs::File::create(&temp_path).map_err(|error| error.to_string())?;
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|error| error.to_string())?;
        let name = file.name().map_err(|error| error.to_string())?.into_owned();
        if file.is_dir() {
            writer
                .add_directory(name, options)
                .map_err(|error| error.to_string())?;
            continue;
        }
        let mut data = Vec::new();
        file.read_to_end(&mut data)
            .map_err(|error| error.to_string())?;
        if let Some(replacement) = replacements.remove(&name) {
            data = replacement;
        }
        writer
            .start_file(name, options)
            .map_err(|error| error.to_string())?;
        writer.write_all(&data).map_err(|error| error.to_string())?;
    }
    for (name, data) in replacements {
        writer
            .start_file(name, options)
            .map_err(|error| error.to_string())?;
        writer.write_all(&data).map_err(|error| error.to_string())?;
    }
    writer.finish().map_err(|error| error.to_string())?;
    // In-place rewrites (`output == source`) must close our own read handle
    // before the replace-rename: Windows refuses to supersede a file with
    // ANY open handle (ERROR_ACCESS_DENIED), and the still-open archive
    // reader qualifies — the Dropbox-folder export failure of Windows
    // round 3. macOS rename(2) never cared, which is why this survived to
    // a user's desk.
    drop(archive);
    if let Err(error) = crate::utils::commit_sibling_temp_file(&temp_path, output) {
        // Never leak the sibling temp into the user's folder on failure.
        let _ = std::fs::remove_file(&temp_path);
        return Err(error.to_string());
    }
    Ok(())
}

#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct RunReplacement {
    pub find: String,
    pub replace: String,
    pub occurrence: Option<usize>,
}

#[cfg(test)]
#[derive(Debug, Clone)]
enum ReplacementPlanItem {
    All(RunReplacement),
    Group {
        find: String,
        targets: Vec<(usize, String)>,
    },
}

#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct RunReplacementSummary {
    pub replacements_applied: usize,
    pub cross_run_matches: usize,
    #[cfg(test)]
    pub tracked_cross_run_finds: Vec<String>,
}

#[cfg(test)]
/// Stateful OOXML text replacement across package parts.
///
/// The engine hides literal XML matching, split-run matching, and global
/// occurrence bookkeeping. Callers only choose the paragraph/text tag pair,
/// walk parts in document order, and optionally mark count-only parts.
pub(crate) struct RunReplacementEngine {
    paragraph_tag: &'static str,
    text_tag: &'static str,
    plan: Vec<ReplacementPlanItem>,
    group_seen: Vec<usize>,
    group_applied: Vec<Vec<usize>>,
    group_count_only: Vec<Vec<(usize, String)>>,
    replacements_applied: usize,
    cross_run_matches: usize,
    #[cfg(test)]
    tracked_cross_run_finds: Vec<String>,
}

#[cfg(test)]
impl RunReplacementEngine {
    pub(crate) fn new(
        replacements: &[RunReplacement],
        paragraph_tag: &'static str,
        text_tag: &'static str,
    ) -> Self {
        let plan = replacement_plan(replacements);
        let group_count = plan.len();
        Self {
            paragraph_tag,
            text_tag,
            plan,
            group_seen: vec![0; group_count],
            group_applied: vec![Vec::new(); group_count],
            group_count_only: vec![Vec::new(); group_count],
            replacements_applied: 0,
            cross_run_matches: 0,
            #[cfg(test)]
            tracked_cross_run_finds: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn replace_part(&mut self, xml: &str) -> String {
        self.replace_part_with_policy(xml, true)
    }

    /// Restrict matches to actual paragraph text nodes; XML attributes and
    /// relationship metadata can never satisfy a user-visible text request.
    pub(crate) fn replace_part_text_only(&mut self, xml: &str) -> String {
        self.replace_part_with_policy(xml, false)
    }

    fn replace_part_with_policy(&mut self, xml: &str, allow_literal_xml: bool) -> String {
        let mut xml = xml.to_string();
        for (index, item) in self.plan.iter().enumerate() {
            match item {
                ReplacementPlanItem::Group { find, targets } => {
                    let (updated, matches, applied, cross_run) = replace_occurrences_in_part(
                        &xml,
                        find,
                        targets,
                        self.paragraph_tag,
                        self.text_tag,
                        self.group_seen[index],
                        allow_literal_xml,
                    );
                    xml = updated;
                    self.group_seen[index] += matches;
                    self.replacements_applied += applied.len();
                    if cross_run {
                        self.cross_run_matches += applied.len();
                    }
                    self.group_applied[index].extend(applied);
                }
                ReplacementPlanItem::All(replacement) => {
                    let (updated, literal, cross_run) = replace_text_in_part(
                        &xml,
                        &replacement.find,
                        &replacement.replace,
                        self.paragraph_tag,
                        self.text_tag,
                        allow_literal_xml,
                    );
                    xml = updated;
                    self.replacements_applied += literal + cross_run;
                    self.cross_run_matches += cross_run;
                }
            }
        }
        xml
    }

    /// Advance global occurrence numbering without modifying this part.
    #[cfg(test)]
    pub(crate) fn count_only_part(&mut self, xml: &str, part_kind: &str) {
        for (index, item) in self.plan.iter().enumerate() {
            let ReplacementPlanItem::Group { find, .. } = item else {
                continue;
            };
            let count = count_matches_in_part(xml, find, self.paragraph_tag, self.text_tag);
            self.group_count_only[index].extend(
                (self.group_seen[index] + 1..=self.group_seen[index] + count)
                    .map(|occurrence| (occurrence, part_kind.to_string())),
            );
            self.group_seen[index] += count;
        }
    }

    /// DOCX tracked-change fast path. Targeted replacements are rejected by
    /// the adapter before execution and also fail closed here.
    #[cfg(test)]
    pub(crate) fn replace_docx_tracked_part(
        &mut self,
        xml: &str,
        starting_id: usize,
    ) -> Result<String, String> {
        let mut xml = xml.to_string();
        for item in &self.plan {
            let ReplacementPlanItem::All(replacement) = item else {
                return Err(
                    "Tracked changes cannot be combined with occurrence-targeted replacements."
                        .to_string(),
                );
            };
            let (updated, count) = replace_docx_text_tracked(
                &xml,
                replacement,
                starting_id + self.replacements_applied,
            );
            if count == 0 {
                let cross_run =
                    count_run_matches(&xml, &replacement.find, self.paragraph_tag, self.text_tag);
                if cross_run > 0 && !self.tracked_cross_run_finds.contains(&replacement.find) {
                    self.tracked_cross_run_finds.push(replacement.find.clone());
                }
            }
            xml = updated;
            self.replacements_applied += count;
        }
        Ok(xml)
    }

    pub(crate) fn finish(self, tool_name: &str) -> Result<RunReplacementSummary, String> {
        let issues = self.target_issues(tool_name);
        if !issues.is_empty() {
            return Err(format!(
                "No file was written: {}. Occurrences are 1-based and counted in the order \
                 document_read returns the text; omit 'occurrence' to replace every match.",
                issues.join("; ")
            ));
        }
        Ok(RunReplacementSummary {
            replacements_applied: self.replacements_applied,
            cross_run_matches: self.cross_run_matches,
            #[cfg(test)]
            tracked_cross_run_finds: self.tracked_cross_run_finds,
        })
    }

    fn target_issues(&self, tool_name: &str) -> Vec<String> {
        let mut issues = Vec::new();
        let mut applied = self.group_applied.clone();
        for (index, hits) in self.group_count_only.iter().enumerate() {
            applied[index].extend(hits.iter().map(|(occurrence, _)| *occurrence));
        }

        for (index, item) in self.plan.iter().enumerate() {
            let ReplacementPlanItem::Group { find, targets } = item else {
                continue;
            };
            for (occurrence, _) in targets {
                if let Some((_, kind)) = self.group_count_only[index]
                    .iter()
                    .find(|(hit, _)| hit == occurrence)
                {
                    let editable = (1..=self.group_seen[index])
                        .filter(|candidate| {
                            !self.group_count_only[index]
                                .iter()
                                .any(|(hit, _)| hit == candidate)
                        })
                        .map(|candidate| candidate.to_string())
                        .collect::<Vec<_>>();
                    let aim = match editable.as_slice() {
                        [] => "no occurrence of that text is in an editable part".to_string(),
                        [only] => format!("target occurrence {only}"),
                        [head @ .., last] => {
                            format!("target occurrence {} or {last}", head.join(", "))
                        }
                    };
                    issues.push(format!(
                        "occurrence {occurrence} of {find:?} is inside {kind}, which {tool_name} \
                         cannot edit; {aim}"
                    ));
                } else if !applied[index].contains(occurrence) {
                    issues.push(format!(
                        "occurrence {occurrence} of {find:?} was requested but the document \
                         contains only {} occurrence(s)",
                        self.group_seen[index]
                    ));
                }
            }
        }
        issues
    }
}

#[cfg(test)]
fn replacement_plan(replacements: &[RunReplacement]) -> Vec<ReplacementPlanItem> {
    let mut plan = Vec::new();
    for replacement in replacements {
        let Some(occurrence) = replacement.occurrence else {
            plan.push(ReplacementPlanItem::All(replacement.clone()));
            continue;
        };
        let existing = plan.iter_mut().find_map(|item| match item {
            ReplacementPlanItem::Group { find, targets } if *find == replacement.find => {
                Some(targets)
            }
            _ => None,
        });
        match existing {
            Some(targets) => targets.push((occurrence, replacement.replace.clone())),
            None => plan.push(ReplacementPlanItem::Group {
                find: replacement.find.clone(),
                targets: vec![(occurrence, replacement.replace.clone())],
            }),
        }
    }
    plan
}

#[cfg(test)]
fn count_matches_in_part(xml: &str, find: &str, paragraph_tag: &str, text_tag: &str) -> usize {
    let literal = literal_match_spans(xml, find).len();
    if literal > 0 {
        return literal;
    }
    count_run_matches(xml, find, paragraph_tag, text_tag)
}

#[cfg(test)]
fn replace_text_in_xml(xml: &str, find: &str, replace: &str) -> (String, usize) {
    if find.is_empty() {
        return (xml.to_string(), 0);
    }
    let escaped_find = escape_xml(find);
    let escaped_replace = escape_xml(replace);
    let mut count = xml.matches(escaped_find.as_str()).count();
    let mut out = xml.replace(&escaped_find, &escaped_replace);
    if escaped_find != find {
        count += out.matches(find).count();
        out = out.replace(find, &escaped_replace);
    }
    (out, count)
}

#[cfg(test)]
fn replace_text_in_part(
    xml: &str,
    find: &str,
    replace: &str,
    paragraph_tag: &str,
    text_tag: &str,
    allow_literal_xml: bool,
) -> (String, usize, usize) {
    let (out, literal) = if allow_literal_xml {
        replace_text_in_xml(xml, find, replace)
    } else {
        (xml.to_string(), 0)
    };
    if literal > 0 {
        return (out, literal, 0);
    }
    let (out, _found, applied) =
        replace_across_runs(&out, find, replace, paragraph_tag, text_tag, None);
    (out, 0, applied)
}

#[cfg(test)]
fn literal_match_spans(xml: &str, find: &str) -> Vec<(usize, usize)> {
    if find.is_empty() {
        return Vec::new();
    }
    let escaped = escape_xml(find);
    let mut spans: Vec<(usize, usize)> = xml
        .match_indices(escaped.as_str())
        .map(|(start, matched)| (start, matched.len()))
        .collect();
    if escaped != find {
        for (start, matched) in xml.match_indices(find) {
            let end = start + matched.len();
            let overlaps = spans
                .iter()
                .any(|(span_start, span_len)| start < span_start + span_len && *span_start < end);
            if !overlaps {
                spans.push((start, matched.len()));
            }
        }
        spans.sort_unstable_by_key(|(start, _)| *start);
    }
    spans
}

#[cfg(test)]
fn replace_occurrences_in_part(
    xml: &str,
    find: &str,
    targets: &[(usize, String)],
    paragraph_tag: &str,
    text_tag: &str,
    seen: usize,
    allow_literal_xml: bool,
) -> (String, usize, Vec<usize>, bool) {
    let spans = if allow_literal_xml {
        literal_match_spans(xml, find)
    } else {
        Vec::new()
    };
    if !spans.is_empty() {
        let count = spans.len();
        let mut in_range = targets
            .iter()
            .filter(|(occurrence, _)| *occurrence > seen && *occurrence <= seen + count)
            .collect::<Vec<_>>();
        in_range.sort_by_key(|(occurrence, _)| std::cmp::Reverse(*occurrence));
        let mut out = xml.to_string();
        let mut applied = Vec::new();
        for (occurrence, replace) in in_range {
            let (start, len) = spans[*occurrence - seen - 1];
            out.replace_range(start..start + len, &escape_xml(replace));
            applied.push(*occurrence);
        }
        return (out, count, applied, false);
    }

    let count = count_run_matches(xml, find, paragraph_tag, text_tag);
    if count == 0 {
        return (xml.to_string(), 0, Vec::new(), false);
    }
    let mut in_range = targets
        .iter()
        .filter(|(occurrence, _)| *occurrence > seen && *occurrence <= seen + count)
        .collect::<Vec<_>>();
    in_range.sort_by_key(|(occurrence, _)| std::cmp::Reverse(*occurrence));
    let mut out = xml.to_string();
    let mut applied = Vec::new();
    for (occurrence, replace) in in_range {
        let (updated, _, applied_here) = replace_across_runs(
            &out,
            find,
            replace,
            paragraph_tag,
            text_tag,
            Some(*occurrence - seen),
        );
        if applied_here > 0 {
            out = updated;
            applied.push(*occurrence);
        }
    }
    (out, count, applied, true)
}

#[cfg(test)]
fn count_run_matches(xml: &str, find: &str, paragraph_tag: &str, text_tag: &str) -> usize {
    let (_, found, _) = replace_across_runs(xml, find, "", paragraph_tag, text_tag, Some(0));
    found
}

#[cfg(test)]
fn replace_across_runs(
    xml: &str,
    find: &str,
    replace: &str,
    paragraph_tag: &str,
    text_tag: &str,
    target: Option<usize>,
) -> (String, usize, usize) {
    let escaped_find = escape_xml(find);
    if escaped_find.is_empty() {
        return (xml.to_string(), 0, 0);
    }
    let escaped_replace = escape_xml(replace);
    let (Ok(paragraph_regex), Ok(node_regex)) = (
        Regex::new(&format!(
            r"(?s)<{paragraph_tag}(?:\s[^>]*)?>.*?</{paragraph_tag}>"
        )),
        Regex::new(&format!(
            r"(?s)<{text_tag}(\s[^>]*?)?(?:/>|>(.*?)</{text_tag}>)"
        )),
    ) else {
        return (xml.to_string(), 0, 0);
    };
    let mut found = 0usize;
    let mut applied = 0usize;
    let out = paragraph_regex.replace_all(xml, |captures: &regex::Captures| {
        let paragraph_target = target.map(|wanted| wanted.saturating_sub(found));
        let (paragraph, matches, replacements) = replace_in_paragraph(
            &captures[0],
            &escaped_find,
            &escaped_replace,
            &node_regex,
            text_tag,
            paragraph_target,
        );
        found += matches;
        applied += replacements;
        paragraph
    });
    (out.into_owned(), found, applied)
}

#[cfg(test)]
struct RunTextNode {
    range: std::ops::Range<usize>,
    attrs: String,
    text: String,
}

#[cfg(test)]
fn replace_in_paragraph(
    paragraph: &str,
    escaped_find: &str,
    escaped_replace: &str,
    node_regex: &Regex,
    text_tag: &str,
    target: Option<usize>,
) -> (String, usize, usize) {
    let mut paragraph = paragraph.to_string();
    let mut found = 0usize;
    let mut applied = 0usize;
    let mut search_from = 0usize;
    loop {
        let nodes = node_regex
            .captures_iter(&paragraph)
            .map(|captures| {
                let full = captures.get(0).expect("regex match has a full capture");
                RunTextNode {
                    range: full.start()..full.end(),
                    attrs: captures
                        .get(1)
                        .map(|group| group.as_str().to_string())
                        .unwrap_or_default(),
                    text: captures
                        .get(2)
                        .map(|group| group.as_str().to_string())
                        .unwrap_or_default(),
                }
            })
            .collect::<Vec<_>>();
        let concatenated = nodes
            .iter()
            .map(|node| node.text.as_str())
            .collect::<String>();
        let Some(relative) = concatenated
            .get(search_from..)
            .and_then(|tail| tail.find(escaped_find))
        else {
            break;
        };
        let start = search_from + relative;
        let end = start + escaped_find.len();
        found += 1;
        if target.is_some_and(|wanted| found != wanted) {
            search_from = end;
            continue;
        }

        let mut rebuilt = Vec::new();
        let mut offset = 0usize;
        for node in &nodes {
            let node_start = offset;
            let node_end = offset + node.text.len();
            offset = node_end;
            if node_end <= start || node_start >= end {
                continue;
            }
            let prefix = if start > node_start {
                &node.text[..start - node_start]
            } else {
                ""
            };
            let suffix = if end < node_end {
                &node.text[end - node_start..]
            } else {
                ""
            };
            let new_text = if node_start <= start {
                format!("{prefix}{escaped_replace}{suffix}")
            } else {
                suffix.to_string()
            };
            rebuilt.push((
                node.range.clone(),
                text_node_xml(text_tag, &node.attrs, &new_text),
            ));
        }
        for (range, node_xml) in rebuilt.into_iter().rev() {
            paragraph.replace_range(range, &node_xml);
        }
        applied += 1;
        search_from = start + escaped_replace.len();
    }
    (paragraph, found, applied)
}

#[cfg(test)]
fn text_node_xml(text_tag: &str, attrs: &str, text: &str) -> String {
    let needs_preserve = text.chars().next().is_some_and(char::is_whitespace)
        || text.chars().last().is_some_and(char::is_whitespace);
    let space_attr = if needs_preserve && !attrs.contains("xml:space") {
        r#" xml:space="preserve""#
    } else {
        ""
    };
    format!("<{text_tag}{attrs}{space_attr}>{text}</{text_tag}>")
}

#[cfg(test)]
fn replace_docx_text_tracked(
    xml: &str,
    replacement: &RunReplacement,
    id: usize,
) -> (String, usize) {
    let escaped_find = escape_xml(&replacement.find);
    let escaped_replace = escape_xml(&replacement.replace);
    let tracked = format!(
        r#"<w:del w:id="{id}" w:author="GlassWork"><w:r><w:delText>{escaped_find}</w:delText></w:r></w:del><w:ins w:id="{}" w:author="GlassWork"><w:r><w:t>{escaped_replace}</w:t></w:r></w:ins>"#,
        id + 1000
    );
    let full_text = format!("<w:t>{escaped_find}</w:t>");
    let count = xml.matches(full_text.as_str()).count();
    if count > 0 {
        return (xml.replace(&full_text, &tracked), count);
    }
    replace_text_in_xml(xml, &replacement.find, &replacement.replace)
}

#[cfg(test)]
/// Slide text content for [`write_template_pptx`].
pub struct SlideText<'a> {
    pub title: &'a str,
    pub bullets: &'a [String],
    pub notes: &'a [String],
}

#[cfg(test)]
/// Create a deck from GlassSlides' Office-derived default template (master,
/// layouts, theme, title/body placeholders and speaker-notes parts) through
/// `SlidesDocument::create`, and write it to `path`, creating parent
/// directories as needed. The template is a `.pptx` package, so any other
/// extension is refused. Fails on an empty deck — a presentation with zero
/// slides is not a valid package.
pub fn write_template_pptx(path: &Path, slides: &[SlideText]) -> Result<(), String> {
    let spec = slides
        .iter()
        .map(|slide| crate::glass_slides::SlidesCreateSlide {
            title: slide.title.to_string(),
            bullets: slide.bullets.to_vec(),
            notes: slide.notes.to_vec(),
        })
        .collect::<Vec<_>>();
    let document = crate::glass_slides::SlidesDocument::create(&spec)?;
    refuse_presentation_extension_mismatch(&document, path)?;
    crate::utils::write_file_atomically(path, document.source_bytes())
}

/// Refuse to save `document` under `path` unless the extension is the one
/// its package format requires: the core's `SlidesDocument::format`, read
/// from the content type `[Content_Types].xml` declares for the presentation
/// part. PowerPoint refuses a file whose extension disagrees with it, and
/// nothing converts between these formats, so the fix is always the
/// extension. A package declaring no supported presentation content type is
/// refused rather than guessed. The error names extensions, never `path`,
/// because callers may pass a staging file.
pub fn refuse_presentation_extension_mismatch(
    document: &crate::glass_slides::SlidesDocument,
    path: &Path,
) -> Result<(), String> {
    let required = document
        .format()
        .ok_or(
            "GlassSlides saves .pptx, .pptm and .potx presentations only; this package does \
             not declare one of their presentation content types",
        )?
        .extension();
    let actual = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    if actual.eq_ignore_ascii_case(required) {
        return Ok(());
    }
    Err(format!(
        "Refusing to save this presentation as '.{actual}': its package format requires the \
         .{required} extension. PowerPoint refuses a file whose extension disagrees with its \
         content type, and GlassSlides does not convert between .pptx, .pptm and .potx"
    ))
}

/// `[Content_Types].xml` for a minimal DOCX: the standard defaults, the main
/// document override, plus any extra `(part_name, content_type)` overrides.
#[cfg(test)]
pub fn docx_content_types(extra_overrides: &[(&str, &str)]) -> String {
    let extras = extra_overrides
        .iter()
        .map(|(part, content_type)| {
            format!(r#"<Override PartName="{part}" ContentType="{content_type}"/>"#)
        })
        .collect::<String>();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>{extras}</Types>"#
    )
}

/// Package-level `_rels/.rels` for a minimal DOCX.
#[cfg(test)]
pub const DOCX_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn xstring_decodes_valid_surrogate_pairs_without_redecoding_literals() {
        for (encoded, decoded) in [
            ("_xD83D__xDE00_", "😀"),
            ("_xd83d__xde00_", "😀"),
            ("_xD800__xDC00_", "\u{10000}"),
            ("_xDBFF__xDFFF_", "\u{10FFFF}"),
            ("Ω_xD83D__xDE00_終", "Ω😀終"),
            ("_x005F_xD83D__x005F_xDE00_", "_xD83D__xDE00_"),
            ("_x005F_xD83D__xDE00_", "_xD83D__xDE00_"),
            ("_xD83D__x005F_xDE00_", "_xD83D__xDE00_"),
            ("_xD83D_", "_xD83D_"),
            ("_xDE00_", "_xDE00_"),
            ("_xDE00__xD83D_", "_xDE00__xD83D_"),
            ("_xD83D_A_xDE00_", "_xD83D_A_xDE00_"),
            ("_xD83D__x0041_", "_xD83D_A"),
            ("_xD83D__xDE0_", "_xD83D__xDE0_"),
            ("_xD83D_😀", "_xD83D_😀"),
            ("_xD800__xD83D__xDE00_", "_xD800_😀"),
            ("_xDC00__xD83D__xDE00_", "_xDC00_😀"),
            ("_xD83D__xDE00__xD800_", "😀_xD800_"),
            ("_xD83D__xDE00__xD83D__xDE00_", "😀😀"),
            ("😀Ω", "😀Ω"),
            ("_x0041__x000D_", "A\r"),
        ] {
            assert_eq!(unescape_xstring(encoded), decoded, "{encoded}");
        }
    }

    #[test]
    fn xstring_decodes_every_valid_surrogate_pair() {
        for high in 0xD800..=0xDBFF {
            for low in 0xDC00..=0xDFFF {
                let encoded = format!("_x{high:04X}__x{low:04X}_");
                let expected: String = char::decode_utf16([high, low])
                    .map(Result::unwrap)
                    .collect();
                assert_eq!(unescape_xstring(&encoded), expected);
            }
        }
    }

    #[test]
    fn xstring_escapes_round_trip_every_text_exactly() {
        // What Excel and LibreOffice write, and why: forbidden controls and
        // a carriage return become `_xHHHH_`; text shaped like an escape
        // keeps its underscore as `_x005F_`.
        assert_eq!(escape_xstring("a\u{B}b"), "a_x000B_b");
        assert_eq!(escape_xstring("a\r\nb\tc"), "a_x000D_\nb\tc");
        assert_eq!(
            escape_xstring("\u{0}\u{1F}\u{FFFF}"),
            "_x0000__x001F__xFFFF_"
        );
        assert_eq!(escape_xstring("_x0041_"), "_x005F_x0041_");
        assert_eq!(escape_xstring("_x005f_"), "_x005F_x005f_");
        assert_eq!(escape_xstring("_x00G1_ _x41_ a_b"), "_x00G1_ _x41_ a_b");
        assert_eq!(
            escape_xstring("R&D <\"x\">"),
            "R&amp;D &lt;&quot;x&quot;&gt;"
        );
        // What readers decode: Excel's uppercase and LibreOffice's lowercase
        // hex alike, an escaped underscore once, and nothing that names no
        // character.
        assert_eq!(unescape_xstring("line1_x000D_\nline2"), "line1\r\nline2");
        assert_eq!(unescape_xstring("a_x000b_b"), "a\u{B}b");
        assert_eq!(unescape_xstring("_x005F_x0041_"), "_x0041_");
        assert_eq!(unescape_xstring("_x0041__x0042_"), "AB");
        assert_eq!(unescape_xstring("_xD800_ _x12_"), "_xD800_ _x12_");
        for text in [
            "",
            "plain",
            "Slide text\u{B}second line",
            "line1\r\nline2",
            "_x0041_",
            "_x005F_",
            "_x005F_x0041_",
            "__x0041__",
            "\u{1}\u{2}_x0001_\u{FFFE}",
            "ends with _x",
            "émoji 😀 _x00E9_",
        ] {
            let escaped = escape_xstring(text);
            assert!(
                xml_part_problem(&format!("<t>{escaped}</t>")).is_none(),
                "{escaped}"
            );
            let parsed = quick_xml::escape::unescape(&escaped).unwrap();
            assert_eq!(unescape_xstring(&parsed), text, "{escaped}");
        }
    }

    #[test]
    fn xml_part_problems_name_what_office_readers_reject() {
        assert_eq!(
            xml_part_problem(r#"<a xmlns:r="r"><b r:id="1">x</b></a>"#),
            None
        );
        assert_eq!(
            xml_part_problem("\u{FEFF}<?xml version=\"1.0\"?><a/>"),
            None
        );
        for (xml, problem) in [
            ("<t>a\u{B}b</t>", "character U+000B is not allowed in XML"),
            ("<t>a&#11;b</t>", "character U+000B is not allowed in XML"),
            ("<t v=\"&#x1;\"/>", "character U+0001 is not allowed in XML"),
            ("<a><r:b/></a>", "prefix r is not declared"),
            ("<a><b r:id=\"1\"/></a>", "prefix r is not declared"),
            ("<a><b></a>", ""),
            ("<a><b>", "an element is not closed"),
            ("<a/><b/>", "the part has 2 root elements, not one"),
            ("<a>&nbsp;</a>", "does not resolve"),
        ] {
            let found = xml_part_problem(xml).unwrap_or_else(|| panic!("{xml} passed"));
            assert!(found.contains(problem), "{xml}: {found}");
        }
    }

    #[test]
    fn rewrite_preserves_unnamed_parts_and_appends_new_ones() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("pkg.zip");
        {
            let file = std::fs::File::create(&source).expect("create");
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            write_zip_text(&mut zip, "keep.xml", "<keep/>", options).expect("keep");
            write_zip_text(&mut zip, "swap.xml", "<old/>", options).expect("swap");
            zip.finish().expect("finish");
        }
        let output = dir.path().join("out.zip");
        let mut replacements = BTreeMap::new();
        replacements.insert("swap.xml".to_string(), b"<new/>".to_vec());
        replacements.insert("added.xml".to_string(), b"<added/>".to_vec());
        rewrite_zip_with_replacements(&source, &output, replacements).expect("rewrite");

        let bytes = std::fs::read(&output).expect("read");
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("archive");
        assert_eq!(zip_text(&mut archive, "keep.xml").unwrap(), "<keep/>");
        assert_eq!(zip_text(&mut archive, "swap.xml").unwrap(), "<new/>");
        assert_eq!(zip_text(&mut archive, "added.xml").unwrap(), "<added/>");
        assert_eq!(zip_text_optional(&mut archive, "absent.xml").unwrap(), None);
    }

    #[test]
    fn template_pptx_contains_wired_slide_parts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("deck.pptx");
        let bullets = vec!["First point".to_string()];
        let slides = [SlideText {
            title: "Title",
            bullets: &bullets,
            notes: &[],
        }];
        write_template_pptx(&path, &slides).expect("write");

        let file = std::fs::File::open(&path).expect("open");
        let mut archive = zip::ZipArchive::new(file).expect("archive");
        let names = zip_names(&mut archive).expect("names");
        for required in [
            "[Content_Types].xml",
            "_rels/.rels",
            "ppt/presentation.xml",
            "ppt/_rels/presentation.xml.rels",
            "ppt/slides/slide1.xml",
        ] {
            assert!(names.contains(&required.to_string()), "missing {required}");
        }
        let slide = zip_text(&mut archive, "ppt/slides/slide1.xml").expect("slide");
        assert!(slide.contains("First point"));
        assert!(write_template_pptx(&path, &[]).is_err());
    }

    #[test]
    fn docx_content_types_appends_extra_overrides() {
        let base = docx_content_types(&[]);
        assert!(base.contains("/word/document.xml"));
        assert!(!base.contains("/word/settings.xml"));
        let with_settings = docx_content_types(&[(
            "/word/settings.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml",
        )]);
        assert!(with_settings.contains(r#"PartName="/word/settings.xml""#));
    }
}
