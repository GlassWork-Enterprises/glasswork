// This file has been modified by GlassWork Enterprises Inc. relative to
// chromiumoxide_fetcher 0.9.1: use and test ZIP 9's bounded extractor; see PATCHES.md.
use super::{backend, ZipArchive};
use backend::{result::ZipError, write::SimpleFileOptions, ZipWriter};
use std::io::{Cursor, Write};

fn symlink(target: &str) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .add_symlink("link", target, SimpleFileOptions::default())
        .unwrap();
    writer.finish().unwrap().into_inner()
}

#[test]
fn oversized_declared_symlink_is_refused_before_allocation_or_publication() {
    let mut bytes = symlink("data");
    let central = bytes.windows(4).position(|b| b == b"PK\x01\x02").unwrap();
    let name_len =
        u16::from_le_bytes(bytes[central + 28..central + 30].try_into().unwrap()) as usize;
    let old_extra =
        u16::from_le_bytes(bytes[central + 30..central + 32].try_into().unwrap()) as usize;
    let extra_start = central + 46 + name_len + old_extra;
    bytes[central + 24..central + 28].copy_from_slice(&u32::MAX.to_le_bytes());
    bytes[central + 30..central + 32].copy_from_slice(&((old_extra + 12) as u16).to_le_bytes());
    let extra = [
        1u16.to_le_bytes().as_slice(),
        8u16.to_le_bytes().as_slice(),
        (1u64 << 62).to_le_bytes().as_slice(),
    ]
    .concat();
    bytes.splice(extra_start..extra_start, extra);
    let end = bytes.windows(4).rposition(|b| b == b"PK\x05\x06").unwrap();
    let size = u32::from_le_bytes(bytes[end + 12..end + 16].try_into().unwrap());
    bytes[end + 12..end + 16].copy_from_slice(&(size + 12).to_le_bytes());
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("preserved.txt");
    std::fs::write(&marker, b"untouched").unwrap();
    let error = ZipArchive::new(Cursor::new(bytes))
        .unwrap()
        .extract(root.path())
        .unwrap_err();
    assert!(matches!(error, ZipError::InvalidArchive(_)), "{error}");
    assert!(
        error.to_string().contains("symlink target declares"),
        "{error}"
    );
    assert_eq!(std::fs::read(marker).unwrap(), b"untouched");
    assert!(std::fs::symlink_metadata(root.path().join("link")).is_err());
}

#[test]
fn oversized_target_is_an_archive_error_not_an_os_symlink_failure() {
    let root = tempfile::tempdir().unwrap();
    let error = ZipArchive::new(Cursor::new(symlink(&"x".repeat(4097))))
        .unwrap()
        .extract(root.path())
        .unwrap_err();
    assert!(matches!(error, ZipError::InvalidArchive(_)), "{error}");
    assert!(std::fs::symlink_metadata(root.path().join("link")).is_err());
}

#[cfg(unix)]
#[test]
fn legitimate_relative_framework_symlinks_and_contents_survive() {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("versions/v1/Chrome", SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"synthetic browser").unwrap();
    writer
        .add_symlink("versions/current", "v1", SimpleFileOptions::default())
        .unwrap();
    let bytes = writer.finish().unwrap().into_inner();
    let root = tempfile::tempdir().unwrap();
    ZipArchive::new(Cursor::new(bytes))
        .unwrap()
        .extract(root.path())
        .unwrap();
    assert_eq!(
        std::fs::read(root.path().join("versions/current/Chrome")).unwrap(),
        b"synthetic browser"
    );
    assert_eq!(
        std::fs::read_link(root.path().join("versions/current")).unwrap(),
        std::path::Path::new("v1")
    );
}
