//! UTF-8 file reads for agent tools and conversation document outputs.

use std::path::Path;

pub(crate) const READ_TEXT_CAP_BYTES: usize = 512 * 1024;

/// Read a UTF-8 text file, truncating at `cap` bytes on a char boundary.
/// Returns the text and whether it was truncated; binary files are rejected.
pub(crate) async fn read_text_capped(path: &Path, cap: usize) -> Result<(String, bool), String> {
    let (text, total) = read_text_prefix(path, cap).await.map_err(|error| {
        if error.kind() == std::io::ErrorKind::InvalidData {
            format!("{} is not a UTF-8 text file", path.display())
        } else {
            format!("failed to read {}: {error}", path.display())
        }
    })?;
    let truncated = total > text.len() as u64;
    Ok((text, truncated))
}

/// Keep the largest complete UTF-8 prefix that fits, while counting and
/// validating the rest for callers that report omitted bytes.
pub(super) async fn read_text_prefix(path: &Path, cap: usize) -> std::io::Result<(String, u64)> {
    let mut text = String::new();
    let mut total = 0;
    visit_utf8_chunks(path, |chunk| {
        if total < cap as u64 {
            let mut end = chunk.len().min(cap - total as usize);
            while !chunk.is_char_boundary(end) {
                end -= 1;
            }
            text.push_str(&chunk[..end]);
        }
        total += chunk.len() as u64;
    })
    .await?;
    Ok((text, total))
}

async fn visit_utf8_chunks(path: &Path, mut visit: impl FnMut(&str)) -> std::io::Result<()> {
    use tokio::io::AsyncReadExt;

    let mut file = tokio::fs::File::open(path).await?;
    let mut buffer = vec![0; 8192];
    let mut carry = 0;
    loop {
        let read = file.read(&mut buffer[carry..]).await?;
        if read == 0 {
            if carry != 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
            }
            break;
        }
        let length = carry + read;
        // A chunk can end inside a UTF-8 character. Carry its prefix into the next read.
        let valid = match std::str::from_utf8(&buffer[..length]) {
            Ok(chunk) => chunk,
            Err(error) if error.error_len().is_none() => {
                std::str::from_utf8(&buffer[..error.valid_up_to()]).expect("validated UTF-8 prefix")
            }
            Err(_) => return Err(std::io::Error::from(std::io::ErrorKind::InvalidData)),
        };
        visit(valid);
        let consumed = valid.len();
        carry = length - consumed;
        buffer.copy_within(consumed..length, 0);
    }
    Ok(())
}

/// A validated, one-based inclusive range for a UTF-8 file.
pub(super) struct LineRange {
    start: u64,
    end: u64,
}

impl LineRange {
    pub(super) fn parse(
        start: Option<&serde_json::Value>,
        end: Option<&serde_json::Value>,
    ) -> Result<Option<Self>, String> {
        if start.is_none() && end.is_none() {
            return Ok(None);
        }
        let (Some(start), Some(end)) = (
            start.and_then(serde_json::Value::as_u64),
            end.and_then(serde_json::Value::as_u64),
        ) else {
            return Err("startLine and endLine must be positive integers provided together".into());
        };
        if start == 0 || end == 0 {
            return Err("startLine and endLine are 1-based and must be at least 1".into());
        }
        if start > end {
            return Err(format!(
                "Invalid line range: startLine {start} is greater than endLine {end}"
            ));
        }
        Ok(Some(Self { start, end }))
    }

    pub(super) async fn read(&self, path: &Path) -> Result<String, String> {
        use std::fmt::Write;

        let cap = READ_TEXT_CAP_BYTES;
        let too_large =
            "Requested line range is too large; choose a narrower startLine/endLine slice";
        let invalid_utf8 = || format!("{} is not a UTF-8 text file", path.display());
        let io_error = |error| super::tools::read_failure_message(path, &error);
        let mut selected = String::new();
        let mut oversized = false;
        let mut line = 1;
        let mut partial_line = false;
        visit_utf8_chunks(path, |valid| {
            for part in valid.split_inclusive('\n') {
                if !oversized && (self.start..=self.end).contains(&line) {
                    oversized = selected.len() + part.len() > cap;
                    if !oversized {
                        selected.push_str(part);
                    }
                }
                partial_line = !part.ends_with('\n');
                if !partial_line {
                    line += 1;
                }
            }
        })
        .await
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::InvalidData {
                invalid_utf8()
            } else {
                io_error(error)
            }
        })?;
        let total = line - 1 + u64::from(partial_line);
        if self.end > total {
            return Err(format!(
                "Line range {}-{} is out of range; file has {total} lines",
                self.start, self.end
            ));
        }
        if oversized {
            return Err(too_large.into());
        }
        let mut output = format!("Lines {}-{} of {total} total lines\n", self.start, self.end);
        for (number, text) in (self.start..).zip(selected.lines()) {
            writeln!(output, "{number}: {text}").expect("writing to string");
            if output.len() > cap {
                return Err(too_large.into());
            }
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn capped_text_validates_the_tail_and_preserves_the_exact_utf8_prefix() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("text");
        let prefix = "x".repeat(8191);
        let contents = format!("{prefix}🦀tail");
        std::fs::write(&path, &contents).unwrap();
        for cap in [0, 8191, 8192, 8194, 8195, contents.len(), usize::MAX] {
            let mut end = cap.min(contents.len());
            while !contents.is_char_boundary(end) {
                end -= 1;
            }
            assert_eq!(
                read_text_prefix(&path, cap).await.unwrap(),
                (contents[..end].to_owned(), contents.len() as u64)
            );
            assert_eq!(
                read_text_capped(&path, cap).await.unwrap(),
                (contents[..end].to_owned(), end < contents.len())
            );
        }
        for invalid_tail in [&[0xff][..], &[0xe2, 0x82][..]] {
            let mut bytes = contents.as_bytes().to_vec();
            bytes.extend_from_slice(invalid_tail);
            std::fs::write(&path, bytes).unwrap();
            assert!(read_text_capped(&path, 5)
                .await
                .unwrap_err()
                .contains("not a UTF-8 text file"));
        }
    }
}
