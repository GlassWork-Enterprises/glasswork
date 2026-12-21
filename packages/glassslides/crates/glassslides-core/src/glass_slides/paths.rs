//! Custom outlines (`a:custGeom`) of the shapes inside a chart, so the
//! preview draws a chart's lines and pie wedges instead of boxing them as
//! retained. Elsewhere a custom outline stays retained: only inside a
//! chart (`charts`) does the reader call this.
//!
//! Each `a:path` is read in its own coordinate space (`w`, `h`), which
//! stretches onto the shape's box. `moveTo`, `lnTo`, `arcTo` and `close`,
//! the commands a chart is written with, are read with literal
//! coordinates; a geometry guide, any other command (curves included), or
//! more than `MAX_PATH_COMMANDS` commands refuse, and the shape stays
//! retained with the reason.
//!
//! `arcTo` continues from the pen along the ellipse of radii `wR` and
//! `hR` from `stAng` through `swAng` (60,000ths of a degree, clockwise from
//! three o'clock). Its angles are visual: the point at `stAng` lies on the
//! ellipse in that direction from its centre, as the preset shapes'
//! guides (`cat2`, `sat2`) compute it. It is written as SVG arcs of at most
//! a half turn each, so every arc is unambiguous, and a sweep past two turns
//! as its last one to two turns, so one `arcTo` is at most four arcs.
use super::colour::Palette;
use super::limits::{MAX_COORDINATE_EMU, MAX_PATH_COMMANDS};
use super::xml::Element;

/// A custom outline, read for the preview. Never serialized: the preview
/// is its only reader.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SlidePath {
    subpaths: Vec<Subpath>,
    /// The outline's colour and width in points, from `spPr/a:ln`; `None`
    /// without one, or with `a:noFill`.
    stroke: Option<(String, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
struct Subpath {
    /// The path's own coordinate space, in EMU.
    width: f64,
    height: f64,
    filled: bool,
    stroked: bool,
    segments: Vec<Segment>,
}

/// One drawing command in the path's coordinate space; an arc is an SVG
/// endpoint arc of at most a half turn.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Segment {
    Move(f64, f64),
    Line(f64, f64),
    Arc {
        rx: f64,
        ry: f64,
        clockwise: bool,
        x: f64,
        y: f64,
    },
    Close,
}

/// The custom outline of `node`, a shape, with its stroke resolved through
/// `palette`; why not, when it cannot be drawn.
pub(super) fn read(node: &Element, palette: &Palette) -> Result<SlidePath, String> {
    let properties = node.child("spPr").ok_or("has no shape properties")?;
    let list = properties
        .child("custGeom")
        .and_then(|geometry| geometry.child("pathLst"))
        .ok_or("lists no paths")?;
    let mut budget = MAX_PATH_COMMANDS;
    let subpaths = list
        .children
        .iter()
        .filter(|path| path.name == "path")
        .map(|path| subpath(path, &mut budget))
        .collect::<Result<Vec<_>, _>>()?;
    if subpaths.is_empty() {
        return Err("lists no paths".into());
    }
    let stroke = match properties.child("ln") {
        Some(line) if line.child("noFill").is_none() => match line.child("solidFill") {
            Some(fill) => {
                let colour = palette.fill_colour(fill).map_err(|reason| {
                    format!("has an outline colour that is not drawn ({reason})")
                })?;
                let width = match line.attr("w") {
                    Some(width) => coordinate(width)
                        .filter(|width| *width >= 0.0)
                        .ok_or("has an unreadable outline width")?,
                    // The schema's default: 9,525 EMU, three quarters of a point.
                    None => 9_525.0,
                };
                Some((colour, width / 12_700.0))
            }
            None => None,
        },
        _ => None,
    };
    Ok(SlidePath { subpaths, stroke })
}

fn subpath(path: &Element, budget: &mut usize) -> Result<Subpath, String> {
    let size = |key| {
        path.attr(key)
            .and_then(coordinate)
            .filter(|size| *size >= 0.0)
            .ok_or_else(|| format!("has a path without a readable {key}"))
    };
    let (width, height) = (size("w")?, size("h")?);
    let mut segments = Vec::new();
    // The pen, and where the current figure started, for `close`.
    let mut pen = (0.0, 0.0);
    let mut start = pen;
    for command in &path.children {
        *budget = budget
            .checked_sub(1)
            .ok_or_else(|| format!("has over {MAX_PATH_COMMANDS} path commands"))?;
        match command.name.as_str() {
            "moveTo" => {
                pen = point(command)?;
                start = pen;
                segments.push(Segment::Move(pen.0, pen.1));
            }
            "lnTo" => {
                pen = point(command)?;
                segments.push(Segment::Line(pen.0, pen.1));
            }
            "arcTo" => pen = arc(command, pen, &mut segments)?,
            "close" => {
                segments.push(Segment::Close);
                pen = start;
            }
            other => {
                return Err(format!(
                    "has a path command the preview does not draw ({other})"
                ))
            }
        }
    }
    Ok(Subpath {
        width,
        height,
        filled: path.attr("fill") != Some("none"),
        stroked: !matches!(path.attr("stroke"), Some("0" | "false")),
        segments,
    })
}

/// A literal coordinate or angle within the reader's coordinate bound; a
/// geometry guide's name is not a number, so it reads as `None`.
fn coordinate(value: &str) -> Option<f64> {
    value
        .parse::<i64>()
        .ok()
        .filter(|value| value.abs() <= MAX_COORDINATE_EMU)
        .map(|value| value as f64)
}

/// The one point (`a:pt`) of a `moveTo` or `lnTo`.
fn point(command: &Element) -> Result<(f64, f64), String> {
    let mut points = command.children.iter().filter(|point| point.name == "pt");
    match (points.next(), points.next()) {
        (Some(point), None) => point
            .attr("x")
            .and_then(coordinate)
            .zip(point.attr("y").and_then(coordinate))
            .ok_or_else(|| "has a path point that is a geometry guide or out of range".into()),
        _ => Err(format!("has a {} without one point", command.name)),
    }
}

/// Appends `command`, an `arcTo` from `pen`, as arcs of at most a half
/// turn; returns where it ends. A zero radius or sweep draws nothing. A
/// sweep past two turns only retraces its ellipse, so it draws as its last
/// one to two turns, which end where it does: at most four arcs, however
/// many turns the file asks for.
fn arc(
    command: &Element,
    pen: (f64, f64),
    segments: &mut Vec<Segment>,
) -> Result<(f64, f64), String> {
    let value = |key| {
        command
            .attr(key)
            .and_then(coordinate)
            .ok_or_else(|| format!("has an arc whose {key} is a geometry guide or out of range"))
    };
    let (rx, ry) = (value("wR")?, value("hR")?);
    let start = value("stAng")? / 60_000.0;
    let sweep = value("swAng")? / 60_000.0;
    let retraced = ((sweep.abs() / 360.0).ceil() - 2.0).max(0.0);
    let sweep = sweep - sweep.signum() * 360.0 * retraced;
    if rx <= 0.0 || ry <= 0.0 || sweep == 0.0 {
        return Ok(pen);
    }
    // The ellipse's parameter at a visual angle: the point in that
    // direction from the centre.
    let parameter = |angle: f64| {
        let (sin, cos) = angle.to_radians().sin_cos();
        (rx * sin).atan2(ry * cos)
    };
    let at = parameter(start);
    let centre = (pen.0 - rx * at.cos(), pen.1 - ry * at.sin());
    // At most a half turn each; a sweep past a full turn goes round again.
    let pieces = (sweep.abs() / 180.0).ceil() as u32;
    let mut end = pen;
    for piece in 1..=pieces {
        let angle = parameter(start + sweep * f64::from(piece) / f64::from(pieces));
        end = (centre.0 + rx * angle.cos(), centre.1 + ry * angle.sin());
        segments.push(Segment::Arc {
            rx,
            ry,
            clockwise: sweep > 0.0,
            x: end.0,
            y: end.1,
        });
    }
    Ok(end)
}

/// A number as the SVG writes it: to a ten-thousandth, without `-0`.
fn number(value: f64) -> String {
    ((value * 10_000.0).round() / 10_000.0 + 0.0).to_string()
}

impl SlidePath {
    /// SVG `<path>` elements drawing this outline in a `width` by `height`
    /// point box from its top-left corner, each subpath stretched onto the
    /// box, filled with `fill` where the path fills and there is one, and
    /// stroked where the path strokes and the shape has an outline.
    pub(super) fn svg(&self, width: f64, height: f64, fill: Option<&str>) -> String {
        let mut svg = String::new();
        for subpath in &self.subpaths {
            let scale = |size: f64, extent: f64| if size > 0.0 { extent / size } else { 0.0 };
            let (sx, sy) = (scale(subpath.width, width), scale(subpath.height, height));
            let at = |x: f64, y: f64| format!("{} {}", number(x * sx), number(y * sy));
            let d: Vec<String> = subpath
                .segments
                .iter()
                .map(|segment| match *segment {
                    Segment::Move(x, y) => format!("M{}", at(x, y)),
                    Segment::Line(x, y) => format!("L{}", at(x, y)),
                    Segment::Arc {
                        rx,
                        ry,
                        clockwise,
                        x,
                        y,
                    } => format!(
                        "A{} {} 0 0 {} {}",
                        number(rx * sx),
                        number(ry * sy),
                        u8::from(clockwise),
                        at(x, y)
                    ),
                    Segment::Close => "Z".into(),
                })
                .collect();
            if d.is_empty() {
                continue;
            }
            let fill = fill.filter(|_| subpath.filled).unwrap_or("none");
            let stroke = match self.stroke.as_ref().filter(|_| subpath.stroked) {
                Some((colour, width)) => format!(
                    " stroke=\"{colour}\" stroke-width=\"{}\" stroke-linejoin=\"round\" stroke-linecap=\"round\"",
                    number(*width)
                ),
                None => String::new(),
            };
            svg.push_str(&format!(
                "<path d=\"{}\" fill=\"{fill}\"{stroke}/>",
                d.join(" ")
            ));
        }
        svg
    }
}
