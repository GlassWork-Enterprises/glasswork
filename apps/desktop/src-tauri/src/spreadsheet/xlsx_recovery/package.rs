//! Explicit recovery only. No ordinary-import fallback calls this module.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    io::{Cursor, Read, Write},
    path::Path,
};

/// Validated bytes are opaque to consumers; metadata is read-only.
/// ```compile_fail
/// use gw_explicit_xlsx_recovery_prototype::package::RecoveredCopy;
/// let _ = RecoveredCopy { bytes: vec![], changed_parts: vec![], source_sha256: String::new(), disclosure: String::new() };
/// ```
#[derive(Debug)]
pub struct RecoveredCopy {
    bytes: Vec<u8>,
    changed_parts: Vec<String>,
    source_sha256: String,
    disclosure: String,
}
impl RecoveredCopy {
    pub fn changed_parts(&self) -> &[String] {
        &self.changed_parts
    }
    pub fn source_sha256(&self) -> &str {
        &self.source_sha256
    }
    pub fn disclosure(&self) -> &str {
        &self.disclosure
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Publication {
    Published,
    PublishedDurabilityUncertain,
}

fn relationships(xml: &str) -> Result<BTreeMap<String, BTreeMap<String, String>>> {
    let nodes = elements(xml, false)?;
    if nodes.first().map(|x| (&*x.0, x.1.as_slice())) != Some(("Relationships", PKG)) {
        return Err("wrong relationship root".into());
    }
    let mut map = BTreeMap::new();
    for (local, ns, a, depth) in nodes.iter().skip(1) {
        if local != "Relationship" || ns != PKG || *depth != 1 {
            return Err("invalid relationship structure".into());
        }
        if signature_kind(&required(a, "Type")?) {
            return Err("signed workbook refused".into());
        }
        if map.insert(required(a, "Id")?, a.clone()).is_some() {
            return Err("duplicate relationship ID".into());
        }
    }
    Ok(map)
}

fn repair_drawings(parts: &mut BTreeMap<String, String>) -> Result<Vec<String>> {
    const DRAWING_CT: &str = "application/vnd.openxmlformats-officedocument.drawing+xml";
    const DRAWING_NS: &[u8] =
        b"http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";
    let types = elements(
        parts
            .get("[Content_Types].xml")
            .ok_or("missing content types")?,
        false,
    )?;
    let overrides: BTreeMap<_, _> = types
        .iter()
        .filter(|x| x.0 == "Override")
        .map(|x| {
            Ok((
                safe_part(&required(&x.2, "PartName")?)?,
                required(&x.2, "ContentType")?,
            ))
        })
        .collect::<Result<_>>()?;
    let keys: Vec<_> = parts
        .keys()
        .filter(|k| {
            k.starts_with("xl/worksheets/") && k.ends_with(".xml") && !k.contains("/_rels/")
        })
        .cloned()
        .collect();
    let mut changed = Vec::new();
    for key in keys {
        let xml = &parts[&key];
        let nodes = parse_elements(xml, Some("drawing"))?;
        let mut probe = NsReader::from_str(xml);
        let mut needs = false;
        loop {
            match probe.read_event().map_err(|e| e.to_string())? {
                Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == b"drawing" => {
                    for a in e.attributes() {
                        let a = a.map_err(|e| e.to_string())?;
                        if a.key.as_ref() == b"r:id"
                            && matches!(
                                probe.resolver().resolve_attribute(a.key).0,
                                ResolveResult::Unknown(_)
                            )
                        {
                            needs = true;
                        }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        if !needs {
            continue;
        }
        if nodes.first().map(|x| (&*x.0, x.1.as_slice())) != Some(("worksheet", MAIN))
            || nodes[0].2.contains_key("xmlns:r")
        {
            return Err("unsupported drawing recovery".into());
        }
        let drawings: Vec<_> = nodes.iter().filter(|x| x.0 == "drawing").collect();
        if drawings.len() != 1 {
            return Err("ambiguous drawing references".into());
        }
        let (local, ns, a, depth) = drawings[0];
        if local != "drawing"
            || ns != MAIN
            || *depth != 1
            || a.keys().any(|x| x.ends_with(":id") && x != "r:id")
        {
            return Err("invalid drawing reference".into());
        }
        let file = key
            .strip_prefix("xl/worksheets/")
            .ok_or("invalid worksheet path")?;
        if file.contains('/') {
            return Err("unsupported worksheet nesting".into());
        }
        let rel_name = format!("xl/worksheets/_rels/{file}.rels");
        let rels = relationships(
            parts
                .get(&rel_name)
                .ok_or("missing drawing relationships")?,
        )?;
        let rel = rels
            .get(&required(a, "r:id")?)
            .ok_or("missing drawing relationship")?;
        if rel.get("TargetMode").is_some_and(|x| x != "Internal")
            || required(rel, "Type")? != format!("{REL}/drawing")
        {
            return Err("external or wrong-type drawing relationship".into());
        }
        let target = required(rel, "Target")?;
        // Historical writer uses exactly ../drawings/<name>.xml. No generic
        // dot-segment normalization: anything else requires a separate review.
        let target = if let Some(t) = target.strip_prefix("../drawings/") {
            if t.contains('/') {
                return Err("nested drawing target".into());
            }
            safe_part(&format!("xl/drawings/{t}"))?
        } else if target.starts_with("/xl/drawings/") {
            safe_part(&target)?
        } else {
            return Err("unsupported drawing target".into());
        };
        if overrides.get(&target).map(String::as_str) != Some(DRAWING_CT) {
            return Err("wrong drawing content type".into());
        }
        let drawing = elements(parts.get(&target).ok_or("missing drawing part")?, false)?;
        if drawing.first().map(|x| (&*x.0, x.1.as_slice())) != Some(("wsDr", DRAWING_NS)) {
            return Err("wrong drawing root".into());
        }
        let repaired = xml.replacen("<worksheet", &format!("<worksheet xmlns:r=\"{REL}\""), 1);
        elements(&repaired, false)?;
        parts.insert(key.clone(), repaired);
        changed.push(key);
    }
    Ok(changed)
}

/// `strict_validate` must be the production full import planner, before any
/// storage mutation. Tests exercise the boundary but do not replace host proof.
pub fn recover_copy_bytes(
    source: &[u8],
    explicit_consent: bool,
    strict_validate: impl FnOnce(&[u8]) -> Result<()>,
) -> Result<RecoveredCopy> {
    if !explicit_consent {
        return Err("explicit recovery consent required".into());
    }
    if source.len() > 32 * 1024 * 1024 {
        return Err("compressed package limit".into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(source)).map_err(|e| e.to_string())?;
    if archive.len() > 256 {
        return Err("package entry limit".into());
    }
    let mut declared = 0u64;
    for i in 0..archive.len() {
        let f = archive.by_index_raw(i).map_err(|e| e.to_string())?;
        declared = declared
            .checked_add(f.size())
            .ok_or("declared size overflow")?;
        if f.size() > 16 * 1024 * 1024 || declared > 64 * 1024 * 1024 {
            return Err("declared expansion limit".into());
        }
    }
    archive
        .validate_header_consistency()
        .map_err(|e| format!("ambiguous ZIP package: {e}"))?;
    let mut bytes: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut xml = BTreeMap::new();
    let mut total = 0usize;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        let key = entry.name().map_err(|e| e.to_string())?.into_owned();
        if entry.is_dir() {
            continue;
        }
        if safe_part(&key)? != key
            || (key.to_ascii_lowercase().starts_with("_xmlsignatures/")
                || key
                    .to_ascii_lowercase()
                    .ends_with("vbaprojectsignature.bin"))
        {
            return Err("noncanonical or signed package".into());
        }
        if entry.unix_mode().is_some_and(|x| x & 0o170000 == 0o120000) {
            return Err("symlink ZIP part".into());
        }
        let mut data = Vec::new();
        Read::by_ref(&mut entry)
            .take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        if data.len() > 16 * 1024 * 1024 {
            return Err("part expansion limit".into());
        }
        total = total
            .checked_add(data.len())
            .ok_or("package size overflow")?;
        if total > 64 * 1024 * 1024 {
            return Err("package expansion limit".into());
        }
        if key.ends_with(".xml") || key.ends_with(".rels") {
            let text =
                String::from_utf8(data.clone()).map_err(|_| "non-UTF8 XML recovery unsupported")?;
            if key.ends_with(".rels") {
                relationships(&text)?;
            }
            xml.insert(key.clone(), text);
        }
        if bytes.insert(key, data).is_some() {
            return Err("duplicate ZIP part".into());
        }
    }
    // Drawing repair is proposed first so strict workbook validation can read
    // every referenced worksheet without tolerating unbound drawing prefixes.
    let mut changed = repair_drawings(&mut xml)?;
    let plan = plan_workbook_namespace_recovery(&xml)?;
    xml.insert("xl/workbook.xml".into(), plan.workbook_xml);
    changed.extend(plan.changed_parts);
    changed.sort();
    for key in &changed {
        bytes.insert(key.clone(), xml[key].as_bytes().to_vec());
    }
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (key, data) in bytes {
        writer
            .start_file(
                key,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .map_err(|e| e.to_string())?;
        writer.write_all(&data).map_err(|e| e.to_string())?;
    }
    let repaired = writer.finish().map_err(|e| e.to_string())?.into_inner();
    strict_validate(&repaired)?;
    Ok(RecoveredCopy {bytes:repaired,changed_parts:changed,source_sha256:format!("{:x}",Sha256::digest(source)),disclosure:"Recovered a separate copy by adding missing relationship namespace declarations. Original bytes were not changed. ZIP container metadata/compression was rewritten; unchanged member contents were retained. This structure does not establish who created the file.".into()})
}

/// The destination must be a user-selected NEW file. Never overwrites existing
/// files, including the original or an existing symlink. Stage privately and
/// publish using tempfile's no-clobber operation, not a check-then-rename.
pub fn publish_new_copy(copy: &RecoveredCopy, destination: &Path) -> Result<Publication> {
    let parent = destination.parent().ok_or("destination has no parent")?;
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    staged.write_all(&copy.bytes).map_err(|e| e.to_string())?;
    staged.as_file().sync_all().map_err(|e| e.to_string())?;
    staged.persist_noclobber(destination).map_err(|_| {
        "Could not publish recovery copy without overwriting; choose a new destination".to_string()
    })?;
    // The file now exists even if directory synchronization fails. Never turn
    // this into a generic retry error that could hide a completed publication.
    #[cfg(unix)]
    {
        if std::fs::File::open(parent)
            .and_then(|f| f.sync_all())
            .is_ok()
        {
            Ok(Publication::Published)
        } else {
            Ok(Publication::PublishedDurabilityUncertain)
        }
    }
    #[cfg(not(unix))]
    {
        Ok(Publication::PublishedDurabilityUncertain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parts(drawing: bool) -> BTreeMap<String, Vec<u8>> {
        let mut p=BTreeMap::from([
            ("xl/workbook.xml".into(),format!("<workbook xmlns=\"{}\"><sheets><sheet name=\"恢复 Ω\" r:id=\"r1\"/></sheets></workbook>",String::from_utf8_lossy(MAIN)).into_bytes()),
            ("xl/_rels/workbook.xml.rels".into(),format!("<Relationships xmlns=\"{}\"><Relationship Id=\"r1\" Type=\"{REL}/worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>",String::from_utf8_lossy(PKG)).into_bytes()),
            ("[Content_Types].xml".into(),format!("<Types xmlns=\"{}\"><Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"{WORKSHEET}\"/>{}</Types>",String::from_utf8_lossy(CT),if drawing {"<Override PartName=\"/xl/drawings/drawing1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.drawing+xml\"/>"}else{""}).into_bytes()),
            ("xl/worksheets/sheet1.xml".into(),format!("<worksheet xmlns=\"{}\"><sheetData/>{}</worksheet>",String::from_utf8_lossy(MAIN),if drawing {"<drawing r:id=\"d1\"/>"}else{""}).into_bytes()),
            ("opaque.bin".into(),vec![0,255,128,1]),
        ]);
        if drawing {
            p.insert("xl/worksheets/_rels/sheet1.xml.rels".into(),format!("<Relationships xmlns=\"{}\"><Relationship Id=\"d1\" Type=\"{REL}/drawing\" Target=\"../drawings/drawing1.xml\"/></Relationships>",String::from_utf8_lossy(PKG)).into_bytes());
            p.insert("xl/drawings/drawing1.xml".into(),b"<xdr:wsDr xmlns:xdr=\"http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing\"/>".to_vec());
        }
        p
    }
    fn zip(p: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (k, v) in p {
            w.start_file(
                k,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            w.write_all(v).unwrap();
        }
        w.finish().unwrap().into_inner()
    }
    fn read(b: &[u8]) -> BTreeMap<String, Vec<u8>> {
        let mut a = zip::ZipArchive::new(Cursor::new(b)).unwrap();
        let mut out = BTreeMap::new();
        for i in 0..a.len() {
            let mut f = a.by_index(i).unwrap();
            let n = f.name().unwrap().into_owned();
            let mut b = Vec::new();
            f.read_to_end(&mut b).unwrap();
            out.insert(n, b);
        }
        out
    }
    fn strict_component(b: &[u8]) -> Result<()> {
        for (k, v) in read(b) {
            if k.ends_with(".xml") || k.ends_with(".rels") {
                elements(std::str::from_utf8(&v).map_err(|e| e.to_string())?, false)?;
            }
        }
        Ok(())
    }
    #[test]
    fn v02_v03_preserve_all_unmodified_member_bytes() {
        for drawing in [false, true] {
            let p = parts(drawing);
            let source = zip(&p);
            let before = source.clone();
            let r = recover_copy_bytes(&source, true, strict_component).unwrap();
            assert_eq!(source, before);
            let repaired = read(&r.bytes);
            assert_eq!(p.len(), repaired.len());
            for (k, v) in &p {
                if !r.changed_parts.contains(k) {
                    assert_eq!(v, &repaired[k], "{k}");
                }
            }
            assert_eq!(r.changed_parts.len(), if drawing { 2 } else { 1 });
            assert!(r.disclosure.contains("Original bytes were not changed"));
        }
    }
    #[test]
    fn consent_and_final_validation_gate_output() {
        let source = zip(&parts(false));
        assert!(recover_copy_bytes(&source, false, |_| panic!(
            "must not validate without consent"
        ))
        .is_err());
        assert!(recover_copy_bytes(&source, true, |_| Err(
            "synthetic strict planner refusal".into()
        ))
        .is_err());
    }
    #[test]
    fn signed_and_wrong_drawing_relationships_refuse() {
        let mut p = parts(false);
        p.insert("_xmlsignatures/sig.xml".into(), b"signature".to_vec());
        assert!(recover_copy_bytes(&zip(&p), true, strict_component).is_err());
        for (old, new) in [
            ("/drawing\"", "/worksheet\""),
            ("../drawings/drawing1.xml", "../../escape.xml"),
            ("Target=", "TargetMode=\"External\" Target="),
        ] {
            let mut p = parts(true);
            let key = "xl/worksheets/_rels/sheet1.xml.rels";
            let xml = String::from_utf8(p[key].clone()).unwrap().replace(old, new);
            p.insert(key.into(), xml.into_bytes());
            assert!(recover_copy_bytes(&zip(&p), true, strict_component).is_err());
        }
    }
    #[test]
    fn vba_signature_markers_refuse_before_publication() {
        let mut p = parts(false);
        p.insert("xl/vbaProjectSignature.bin".into(), vec![1, 2, 3]);
        assert!(recover_copy_bytes(&zip(&p), true, strict_component)
            .unwrap_err()
            .contains("signed"));
        let mut p = parts(false);
        let text = String::from_utf8(p["[Content_Types].xml"].clone())
            .unwrap()
            .replace(
                WORKSHEET,
                "application/vnd.ms-office.vbaProjectSignatureAgile",
            );
        p.insert("[Content_Types].xml".into(), text.into_bytes());
        assert!(recover_copy_bytes(&zip(&p), true, strict_component)
            .unwrap_err()
            .contains("signed"));
    }
    #[test]
    fn publication_never_overwrites_existing_original_or_destination() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.xlsx");
        let source = zip(&parts(false));
        std::fs::write(&original, &source).unwrap();
        let copy = recover_copy_bytes(&source, true, strict_component).unwrap();
        assert!(publish_new_copy(&copy, &original).is_err());
        assert_eq!(std::fs::read(&original).unwrap(), source);
        let dest = dir.path().join("recovered.xlsx");
        publish_new_copy(&copy, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), copy.bytes);
        assert!(publish_new_copy(&copy, &dest).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), copy.bytes);
    }
    #[test]
    fn physical_duplicates_refuse_both_orders_and_deflate_control_recovers() {
        for source in [
            include_bytes!("fixtures/duplicate-first.xlsx").as_slice(),
            include_bytes!("fixtures/duplicate-last.xlsx").as_slice(),
        ] {
            assert!(recover_copy_bytes(source, true, |_| panic!(
                "ambiguous ZIP must not reach final validation"
            ))
            .is_err());
        }
        assert!(recover_copy_bytes(
            include_bytes!("fixtures/valid-deflate.xlsx"),
            true,
            strict_component
        )
        .is_ok());
    }
    #[test]
    fn competing_publications_keep_exactly_one_complete_copy() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("recovered.xlsx");
        let source = zip(&parts(false));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        std::thread::scope(|scope| {
            let mut joins = Vec::new();
            for _ in 0..2 {
                let barrier = barrier.clone();
                let dest = &dest;
                let source = &source;
                joins.push(scope.spawn(move || {
                    let copy = recover_copy_bytes(source, true, strict_component).unwrap();
                    barrier.wait();
                    publish_new_copy(&copy, dest).is_ok()
                }));
            }
            assert_eq!(
                joins
                    .into_iter()
                    .map(|j| usize::from(j.join().unwrap()))
                    .sum::<usize>(),
                1
            );
        });
        let published = std::fs::read(dest).unwrap();
        strict_component(&published).unwrap();
        assert_eq!(read(&published)["opaque.bin"], vec![0, 255, 128, 1]);
    }
}
