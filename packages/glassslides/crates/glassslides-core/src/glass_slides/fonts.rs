//! The faces the preview draws and measures text with. Only bundled faces,
//! never system fonts, so previews and fit reports are machine-independent.
//! A run whose typeface has a bundled metric-compatible face (the same
//! advance widths) uses it; every other run uses Inter, whose widths only
//! approximate the deck's typeface.
use super::SlideTextRun;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

/// How the face a run was measured with relates to the deck's typeface.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SlideFaceMetrics {
    /// The deck names the bundled face itself.
    Same,
    /// A bundled face with the deck typeface's advance widths: Carlito for
    /// Calibri, Caladea for Cambria, Liberation Sans, Serif and Mono for
    /// Arial, Times New Roman and Courier New.
    MetricCompatible,
    /// Nothing bundled has the deck typeface's widths: Inter substitute
    /// metrics.
    InterSubstitute,
}

pub(super) struct PreviewFace {
    /// The bundled file, which names the face for `slide_face_css`.
    file: &'static str,
    pub(super) family: &'static str,
    pub(super) weight: u16,
    pub(super) italic: bool,
    data: &'static [u8],
    shaper: OnceLock<Option<rustybuzz::Face<'static>>>,
    css: OnceLock<String>,
}

macro_rules! face {
    ($family:literal, $file:literal, $weight:literal, $italic:literal) => {
        PreviewFace {
            file: $file,
            family: $family,
            weight: $weight,
            italic: $italic,
            data: include_bytes!(concat!("../../assets/fonts/", $file)),
            shaper: OnceLock::new(),
            css: OnceLock::new(),
        }
    };
}

/// Inter has no italic, so an italic run draws upright in Inter, as fontdb
/// and browsers pick it; the widths are the upright face's either way.
static FACES: [PreviewFace; 22] = [
    face!("Inter", "Inter-Regular.ttf", 400, false),
    face!("Inter", "Inter-SemiBold.ttf", 600, false),
    face!("Carlito", "Carlito-Regular.ttf", 400, false),
    face!("Carlito", "Carlito-Bold.ttf", 700, false),
    face!("Carlito", "Carlito-Italic.ttf", 400, true),
    face!("Carlito", "Carlito-BoldItalic.ttf", 700, true),
    face!("Caladea", "Caladea-Regular.ttf", 400, false),
    face!("Caladea", "Caladea-Bold.ttf", 700, false),
    face!("Caladea", "Caladea-Italic.ttf", 400, true),
    face!("Caladea", "Caladea-BoldItalic.ttf", 700, true),
    face!("Liberation Sans", "LiberationSans-Regular.ttf", 400, false),
    face!("Liberation Sans", "LiberationSans-Bold.ttf", 700, false),
    face!("Liberation Sans", "LiberationSans-Italic.ttf", 400, true),
    face!(
        "Liberation Sans",
        "LiberationSans-BoldItalic.ttf",
        700,
        true
    ),
    face!(
        "Liberation Serif",
        "LiberationSerif-Regular.ttf",
        400,
        false
    ),
    face!("Liberation Serif", "LiberationSerif-Bold.ttf", 700, false),
    face!("Liberation Serif", "LiberationSerif-Italic.ttf", 400, true),
    face!(
        "Liberation Serif",
        "LiberationSerif-BoldItalic.ttf",
        700,
        true
    ),
    face!("Liberation Mono", "LiberationMono-Regular.ttf", 400, false),
    face!("Liberation Mono", "LiberationMono-Bold.ttf", 700, false),
    face!("Liberation Mono", "LiberationMono-Italic.ttf", 400, true),
    face!(
        "Liberation Mono",
        "LiberationMono-BoldItalic.ttf",
        700,
        true
    ),
];

/// Deck typefaces, matched case-insensitively, and the bundled face with
/// their advance widths.
const METRIC_COMPATIBLE: [(&str, &str); 5] = [
    ("Calibri", "Carlito"),
    ("Cambria", "Caladea"),
    ("Arial", "Liberation Sans"),
    ("Times New Roman", "Liberation Serif"),
    ("Courier New", "Liberation Mono"),
];

/// The face drawn for labels and for text whose typeface has no bundled
/// metric-compatible face.
pub(super) const SUBSTITUTE_FAMILY: &str = "Inter";

/// The bundled family the preview uses for a deck typeface, and how its
/// widths relate to that typeface.
pub(super) fn preview_family(source_family: &str) -> (&'static str, SlideFaceMetrics) {
    let name = source_family.trim();
    if let Some(face) = FACES
        .iter()
        .find(|face| face.family.eq_ignore_ascii_case(name))
    {
        return (face.family, SlideFaceMetrics::Same);
    }
    METRIC_COMPATIBLE
        .iter()
        .find(|(deck, _)| deck.eq_ignore_ascii_case(name))
        .map(|(_, family)| (*family, SlideFaceMetrics::MetricCompatible))
        .unwrap_or((SUBSTITUTE_FAMILY, SlideFaceMetrics::InterSubstitute))
}

/// Symbol fonts whose bullet characters the preview draws as their Unicode
/// equivalents, in the substitute face: PowerPoint's bullet-gallery codes and
/// common older ones whose equivalent Inter has, named after the glyphs in
/// Wingdings and Symbol themselves. A deck writes a character as its code in
/// the font's own encoding ("§" is Wingdings' small black square) or as that
/// code's private-use alias, U+F000 above it. Wingdings' bold check ("ü")
/// draws as the lighter U+2713, the check Inter has; its arrowhead ("Ø") and
/// shadowed box ("q") are not here, since Inter has neither.
pub(super) const SYMBOL_CHARACTERS: [(&str, &[(char, char)]); 2] = [
    (
        "Wingdings",
        &[
            ('l', '\u{25CF}'),
            ('n', '\u{25A0}'),
            ('u', '\u{25C6}'),
            ('v', '\u{2756}'),
            ('\u{A7}', '\u{25AA}'),
            ('\u{FC}', '\u{2713}'),
        ],
    ),
    ("Symbol", &[('\u{B7}', '\u{2022}')]),
];

/// What a mark in `typeface` draws: `text` itself in a text font; in a
/// symbol font (one named above, or any the deck declares with
/// `charset="2"`), each character's Unicode equivalent, or `None` when one
/// has no equivalent above. Drawing a symbol font's codes as text would show
/// characters the deck never shows.
pub(super) fn mark_characters(
    typeface: &str,
    symbol_charset: bool,
    text: String,
) -> Option<String> {
    let table = SYMBOL_CHARACTERS
        .iter()
        .find(|(family, _)| family.eq_ignore_ascii_case(typeface.trim()))
        .map(|(_, table)| *table);
    if table.is_none() && !symbol_charset {
        return Some(text);
    }
    text.chars()
        .map(|character| {
            let code = match character {
                '\u{F000}'..='\u{F0FF}' => char::from_u32(u32::from(character) - 0xF000)?,
                _ => character,
            };
            table?
                .iter()
                .find(|(from, _)| *from == code)
                .map(|(_, to)| *to)
        })
        .collect()
}

/// The weight of a face that is not bold.
const REGULAR_WEIGHT: u16 = 400;

/// The face a run draws with: its preview family at its weight and style.
pub(super) fn run_face(run: &SlideTextRun) -> &'static PreviewFace {
    face(&run.family, is_bold(run), run.italic)
}

/// The run draws bold: every bundled family has a bold face heavier than
/// its regular one, so its weight says so.
pub(super) fn is_bold(run: &SlideTextRun) -> bool {
    run.weight > REGULAR_WEIGHT
}

/// The face of `family` fontdb and browsers pick for this weight and style:
/// the heaviest face for bold, the lightest otherwise, and upright when the
/// family has no italic. The SVG names the chosen weight, so the pick is
/// exact.
pub(super) fn face(family: &str, bold: bool, italic: bool) -> &'static PreviewFace {
    let styled = |italic: bool| {
        FACES
            .iter()
            .filter(move |face| face.family == family && face.italic == italic)
    };
    let pick = |italic| {
        if bold {
            styled(italic).max_by_key(|face| face.weight)
        } else {
            styled(italic).min_by_key(|face| face.weight)
        }
    };
    pick(italic).or_else(|| pick(false)).unwrap_or(&FACES[0])
}

impl PreviewFace {
    /// The shaping face; `None` only if a bundled file failed to parse,
    /// which the bundled-faces test rules out.
    pub(super) fn shaper(&self) -> Option<&rustybuzz::Face<'static>> {
        self.shaper
            .get_or_init(|| rustybuzz::Face::from_slice(self.data, 0))
            .as_ref()
    }

    /// An `@font-face` rule embedding this face, for SVG shown through
    /// `<img>`, which cannot reach the app's fonts.
    pub(super) fn css(&self) -> &str {
        self.css.get_or_init(|| {
            format!(
                "@font-face{{font-family:'{}';font-weight:{};font-style:{};src:url(data:font/ttf;base64,{}) format('truetype')}}",
                self.family,
                self.weight,
                if self.italic { "italic" } else { "normal" },
                base64::engine::general_purpose::STANDARD.encode(self.data)
            )
        })
    }

    /// The face's name in `SlideRender::faces`: its file's stem, such as
    /// `Carlito-Regular`.
    pub(super) fn key(&self) -> &'static str {
        self.file.trim_end_matches(".ttf")
    }

    /// Position in the bundle, for ordering the embedded faces; `by_index`
    /// returns the face.
    pub(super) fn index(&self) -> usize {
        FACES
            .iter()
            .position(|face| std::ptr::eq(face, self))
            .unwrap_or(0)
    }
}

pub(super) fn by_index(index: usize) -> &'static PreviewFace {
    &FACES[index]
}

/// The `@font-face` rule an SVG rendered with
/// `SlideFaceEmbedding::Referenced` needs for `face`, one of its
/// `SlideRender::faces`; `None` for a name that is not a bundled face. The
/// rule embeds the whole font, about 0.08–1.1 MB, so a caller that shows many
/// renders keeps each one it has fetched.
pub fn slide_face_css(face: &str) -> Option<&'static str> {
    FACES
        .iter()
        .find(|bundled| bundled.key() == face)
        .map(PreviewFace::css)
}

/// Every bundled face, for the rasterizer. The files are borrowed, not
/// copied.
pub(super) fn database() -> Arc<resvg::usvg::fontdb::Database> {
    static DATABASE: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    DATABASE
        .get_or_init(|| {
            let mut database = resvg::usvg::fontdb::Database::new();
            for face in &FACES {
                database.load_font_source(resvg::usvg::fontdb::Source::Binary(Arc::new(face.data)));
            }
            Arc::new(database)
        })
        .clone()
}

#[cfg(test)]
pub(super) fn all() -> &'static [PreviewFace] {
    &FACES
}
