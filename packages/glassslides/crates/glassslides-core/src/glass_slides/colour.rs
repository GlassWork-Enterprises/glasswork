//! DrawingML colours for backgrounds, shape fills and text: `srgbClr`,
//! `sysClr` (its stored `lastClr`) and `schemeClr` through the part's colour
//! map and its master's theme, with the `lumMod`, `lumOff`, `tint` and
//! `shade` transforms applied as LibreOffice's PowerPoint import applies
//! them: `lumMod` and `lumOff` in HSL, `tint` and `shade` in linear RGB.
//! `alpha`, `alphaMod` and `alphaOff` compose the retained opacity.
//! Any other colour model or transform is refused with a reason, never
//! approximated.
use super::xml::Element;

/// A `#RRGGBB` colour as the generated JSON schema (feature `schema`)
/// states it: what `insert_shape`'s `fill` and `set_text_format`'s `color` accept.
#[cfg(feature = "schema")]
pub(super) const RGB_HEX_PATTERN: &str = r"^#[0-9A-Fa-f]{6}$";

/// Imported text may carry opacity; assertions accept the resolved RGBA.
#[cfg(feature = "schema")]
pub(super) const RESOLVED_COLOR_PATTERN: &str = r"^#[0-9A-Fa-f]{6}([0-9A-Fa-f]{2})?$";

/// The theme colours and colour map one part's colours resolve through.
#[derive(Clone, Copy, Default)]
pub(super) struct Palette<'a> {
    /// The master theme's `clrScheme`.
    scheme: Option<&'a Element>,
    /// The colour map: see `SlideStyles::palette`.
    map: Option<&'a Element>,
    /// What `phClr` stands for: the colour a style reference (`bgRef`)
    /// carries.
    placeholder: Option<&'a Element>,
}

impl<'a> Palette<'a> {
    /// Colours through the colour map `map` and the master theme `theme`.
    pub(super) fn new(map: Option<&'a Element>, theme: Option<&'a Element>) -> Self {
        Self {
            scheme: theme.and_then(|theme| theme.first("clrScheme")),
            map,
            placeholder: None,
        }
    }

    /// This palette with `phClr` standing for `colour`.
    pub(super) fn with_placeholder(self, colour: Option<&'a Element>) -> Self {
        Self {
            placeholder: colour,
            ..self
        }
    }

    /// The colour a fill (`solidFill`, a gradient stop, `bgRef`) holds, as
    /// `#RRGGBB` or `#RRGGBBAA`; the reason when it holds none this can resolve.
    pub(super) fn fill_colour(&self, fill: &Element) -> Result<String, String> {
        let choice = fill
            .children
            .iter()
            .find(|child| COLOUR_MODELS.contains(&child.name.as_str()))
            .ok_or("it names no colour")?;
        self.resolve(choice, true)
    }

    /// The theme colour `name` (`hlink`, `tx1`…) names through the colour
    /// map, as `#RRGGBB`; the reason when it cannot be resolved.
    pub(super) fn theme_colour(&self, name: &str) -> Result<String, String> {
        self.scheme_colour(Some(name), false)
    }

    /// `choice` resolved. `phClr` is followed once, into the style
    /// reference's own colour, which cannot name `phClr` again.
    fn resolve(&self, choice: &Element, follow_placeholder: bool) -> Result<String, String> {
        let base = match choice.name.as_str() {
            "srgbClr" => hex(choice.attr("val")).ok_or("an sRGB colour is not six hex digits")?,
            "sysClr" => {
                hex(choice.attr("lastClr")).ok_or("a system colour stores no last colour")?
            }
            "schemeClr" => self.scheme_colour(choice.attr("val"), follow_placeholder)?,
            other => return Err(format!("{other} colours are not resolved")),
        };
        if choice.children.is_empty() {
            return Ok(base);
        }
        let mut colour = Transformed::Rgb(bytes(&base));
        let mut alpha = if base.len() == "#RRGGBBAA".len() {
            u8::from_str_radix(&base["#RRGGBB".len()..], 16).map_err(|_| "Invalid colour alpha")?
                as f64
                / 255.0
        } else {
            1.0
        };
        for transform in &choice.children {
            match transform.name.as_str() {
                "alpha" | "alphaMod" | "alphaOff" => {
                    let value = transform
                        .attr("val")
                        .and_then(|value| value.parse::<f64>().ok())
                        .filter(|value| value.is_finite())
                        .ok_or("Alpha transform has no finite number")?
                        / 100_000.0;
                    alpha = match transform.name.as_str() {
                        "alpha" => value,
                        "alphaMod" => alpha * value,
                        _ => alpha + value,
                    }
                    .clamp(0.0, 1.0);
                }
                _ => colour = colour.apply(transform)?,
            }
        }
        let rgb = colour.hex();
        Ok(if alpha == 1.0 {
            rgb
        } else {
            format!("{rgb}{:02X}", (alpha * 255.0).round() as u8)
        })
    }

    fn scheme_colour(
        &self,
        name: Option<&str>,
        follow_placeholder: bool,
    ) -> Result<String, String> {
        let name = name.ok_or("a theme colour names no slot")?;
        if name == "phClr" {
            let colour = self
                .placeholder
                .filter(|_| follow_placeholder)
                .ok_or("phClr appears outside a style reference")?;
            return self.resolve(colour, false);
        }
        // bg1, tx1, bg2 and tx2 map to theme slots; every other name is one.
        let slot = match name {
            "bg1" | "tx1" | "bg2" | "tx2" => self
                .map
                .and_then(|map| map.attr(name))
                .ok_or_else(|| format!("the colour map does not map {name}"))?,
            slot => slot,
        };
        let colour = self
            .scheme
            .and_then(|scheme| scheme.child(slot))
            .and_then(|slot| slot.children.first())
            .ok_or_else(|| format!("the theme has no {slot} colour"))?;
        if colour.name == "schemeClr" {
            return Err(format!(
                "the theme's {slot} colour names another theme colour"
            ));
        }
        self.resolve(colour, false)
    }
}

/// A slide or layout's own colour map (`overrideClrMapping`); `None` when
/// it keeps its master's (`masterClrMapping`, or no `clrMapOvr`).
pub(super) fn override_map(root: &Element) -> Option<&Element> {
    root.child("clrMapOvr")
        .and_then(|node| node.child("overrideClrMapping"))
}

/// The colour models a fill may hold; only three resolve.
const COLOUR_MODELS: [&str; 6] = [
    "srgbClr",
    "sysClr",
    "schemeClr",
    "prstClr",
    "scrgbClr",
    "hslClr",
];

/// `#` and six hex digits, as the file writes them.
fn hex(value: Option<&str>) -> Option<String> {
    value
        .filter(|value| value.len() == 6 && value.chars().all(|ch| ch.is_ascii_hexdigit()))
        .map(|value| format!("#{value}"))
}

/// A colour between transforms, in the model the last one worked in, as
/// LibreOffice keeps it: consecutive `lumMod` and `lumOff` work on unrounded
/// HSL lightness, and `tint` and `shade` on linear-RGB components in
/// thousandths of a percent, gamma 2.3 from sRGB bytes. Switching models
/// passes through sRGB bytes; the colour rounds to bytes at the end.
#[derive(Clone, Copy)]
enum Transformed {
    Rgb([u8; 3]),
    Hsl(f64, f64, f64),
    Linear([i64; 3]),
}

/// Linear-RGB components run from 0 to this (LibreOffice's `MAX_PERCENT`).
const LINEAR_MAX: i64 = 100_000;
/// The gamma between sRGB bytes and linear RGB.
const GAMMA: f64 = 2.3;

impl Transformed {
    fn apply(self, transform: &Element) -> Result<Self, String> {
        let value = transform
            .attr("val")
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite())
            .map(|value| value / 100_000.0)
            .ok_or_else(|| format!("its {} transform has no number", transform.name));
        match transform.name.as_str() {
            "lumMod" | "lumOff" => {
                let (hue, saturation, lightness) = self.hsl();
                let value = value?;
                let lightness = if transform.name == "lumMod" {
                    lightness * value
                } else {
                    lightness + value
                };
                Ok(Self::Hsl(hue, saturation, lightness.clamp(0.0, 1.0)))
            }
            "tint" | "shade" => {
                let value = value.and_then(|value| {
                    (0.0..=1.0)
                        .contains(&value)
                        .then_some(value)
                        .ok_or_else(|| {
                            format!("its {} transform is not between 0 and 100%", transform.name)
                        })
                })?;
                // `as` truncates toward zero, as LibreOffice's casts do.
                let component = |linear: i64| {
                    if transform.name == "tint" {
                        LINEAR_MAX - ((LINEAR_MAX - linear) as f64 * value) as i64
                    } else {
                        (linear as f64 * value) as i64
                    }
                };
                Ok(Self::Linear(self.linear().map(component)))
            }
            other => Err(format!("the colour transform {other} is not applied")),
        }
    }

    fn bytes(self) -> [u8; 3] {
        match self {
            Self::Rgb(bytes) => bytes,
            Self::Hsl(hue, saturation, lightness) => rgb(hue, saturation, lightness),
            Self::Linear(components) => components.map(|linear| {
                let gamma = gamma(linear, 1.0 / GAMMA);
                // Truncates, as LibreOffice's conversion back to bytes does.
                u8::try_from(gamma * i64::from(u8::MAX) / LINEAR_MAX).unwrap_or(u8::MAX)
            }),
        }
    }

    fn hsl(self) -> (f64, f64, f64) {
        match self {
            Self::Hsl(hue, saturation, lightness) => (hue, saturation, lightness),
            other => hsl(other.bytes()),
        }
    }

    fn linear(self) -> [i64; 3] {
        match self {
            Self::Linear(components) => components,
            other => other
                .bytes()
                .map(|byte| gamma(i64::from(byte) * LINEAR_MAX / i64::from(u8::MAX), GAMMA)),
        }
    }

    fn hex(self) -> String {
        let [r, g, b] = self.bytes();
        format!("#{r:02X}{g:02X}{b:02X}")
    }
}

/// A linear-RGB (or gamma-encoded) component raised to `exponent`, rounded.
fn gamma(component: i64, exponent: f64) -> i64 {
    ((component as f64 / LINEAR_MAX as f64).powf(exponent) * LINEAR_MAX as f64 + 0.5) as i64
}

/// `#RRGGBB` as its three bytes.
fn bytes(colour: &str) -> [u8; 3] {
    let channel = |at: usize| u8::from_str_radix(&colour[at..at + 2], 16).unwrap_or(0);
    [channel(1), channel(3), channel(5)]
}

/// sRGB bytes as hue (degrees), saturation and lightness (0 to 1).
fn hsl(bytes: [u8; 3]) -> (f64, f64, f64) {
    let [r, g, b] = bytes.map(|byte| f64::from(byte) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    if delta == 0.0 {
        return (0.0, 0.0, lightness);
    }
    let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs());
    let hue = if max == r {
        60.0 * ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    (hue, saturation, lightness)
}

/// Hue, saturation and lightness as sRGB bytes.
fn rgb(hue: f64, saturation: f64, lightness: f64) -> [u8; 3] {
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let x = chroma * (1.0 - ((hue / 60.0).rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match (hue / 60.0) as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let offset = lightness - chroma / 2.0;
    // `as` saturates, keeping each channel within a byte.
    let byte = |channel: f64| ((channel + offset) * 255.0).round() as u8;
    [byte(r), byte(g), byte(b)]
}
