//! Server-sent-event line decoding shared by every streaming adapter.
//!
//! One rule: buffer bytes and decode only whole lines (a network chunk can
//! split a UTF-8 code point; `\n` never can), take `data:` payloads with the
//! single optional space the SSE format allows, and fail loudly — naming the
//! provider — on a line that is not UTF-8, rather than silently altering the
//! text of an answer or a tool call's arguments.

#[derive(Default)]
pub(super) struct SseLines {
    buffer: Vec<u8>,
}

impl SseLines {
    pub(super) fn push(&mut self, chunk: &[u8]) {
        self.buffer.extend_from_slice(chunk);
    }

    /// The next complete `data:` payload, skipping `event:`, comment, and
    /// blank lines. `None` once no complete line remains buffered.
    pub(super) fn next_data(&mut self, provider: &str) -> Option<Result<String, String>> {
        loop {
            let newline = self.buffer.iter().position(|&byte| byte == b'\n')?;
            let bytes: Vec<u8> = self.buffer.drain(..=newline).collect();
            let Ok(line) = String::from_utf8(bytes) else {
                return Some(Err(format!(
                    "{provider} stream sent a line that is not valid UTF-8; the response was stopped rather than altered."
                )));
            };
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(data) = line.strip_prefix("data:") {
                return Some(Ok(data.strip_prefix(' ').unwrap_or(data).to_owned()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_split_at_every_network_byte_decodes_whole() {
        let line = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"第二行\\n\"}}]}\r\n";
        let mut lines = SseLines::default();
        for byte in line.as_bytes() {
            lines.push(&[*byte]);
            if *byte != b'\n' {
                assert!(lines.next_data("Test").is_none());
            }
        }
        assert_eq!(
            lines.next_data("Test").unwrap().unwrap(),
            "{\"choices\":[{\"delta\":{\"reasoning_content\":\"第二行\\n\"}}]}"
        );
        assert!(lines.next_data("Test").is_none());
    }

    #[test]
    fn data_prefix_takes_one_optional_space_and_skips_other_fields() {
        let mut lines = SseLines::default();
        lines.push(b"event: delta\n: comment\n\ndata:{\"a\":1}\ndata:  [DONE]\n");
        assert_eq!(lines.next_data("Test").unwrap().unwrap(), "{\"a\":1}");
        assert_eq!(lines.next_data("Test").unwrap().unwrap(), " [DONE]");
        assert!(lines.next_data("Test").is_none());
    }

    #[test]
    fn invalid_utf8_names_the_provider() {
        let mut lines = SseLines::default();
        lines.push(b"data: \xff\xfe\n");
        let error = lines.next_data("Kimi (Moonshot)").unwrap().unwrap_err();
        assert!(error.starts_with("Kimi (Moonshot) stream"), "{error}");
    }
}
