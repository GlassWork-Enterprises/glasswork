//! The bench's test documents: a research memo of a target page count,
//! about 500 words a page, with headings, mixed-format runs, bulleted lists
//! and a table every third section. Nothing is committed: equal arguments
//! give equal bytes.
//!
//! The text is the one the 2026-12 latency measurements used. Those came
//! from a python-docx script seeded with `random.Random(7)`; `Rng` repeats
//! that generator's draws, so the documents here have the same paragraphs,
//! runs and tables (163, 1,678 and 5,057 paragraphs at 10, 100 and 300
//! pages) and the measured numbers stay comparable.

use glassdocx_core::{DocxCreateSpec, DocxDocument, DocxOperation, DocxTransaction};

const DOCUMENT_PART: &str = "word/document.xml";
const WORDS_PER_PAGE: usize = 500;
/// No word needs XML escaping, so the generator writes text as it is.
const WORDS: &str =
    "revenue margin growth capital return incremental investment cash flow operating \
    leverage customer retention pricing power segment guidance quarter annual management \
    expects demand supply inventory backlog contract renewal churn cohort unit economics \
    the of and to in for with on by from that this which while because however therefore \
    increase decrease stable improve decline risk estimate assumption scenario base case \
    downside upside valuation multiple discount rate terminal value free cash conversion";
const TABLE_HEADER: [&str; 5] = ["Metric", "FY24", "FY25", "FY26E", "FY27E"];
const TABLE_ROWS: usize = 6;

/// A memo of about `pages` pages. `paged` starts a new page about every 500
/// words, as Ctrl+Enter does in Word: the reader then lays out one page
/// section, and one sidebar thumbnail, per page.
pub fn memo(pages: usize, paged: bool) -> Vec<u8> {
    let created = DocxDocument::create(&DocxCreateSpec {
        title: Some(format!("Synthetic research memo ({pages} pages)")),
        ..DocxCreateSpec::default()
    })
    .expect("the core creates an empty memo");
    let (_, document) = created
        .semantic_parts()
        .expect("a created document has its parts")
        .into_iter()
        .find(|(name, _)| name == DOCUMENT_PART)
        .expect("a created document has a main part");
    // The created body is the title paragraph, then the section properties.
    let (before, after) = document
        .split_once("<w:sectPr>")
        .expect("a created document ends with its section properties");
    let transaction = DocxTransaction {
        base_revision: Some(created.revision().clone()),
        track_changes: false,
        author: None,
        date: None,
        edits: vec![DocxOperation::PatchPart {
            part: DOCUMENT_PART.to_string(),
            xml: format!("{before}{}<w:sectPr>{after}", body(pages, paged)),
        }],
    };
    let (memo, _receipt) = created
        .apply(&transaction)
        .expect("the core accepts the memo body");
    memo.source_bytes().to_vec()
}

fn body(pages: usize, paged: bool) -> String {
    let words: Vec<&str> = WORDS.split_whitespace().collect();
    let mut rng = Rng::seeded(7);
    let mut xml = String::new();
    let (mut written, mut last_break, mut section) = (0, 0, 0);
    while written < pages * WORDS_PER_PAGE {
        if paged && written - last_break >= WORDS_PER_PAGE {
            xml.push_str(r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#);
            last_break = written;
        }
        section += 1;
        let (heading, _) = sentence(&mut rng, &words);
        let heading: String = heading.chars().take(48).collect();
        xml.push_str(&paragraph(
            Some("Heading1"),
            &run(&format!("Section {section}: {heading}"), ""),
        ));
        for block in 0..rng.between(5, 9) {
            let mut runs = String::new();
            for _ in 0..rng.between(3, 7) {
                let (text, count) = sentence(&mut rng, &words);
                let roll = rng.unit();
                let format = if roll < 0.08 {
                    "<w:rPr><w:b/></w:rPr>"
                } else if roll < 0.14 {
                    "<w:rPr><w:i/></w:rPr>"
                } else {
                    ""
                };
                runs.push_str(&run(&format!("{text} "), format));
                written += count;
            }
            xml.push_str(&paragraph(None, &runs));
            if block == 2 {
                for _ in 0..4 {
                    let (item, count) = sentence(&mut rng, &words);
                    xml.push_str(&paragraph(Some("ListBullet"), &run(&item, "")));
                    written += count;
                }
            }
        }
        if section % 3 == 0 {
            xml.push_str(&table(&mut rng));
        }
    }
    xml
}

/// 9 to 24 words, the first capitalised, and how many there are.
fn sentence(rng: &mut Rng, words: &[&str]) -> (String, usize) {
    let count = rng.between(9, 24);
    let mut text = String::new();
    for index in 0..count {
        let word = words[rng.below(words.len() as u32) as usize];
        if index == 0 {
            text.push_str(&word[..1].to_uppercase());
            text.push_str(&word[1..]);
        } else {
            text.push(' ');
            text.push_str(word);
        }
    }
    text.push('.');
    (text, count)
}

fn run(text: &str, format: &str) -> String {
    format!(r#"<w:r>{format}<w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

fn paragraph(style: Option<&str>, runs: &str) -> String {
    match style {
        Some(style) => format!(r#"<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr>{runs}</w:p>"#),
        None => format!("<w:p>{runs}</w:p>"),
    }
}

/// A bordered 6 x 5 table in the markup the core's `insert_table` writes.
fn table(rng: &mut Rng) -> String {
    let mut xml =
        String::from(r#"<w:tbl><w:tblPr><w:tblW w:w="5000" w:type="pct"/><w:tblBorders>"#);
    for edge in ["top", "left", "bottom", "right", "insideH", "insideV"] {
        xml.push_str(&format!(
            r#"<w:{edge} w:val="single" w:sz="4" w:color="B8C4D4"/>"#
        ));
    }
    xml.push_str(r#"</w:tblBorders><w:tblLayout w:type="autofit"/></w:tblPr><w:tblGrid>"#);
    xml.push_str(&r#"<w:gridCol w:w="1440"/>"#.repeat(TABLE_HEADER.len()));
    xml.push_str("</w:tblGrid>");
    for row in 0..TABLE_ROWS {
        xml.push_str("<w:tr>");
        for (column, header) in TABLE_HEADER.iter().enumerate() {
            let text = match (row, column) {
                (0, _) => header.to_string(),
                (_, 0) => format!("Line {row}"),
                _ => format!("{:.1}", 1.0 + 998.0 * rng.unit()),
            };
            xml.push_str(&format!(
                "<w:tc>{}</w:tc>",
                paragraph(None, &run(&text, ""))
            ));
        }
        xml.push_str("</w:tr>");
    }
    xml.push_str("</w:tbl>");
    xml
}

/// MT19937 with CPython's seeding and its `randint`, `choice` and `random`
/// draws, which is what lets this generator repeat the measured documents.
struct Rng {
    state: [u32; Self::N],
    next: usize,
}

impl Rng {
    const N: usize = 624;

    /// `random.Random(seed)` for a seed below 2^32.
    fn seeded(seed: u32) -> Self {
        let mut state = [0u32; Self::N];
        state[0] = 19_650_218;
        for index in 1..Self::N {
            let previous = state[index - 1];
            state[index] = 1_812_433_253u32
                .wrapping_mul(previous ^ (previous >> 30))
                .wrapping_add(index as u32);
        }
        let mut index = 1;
        // The key is the one word `seed`, so its index stays 0.
        for _ in 0..Self::N {
            let previous = state[index - 1];
            state[index] = (state[index] ^ (previous ^ (previous >> 30)).wrapping_mul(1_664_525))
                .wrapping_add(seed);
            index += 1;
            if index == Self::N {
                state[0] = state[Self::N - 1];
                index = 1;
            }
        }
        for _ in 0..Self::N - 1 {
            let previous = state[index - 1];
            state[index] = (state[index]
                ^ (previous ^ (previous >> 30)).wrapping_mul(1_566_083_941))
            .wrapping_sub(index as u32);
            index += 1;
            if index == Self::N {
                state[0] = state[Self::N - 1];
                index = 1;
            }
        }
        state[0] = 0x8000_0000;
        Self {
            state,
            next: Self::N,
        }
    }

    fn word(&mut self) -> u32 {
        if self.next == Self::N {
            for index in 0..Self::N {
                let mixed = (self.state[index] & 0x8000_0000)
                    | (self.state[(index + 1) % Self::N] & 0x7fff_ffff);
                let mut twisted = self.state[(index + 397) % Self::N] ^ (mixed >> 1);
                if mixed & 1 == 1 {
                    twisted ^= 0x9908_b0df;
                }
                self.state[index] = twisted;
            }
            self.next = 0;
        }
        let mut word = self.state[self.next];
        self.next += 1;
        word ^= word >> 11;
        word ^= (word << 7) & 0x9d2c_5680;
        word ^= (word << 15) & 0xefc6_0000;
        word ^ (word >> 18)
    }

    /// `_randbelow(bound)`: the top bits of a word, redrawn until they fit.
    fn below(&mut self, bound: u32) -> u32 {
        let bits = u32::BITS - bound.leading_zeros();
        loop {
            let drawn = self.word() >> (u32::BITS - bits);
            if drawn < bound {
                return drawn;
            }
        }
    }

    /// `randint(low, high)`.
    fn between(&mut self, low: usize, high: usize) -> usize {
        low + self.below((high - low + 1) as u32) as usize
    }

    /// `random()`: 53 bits in [0, 1).
    fn unit(&mut self) -> f64 {
        let high = f64::from(self.word() >> 5);
        let low = f64::from(self.word() >> 6);
        (high * 67_108_864.0 + low) / 9_007_199_254_740_992.0
    }
}
