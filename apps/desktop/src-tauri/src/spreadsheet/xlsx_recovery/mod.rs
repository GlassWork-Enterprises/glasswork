//! Held recovery prototype. The package module admits ZIP snapshots and stages
//! new copies; this XML planner alone has no ZIP or filesystem operations.
use quick_xml::{events::Event, name::ResolveResult, NsReader};
use std::collections::{BTreeMap, BTreeSet};
pub(crate) mod host;
pub mod package;

const MAIN: &[u8] = b"http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG: &[u8] = b"http://schemas.openxmlformats.org/package/2006/relationships";
const CT: &[u8] = b"http://schemas.openxmlformats.org/package/2006/content-types";
const WORKSHEET: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
type Result<T> = std::result::Result<T, String>;
type XmlElement = (String, Vec<u8>, BTreeMap<String, String>, usize);
fn signature_kind(value: &str) -> bool {
    let kind = value.to_ascii_lowercase();
    kind.contains("digital-signature") || kind.contains("vbaprojectsignature")
}

#[derive(Debug, PartialEq, Eq)]
pub struct RecoveryPlan {
    pub workbook_xml: String,
    pub changed_parts: Vec<String>,
}

fn attrs(element: &quick_xml::events::BytesStart<'_>) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for a in element.attributes() {
        let a = a.map_err(|e| e.to_string())?;
        let key = std::str::from_utf8(a.key.as_ref())
            .map_err(|e| e.to_string())?
            .to_owned();
        let raw = std::str::from_utf8(&a.value).map_err(|e| e.to_string())?;
        let value = quick_xml::escape::unescape(raw)
            .map_err(|e| e.to_string())?
            .into_owned();
        if result.insert(key, value).is_some() {
            return Err("duplicate attribute".into());
        }
    }
    Ok(result)
}

fn required(a: &BTreeMap<String, String>, key: &str) -> Result<String> {
    a.get(key)
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .ok_or_else(|| format!("missing {key}"))
}

fn safe_part(value: &str) -> Result<String> {
    let value = value.strip_prefix('/').unwrap_or(value);
    if value.is_empty()
        || value.contains(['\\', ':', '%', '?', '#'])
        || value
            .split('/')
            .any(|x| x.is_empty() || x == "." || x == "..")
    {
        return Err("unsafe part name".into());
    }
    Ok(value.to_owned())
}

/// Parse and namespace-check one XML part, permitting only unbound r:id on
/// workbook sheet elements when collecting the explicit repair proposal.
fn elements(xml: &str, allow_sheet_repair: bool) -> Result<Vec<XmlElement>> {
    parse_elements(xml, allow_sheet_repair.then_some("sheet"))
}
fn parse_elements(xml: &str, repair_element: Option<&str>) -> Result<Vec<XmlElement>> {
    if xml.starts_with('\u{feff}') {
        return Err("BOM recovery not yet supported".into());
    }
    let mut reader = NsReader::from_str(xml);
    let mut out = Vec::new();
    let mut depth: usize = 0;
    let mut count = 0;
    loop {
        count += 1;
        if count > 4096 {
            return Err("XML event limit".into());
        }
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) | Event::Empty(e) => {
                if depth >= 64 {
                    return Err("XML resource limit".into());
                }
                let qname = e.name();
                let (ns, local) = reader.resolver().resolve_element(qname);
                let ns = match ns {
                    ResolveResult::Bound(n) => n.as_ref().to_vec(),
                    ResolveResult::Unbound => Vec::new(),
                    _ => return Err("unbound element prefix".into()),
                };
                let local = std::str::from_utf8(local.as_ref())
                    .map_err(|e| e.to_string())?
                    .to_owned();
                for a in e.attributes() {
                    let a = a.map_err(|e| e.to_string())?;
                    if repair_element == Some(local.as_str()) && a.key.as_ref() == b"r:id" {
                        if let ResolveResult::Bound(n) =
                            reader.resolver().resolve_attribute(a.key).0
                        {
                            if n.as_ref() != REL.as_bytes() {
                                return Err("wrong bound relationship namespace".into());
                            }
                        }
                    }
                    if matches!(
                        reader.resolver().resolve_attribute(a.key).0,
                        ResolveResult::Unknown(_)
                    ) && !(repair_element == Some(local.as_str())
                        && ns == MAIN
                        && a.key.as_ref() == b"r:id")
                    {
                        return Err("unbound attribute prefix".into());
                    }
                }
                let a = attrs(&e)?;
                if depth == 0 && !out.is_empty() {
                    return Err("multiple XML roots".into());
                }
                out.push((local, ns, a, depth));
                // Empty events do not increase nesting. The event's source ends
                // in '/>'; use the reader position to distinguish the two.
                let end = reader.buffer_position() as usize;
                if !xml[..end].trim_end().ends_with("/>") {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth = depth.checked_sub(1).ok_or("invalid nesting")?;
            }
            Event::DocType(_) => return Err("DOCTYPE is not supported for recovery".into()),
            Event::Text(e)
                if depth == 0 && !(e.as_ref() as &[u8]).iter().all(u8::is_ascii_whitespace) =>
            {
                return Err("text outside root".into())
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if depth != 0 {
        return Err("unfinished XML".into());
    }
    Ok(out)
}

/// Returns a proposal from immutable, admitted XML parts. Never changes input.
/// This planner requires bound drawings. The package orchestrator validates and
/// repairs eligible v03 drawings before calling it; there is no normal-import fallback.
pub fn plan_workbook_namespace_recovery(parts: &BTreeMap<String, String>) -> Result<RecoveryPlan> {
    if parts.len() > 128
        || parts.values().any(|x| x.len() > 4 * 1024 * 1024)
        || parts.values().map(String::len).sum::<usize>() > 16 * 1024 * 1024
    {
        return Err("package resource limit".into());
    }
    for key in parts.keys() {
        if safe_part(key)? != *key {
            return Err("noncanonical admitted part key".into());
        }
    }
    if parts
        .keys()
        .any(|k| k.to_ascii_lowercase().starts_with("_xmlsignatures/"))
    {
        return Err("signed package recovery is not supported".into());
    }
    let workbook = parts.get("xl/workbook.xml").ok_or("missing workbook")?;
    let sheets = elements(workbook, true)?;
    if sheets.first().map(|x| (&*x.0, x.1.as_slice())) != Some(("workbook", MAIN)) {
        return Err("wrong workbook root".into());
    }
    // Adding a root declaration must not shadow a conflicting root binding.
    if sheets[0].2.contains_key("xmlns:r") {
        return Err("root already binds r; no supported repair".into());
    }
    let repaired = workbook.replacen("<workbook", &format!("<workbook xmlns:r=\"{REL}\""), 1);
    if repaired == *workbook {
        return Err("unsupported root spelling".into());
    }
    let repaired_nodes = elements(&repaired, false)?;
    let mut references = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut candidate = false;
    let mut probe = NsReader::from_str(workbook);
    loop {
        match probe.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == b"sheet" => {
                for a in e.attributes() {
                    let a = a.map_err(|e| e.to_string())?;
                    if a.key.as_ref() == b"r:id"
                        && matches!(
                            probe.resolver().resolve_attribute(a.key).0,
                            ResolveResult::Unknown(_)
                        )
                    {
                        candidate = true;
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let mut parent = String::new();
    let mut parent_namespace = Vec::new();
    let mut containers = 0;
    for (local, ns, a, depth) in &sheets {
        if *depth == 1 {
            parent = local.clone();
            parent_namespace = ns.clone();
            if local == "sheets" && ns == MAIN {
                containers += 1;
            }
        }
        if local != "sheet" {
            continue;
        }
        if ns != MAIN || *depth != 2 || parent != "sheets" || parent_namespace != MAIN {
            return Err("unexpected sheet placement".into());
        }
        let name = required(a, "name")?;
        if !names.insert(name.to_uppercase()) {
            return Err("duplicate sheet name".into());
        }
        let id = required(a, "r:id")?;
        if !references.insert(id) {
            return Err("duplicate sheet relationship".into());
        }
        if a.keys().any(|k| k.ends_with(":id") && k != "r:id") {
            return Err("ambiguous relationship attribute".into());
        }
        if let Some(bound) = a.get("xmlns:r") {
            if bound != REL {
                return Err("wrong local r binding".into());
            }
        }
    }
    if containers != 1
        || references.is_empty()
        || !candidate
        || repaired_nodes.len() != sheets.len()
    {
        return Err("no supported repair".into());
    }
    let rels = elements(
        parts
            .get("xl/_rels/workbook.xml.rels")
            .ok_or("missing relationships")?,
        false,
    )?;
    if rels.first().map(|x| (&*x.0, x.1.as_slice())) != Some(("Relationships", PKG)) {
        return Err("wrong relationship root".into());
    }
    let mut targets = BTreeMap::new();
    for (local, ns, a, depth) in rels.iter().skip(1) {
        if local != "Relationship" || ns != PKG || *depth != 1 {
            return Err("invalid relationship structure".into());
        }
        let id = required(a, "Id")?;
        if targets.insert(id, a).is_some() {
            return Err("duplicate relationship ID".into());
        }
    }
    let ctypes = elements(
        parts
            .get("[Content_Types].xml")
            .ok_or("missing content types")?,
        false,
    )?;
    if ctypes.first().map(|x| (&*x.0, x.1.as_slice())) != Some(("Types", CT)) {
        return Err("wrong content type root".into());
    }
    let mut overrides = BTreeMap::new();
    let mut defaults = BTreeSet::new();
    for (local, ns, a, depth) in ctypes.iter().skip(1) {
        if ns != CT || *depth != 1 || !matches!(local.as_str(), "Default" | "Override") {
            return Err("invalid content type structure".into());
        }
        let content_type = required(a, "ContentType")?;
        if signature_kind(&content_type) {
            return Err("signed package recovery is not supported".into());
        }
        if local == "Default" && !defaults.insert(required(a, "Extension")?) {
            return Err("duplicate default content type".into());
        }
        if local == "Override" {
            if ns != CT {
                return Err("wrong content type namespace".into());
            }
            if overrides
                .insert(
                    safe_part(&required(a, "PartName")?)?,
                    required(a, "ContentType")?,
                )
                .is_some()
            {
                return Err("duplicate content type".into());
            }
        }
    }
    let mut used_targets = BTreeSet::new();
    for id in references {
        let a = targets.get(&id).ok_or("missing relationship")?;
        if a.get("TargetMode").is_some_and(|x| x != "Internal")
            || required(a, "Type")? != format!("{REL}/worksheet")
        {
            return Err("external or wrong-type relationship".into());
        }
        let target = required(a, "Target")?;
        let target = if target.starts_with('/') {
            safe_part(&target)?
        } else {
            safe_part(&format!("xl/{target}"))?
        };
        if !used_targets.insert(target.clone()) {
            return Err("multiple sheets share a target".into());
        }
        if overrides.get(&target).map(String::as_str) != Some(WORKSHEET) {
            return Err("wrong worksheet content type".into());
        }
        let sheet = elements(parts.get(&target).ok_or("missing target part")?, false)?;
        if sheet.first().map(|x| (&*x.0, x.1.as_slice())) != Some(("worksheet", MAIN)) {
            return Err("wrong worksheet root".into());
        }
    }
    Ok(RecoveryPlan {
        workbook_xml: repaired,
        changed_parts: vec!["xl/workbook.xml".into()],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("xl/workbook.xml".into(), format!("<workbook xmlns=\"{}\"><sheets><sheet xmlns:r=\"{REL}\" name=\"First\" r:id=\"r1\"/><sheet name=\"恢复 Ω\" r:id=\"r2\"/></sheets></workbook>", String::from_utf8_lossy(MAIN))),
            ("xl/_rels/workbook.xml.rels".into(), format!("<Relationships xmlns=\"{}\"><Relationship Id=\"r1\" Type=\"{REL}/worksheet\" Target=\"worksheets/sheet1.xml\"/><Relationship Id=\"r2\" Type=\"{REL}/worksheet\" Target=\"worksheets/sheet2.xml\"/></Relationships>", String::from_utf8_lossy(PKG))),
            ("[Content_Types].xml".into(), format!("<Types xmlns=\"{}\"><Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"{WORKSHEET}\"/><Override PartName=\"/xl/worksheets/sheet2.xml\" ContentType=\"{WORKSHEET}\"/></Types>", String::from_utf8_lossy(CT))),
            ("xl/worksheets/sheet1.xml".into(), format!("<worksheet xmlns=\"{}\"><sheetData/></worksheet>", String::from_utf8_lossy(MAIN))),
            ("xl/worksheets/sheet2.xml".into(), format!("<worksheet xmlns=\"{}\"><sheetData/></worksheet>", String::from_utf8_lossy(MAIN))),
        ])
    }
    #[test]
    fn valid_repair_preserves_input_and_only_declares_namespace() {
        let parts = fixture();
        let before = parts.clone();
        let plan = plan_workbook_namespace_recovery(&parts).unwrap();
        assert_eq!(parts, before);
        assert_eq!(plan.changed_parts, ["xl/workbook.xml"]);
        assert_eq!(
            plan.workbook_xml,
            parts["xl/workbook.xml"].replacen(
                "<workbook",
                &format!("<workbook xmlns:r=\"{REL}\""),
                1
            )
        );
        assert!(plan.workbook_xml.contains("恢复 Ω"));
    }
    #[test]
    fn missing_empty_ambiguous_and_wrong_bound_ids_refuse() {
        for (old,new) in [(" r:id=\"r2\"", ""),("r:id=\"r2\"", "r:id=\" \""),("r:id=\"r2\"", "xmlns:z=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" z:id=\"r1\" r:id=\"r2\""),("<sheets>","<sheets xmlns:r=\"urn:wrong\">")] {
            let mut p=fixture();p.get_mut("xl/workbook.xml").unwrap().replace_range(.., &fixture()["xl/workbook.xml"].replace(old,new));
            assert!(plan_workbook_namespace_recovery(&p).is_err(), "{new}");
        }
    }
    #[test]
    fn duplicate_relationships_and_targets_refuse() {
        for (old, new) in [("Id=\"r2\"", "Id=\"r1\""), ("sheet2.xml", "sheet1.xml")] {
            let mut p = fixture();
            let xml = p.get_mut("xl/_rels/workbook.xml.rels").unwrap();
            *xml = xml.replace(old, new);
            assert!(plan_workbook_namespace_recovery(&p).is_err());
        }
    }
    #[test]
    fn external_traversal_wrong_type_and_missing_targets_refuse() {
        for (old, new) in [
            (
                "Target=\"worksheets/sheet2.xml\"",
                "TargetMode=\"External\" Target=\"worksheets/sheet2.xml\"",
            ),
            ("worksheets/sheet2.xml", "../escape.xml"),
            ("/worksheet\"", "/drawing\""),
        ] {
            let mut p = fixture();
            let xml = p.get_mut("xl/_rels/workbook.xml.rels").unwrap();
            *xml = xml.replace(old, new);
            assert!(plan_workbook_namespace_recovery(&p).is_err());
        }
        let mut p = fixture();
        p.remove("xl/worksheets/sheet2.xml");
        assert!(plan_workbook_namespace_recovery(&p).is_err());
    }
    #[test]
    fn wrong_content_type_and_v03_damage_refuse() {
        let mut p = fixture();
        let xml = p.get_mut("[Content_Types].xml").unwrap();
        *xml = xml.replace(WORKSHEET, "application/xml");
        assert!(plan_workbook_namespace_recovery(&p).is_err());
        let mut p = fixture();
        let xml = p.get_mut("xl/worksheets/sheet1.xml").unwrap();
        *xml = xml.replace("<sheetData/>", "<sheetData/><drawing r:id=\"d1\"/>");
        assert!(plan_workbook_namespace_recovery(&p).is_err());
    }
    #[test]
    fn already_valid_or_signed_or_oversize_inputs_refuse_repair() {
        let mut p = fixture();
        let xml = p.get_mut("xl/workbook.xml").unwrap();
        *xml = xml.replacen("<workbook", &format!("<workbook xmlns:r=\"{REL}\""), 1);
        assert!(plan_workbook_namespace_recovery(&p).is_err());
        let mut p = fixture();
        p.insert("_xmlsignatures/sig1.xml".into(), "signature".into());
        assert!(plan_workbook_namespace_recovery(&p).is_err());
        let mut p = fixture();
        p.insert("too-big.xml".into(), "x".repeat(4 * 1024 * 1024 + 1));
        assert!(plan_workbook_namespace_recovery(&p).is_err());
    }
    #[test]
    fn inherited_valid_binding_and_wrong_parent_are_not_repaired() {
        let mut p = fixture();
        let xml = p.get_mut("xl/workbook.xml").unwrap();
        *xml = xml.replace("<sheets>", &format!("<sheets xmlns:r=\"{REL}\">"));
        assert!(plan_workbook_namespace_recovery(&p).is_err());
        let mut p = fixture();
        let xml = p.get_mut("xl/workbook.xml").unwrap();
        *xml = xml.replace("sheets>", "other>");
        assert!(plan_workbook_namespace_recovery(&p).is_err());
    }
    #[test]
    fn review_counterexamples_refuse() {
        let mut p = fixture();
        let xml = p.get_mut("xl/workbook.xml").unwrap();
        *xml = xml
            .replace("<sheets>", "<sheets/><x:sheets xmlns:x=\"urn:foreign\">")
            .replace("</sheets>", "</x:sheets>");
        assert!(plan_workbook_namespace_recovery(&p).is_err());
        let mut p = fixture();
        let xml = p.get_mut("[Content_Types].xml").unwrap();
        *xml = xml
            .replace("<Override", "<Wrapper><Override")
            .replace("/></Types>", "/></Wrapper></Types>");
        assert!(plan_workbook_namespace_recovery(&p).is_err());
        let mut p = fixture();
        p.insert("/_xmlsignatures/sig1.xml".into(), "signature".into());
        assert!(plan_workbook_namespace_recovery(&p).is_err());
        let mut p = fixture();
        p.insert("_XMLSIGNATURES/sig1.xml".into(), "signature".into());
        assert!(plan_workbook_namespace_recovery(&p).is_err());
        assert!(elements(&format!("{}{}", "<x>".repeat(65), "</x>".repeat(65)), false).is_err());
        assert!(elements(&format!("<x>{}</x>", "<!--comment-->".repeat(4096)), false).is_err());
    }
}
