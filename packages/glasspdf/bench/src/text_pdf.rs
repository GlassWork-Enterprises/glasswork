//! The bench's test documents: a Letter-size PDF of `pages` pages of prose,
//! about 420 words a page in Helvetica. Nothing is committed: equal
//! arguments give equal bytes.
//!
//! The 2026-12 latency measurements used LibreOffice conversions of a memo
//! of about 400 words a page (14, 127 and 378 pages), with embedded fonts
//! and tables. These pages hold as much text in one standard font, and cost
//! under half as much a page to walk; `docs/performance.md` records both.

const LINES_PER_PAGE: usize = 40;
const WORDS: &str =
    "revenue margin growth capital return incremental investment cash flow operating \
    leverage customer retention pricing power segment guidance quarter annual management \
    expects demand supply inventory backlog contract renewal churn cohort unit economics \
    the of and to in for with on by from that this which while because however therefore \
    increase decrease stable improve decline risk estimate assumption scenario base case \
    downside upside valuation multiple discount rate terminal value free cash conversion";
/// Helvetica at 11 pt averages about half an em a character, so 78
/// characters stay inside the 468 pt between one-inch margins.
const LINE_CHARACTERS: usize = 78;

pub fn text_pdf(pages: usize) -> Vec<u8> {
    let words: Vec<&str> = WORDS.split_whitespace().collect();
    let mut seed = 7_u32;
    // A linear congruential generator (Numerical Recipes' constants): the
    // text only has to be the same on every run.
    let mut next_word = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        words[(seed >> 16) as usize % words.len()]
    };
    let kids = (0..pages)
        .map(|page| format!("{} 0 R", 4 + page * 2))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_string(),
    ];
    for page in 0..pages {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + page * 2
        ));
        let mut content = String::from("BT /F1 11 Tf 72 720 Td 15 TL ");
        for _ in 0..LINES_PER_PAGE {
            let mut length = 0;
            loop {
                let word = next_word();
                if length + word.len() + 1 > LINE_CHARACTERS {
                    break;
                }
                length += word.len() + 1;
                // One text object a word, as a word processor's export
                // writes them. No word holds a parenthesis or backslash, so
                // none needs escaping.
                content.push_str(&format!("({word} ) Tj "));
            }
            content.push_str("T* ");
        }
        content.push_str("ET");
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    assemble(&objects)
}

/// Numbered objects, then the cross-reference table that locates them.
fn assemble(objects: &[String]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}
