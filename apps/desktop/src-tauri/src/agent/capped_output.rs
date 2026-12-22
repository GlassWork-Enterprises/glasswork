//! Bounded capture of a child process's output.
//!
//! A command can print faster than any later cap applies: `yes` fills
//! gigabytes before its timeout. The bound therefore holds while the pipe is
//! drained. The reader keeps reading, so the child never blocks on a full
//! pipe; what is kept is the start and the end, which is the shape
//! `result_projection` then shows the model.

use std::collections::VecDeque;

/// Bytes kept from the start and, separately, from the end of one stream.
/// `result_slice` pages a stored success, so this sits well above the 32 KiB
/// the model is shown at once.
pub(super) const KEPT_BYTES_PER_END: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(super) struct CappedOutput {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    dropped: u64,
}

impl CappedOutput {
    pub(super) fn push(&mut self, bytes: &[u8]) {
        let room = KEPT_BYTES_PER_END - self.head.len();
        let (head, rest) = bytes.split_at(room.min(bytes.len()));
        self.head.extend_from_slice(head);
        self.tail.extend(rest);
        let excess = self.tail.len().saturating_sub(KEPT_BYTES_PER_END);
        self.tail.drain(..excess);
        self.dropped += excess as u64;
    }

    /// The captured text. When bytes were dropped it says so where the gap
    /// is and again at the end, which a clipped preview always shows.
    pub(super) fn text(&self) -> String {
        let mut bytes = self.head.clone();
        let notice = (self.dropped > 0).then(|| {
            format!(
                "[{} bytes of output were dropped here and cannot be recovered; the first and \
                 last {KEPT_BYTES_PER_END} bytes were kept. Filter the output or write it to a \
                 file.]",
                self.dropped
            )
        });
        if let Some(notice) = &notice {
            bytes.extend_from_slice(format!("\n{notice}\n").as_bytes());
        }
        let (front, back) = self.tail.as_slices();
        bytes.extend_from_slice(front);
        bytes.extend_from_slice(back);
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        if notice.is_some() {
            text.push_str(&format!(
                "\n[{} bytes were dropped from the middle of this output.]",
                self.dropped
            ));
        }
        text
    }

    #[cfg(test)]
    pub(super) fn held_bytes(&self) -> usize {
        self.head.capacity() + self.tail.capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_within_the_cap_is_returned_byte_for_byte() {
        let mut output = CappedOutput::default();
        output.push(b"first\n");
        output.push("caf\u{e9}\n".as_bytes());
        assert_eq!(output.text(), "first\ncaf\u{e9}\n");

        // Exactly at the cap, across the head/tail boundary, nothing is lost.
        let mut output = CappedOutput::default();
        let whole = vec![b'x'; KEPT_BYTES_PER_END * 2];
        whole.chunks(4099).for_each(|chunk| output.push(chunk));
        assert_eq!(output.text().into_bytes(), whole);
    }

    #[test]
    fn a_flood_keeps_both_ends_counts_the_rest_and_holds_bounded_memory() {
        let mut output = CappedOutput::default();
        output.push(b"START");
        let chunk = [b'x'; 16 * 1024];
        let chunks = 64 * KEPT_BYTES_PER_END / chunk.len();
        for _ in 0..chunks {
            output.push(&chunk);
            assert!(output.held_bytes() <= 5 * KEPT_BYTES_PER_END);
        }
        output.push(b"END");

        let total = 5 + chunks * chunk.len() + 3;
        let dropped = total - 2 * KEPT_BYTES_PER_END;
        let text = output.text();
        assert!(text.starts_with("STARTx"));
        assert!(text.contains("xEND\n["));
        assert!(text.contains(&format!("[{dropped} bytes of output were dropped here")));
        assert!(text.ends_with(&format!(
            "[{dropped} bytes were dropped from the middle of this output.]"
        )));
    }
}
