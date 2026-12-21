//! Groups: a `p:grpSp`'s members, read so the preview can draw them, and
//! placed on the slide through the group's transform. Members stay
//! read-only: `set_geometry` moves and scales the group as a whole.
//!
//! A group's `grpSpPr/xfrm` maps its members' child space (`chOff`,
//! `chExt`) onto its own box (`off`, `ext`), then mirrors (`flipH`,
//! `flipV`) and rotates (`rot`) them about the box's centre. A member keeps
//! a rectangular box: its centre follows the mapping and its extent scales,
//! with the scales swapped for a member turned a quarter (rotated 45° up
//! to 135°, or 225° up to 315°), as LibreOffice's PowerPoint import does.
//! A group the reader cannot place this way stays a retained group, with the
//! reason.
use super::limits::{MAX_COORDINATE_EMU, MAX_DECK_SHAPES};
use super::xml::Element;
use super::{emu, read_rect, read_shape, xsd_true, ReadBudget, ShapeSource, SlideRect, SlideShape};
use std::collections::BTreeSet;

/// Children of a group's tree that are its properties, not members.
const PROPERTIES: [&str; 3] = ["nvGrpSpPr", "grpSpPr", "extLst"];

/// The members of `node`, a `p:grpSp` on a slide or in artwork, placed on
/// the slide, each member group's own members with it. Refuses, saying
/// why, a group without a readable transform of its own, a member the
/// reader cannot read, and a group whose members would overrun the deck's
/// member budget, which is then left as it was.
pub(super) fn read_members(
    source: &ShapeSource,
    node: &Element,
    preview_budget: &mut ReadBudget,
) -> Result<Vec<SlideShape>, String> {
    let transform = GroupTransform::read(node)?;
    let count = member_count(node);
    if count > preview_budget.group_members {
        return Err(format!(
            "the deck's {MAX_DECK_SHAPES}-member budget for drawing groups is spent"
        ));
    }
    // What a group left undrawn gives back; tags parts read stay read.
    let before = (
        preview_budget.image_bytes,
        preview_budget.image_pixels,
        preview_budget.group_members,
    );
    let source = ShapeSource {
        member: true,
        ..*source
    };
    let mut members = Vec::new();
    for child in node
        .children
        .iter()
        .filter(|child| !PROPERTIES.contains(&child.name.as_str()))
    {
        preview_budget.group_members -= 1;
        let placed = read_shape(&source, child, preview_budget)
            .map_err(|error| format!("a member could not be read ({})", error.message))
            .and_then(|mut member| {
                transform.place(&mut member);
                if on_the_map(&member) {
                    Ok(member)
                } else {
                    Err(format!(
                        "it places a member beyond ±{} pt",
                        MAX_COORDINATE_EMU / 12_700
                    ))
                }
            });
        match placed {
            Ok(member) => members.push(member),
            Err(reason) => {
                (
                    preview_budget.image_bytes,
                    preview_budget.image_pixels,
                    preview_budget.group_members,
                ) = before;
                return Err(reason);
            }
        }
    }
    Ok(members)
}

/// `shape` and each member of its own lie within the coordinates the
/// reader accepts from XML: nested scaling cannot run a box to infinity.
fn on_the_map(shape: &SlideShape) -> bool {
    let bound = MAX_COORDINATE_EMU as f64 / 12_700.0;
    shape.rect.is_none_or(|rect| {
        [rect.x, rect.y, rect.width, rect.height, rect.rotation]
            .iter()
            .all(|value| value.is_finite() && value.abs() <= bound)
    }) && shape.members.iter().all(on_the_map)
}

/// Every member of `node` at every depth: what drawing it costs the budget.
fn member_count(node: &Element) -> usize {
    node.children
        .iter()
        .filter(|child| !PROPERTIES.contains(&child.name.as_str()))
        .map(|child| {
            1 + if child.name == "grpSp" {
                member_count(child)
            } else {
                0
            }
        })
        .sum()
}

/// Appends each warning of `members` and their own members that `warnings`
/// does not hold yet, each naming its member: one that does not quote the
/// member's name already starts "Member '<name>': ".
pub(super) fn collect_warnings(members: &[SlideShape], warnings: &mut Vec<String>) {
    let mut seen: BTreeSet<String> = warnings.iter().cloned().collect();
    let mut pending: Vec<&SlideShape> = members.iter().rev().collect();
    while let Some(member) = pending.pop() {
        let quoted = format!("'{}'", member.name);
        for warning in &member.warnings {
            let named = if warning.contains(&quoted) {
                warning.clone()
            } else {
                format!("Member {quoted}: {warning}")
            };
            if seen.insert(named.clone()) {
                warnings.push(named);
            }
        }
        pending.extend(member.members.iter().rev());
    }
}

/// Where a member at `child` sits on the slide when its group's box is
/// `rect`, mirrored by `flip_h` and `flip_v`, and its child space is that
/// same box, as a chart's is: `GroupTransform::map` at a scale of one.
pub(super) fn place_in(
    rect: &SlideRect,
    flip_h: bool,
    flip_v: bool,
    child: &SlideRect,
) -> SlideRect {
    GroupTransform {
        rect: *rect,
        flip_h,
        flip_v,
        child_x: rect.x,
        child_y: rect.y,
        scale_x: 1.0,
        scale_y: 1.0,
    }
    .map(child)
}

/// A group's own box, rotation and flips, and the child space its members'
/// transforms are written in. Lengths in points.
struct GroupTransform {
    rect: SlideRect,
    flip_h: bool,
    flip_v: bool,
    child_x: f64,
    child_y: f64,
    /// How far one point of child space reaches on the slide, across and
    /// down. A child extent of zero (a group of level lines) maps as 1.
    scale_x: f64,
    scale_y: f64,
}

impl GroupTransform {
    fn read(node: &Element) -> Result<Self, String> {
        let transform = node
            .child("grpSpPr")
            .and_then(|properties| properties.child("xfrm"))
            .ok_or("it has no transform of its own")?;
        // The group's own box, as `SlideShape::rect` reads it.
        let rect = read_rect(transform).map_err(|error| error.message)?;
        let child = |name: &str, x: &str, y: &str| -> Result<(f64, f64), String> {
            let element = transform
                .child(name)
                .ok_or_else(|| format!("its transform has no child space ({name})"))?;
            let value = |key| {
                emu(element.attr(key)).map_err(|_| format!("its transform's {name} is unreadable"))
            };
            Ok((value(x)?, value(y)?))
        };
        let (child_x, child_y) = child("chOff", "x", "y")?;
        let (child_width, child_height) = child("chExt", "cx", "cy")?;
        if child_width < 0.0 || child_height < 0.0 {
            return Err("its child space has a negative extent".into());
        }
        let scale = |extent: f64, child: f64| if child == 0.0 { 1.0 } else { extent / child };
        Ok(Self {
            flip_h: xsd_true(transform.attr("flipH")),
            flip_v: xsd_true(transform.attr("flipV")),
            child_x,
            child_y,
            scale_x: scale(rect.width, child_width),
            scale_y: scale(rect.height, child_height),
            rect,
        })
    }

    /// Moves `member`, and each member of its own, from this group's child
    /// space onto the space the group itself sits in.
    fn place(&self, member: &mut SlideShape) {
        if let Some(rect) = member.rect.as_mut() {
            *rect = self.map(rect);
            member.flip_h ^= self.flip_h;
            member.flip_v ^= self.flip_v;
        }
        for inner in &mut member.members {
            self.place(inner);
        }
    }

    fn map(&self, child: &SlideRect) -> SlideRect {
        let group = &self.rect;
        // Nearest to a quarter or three-quarter turn: 45° up to 135°, or
        // 225° up to 315° (half-way angles round up).
        let quarter_turn = (child.rotation.rem_euclid(360.0) / 90.0).round() as i64 % 2 == 1;
        let (width, height) = if quarter_turn {
            (child.width * self.scale_y, child.height * self.scale_x)
        } else {
            (child.width * self.scale_x, child.height * self.scale_y)
        };
        // The member's centre in the group's unrotated, unmirrored box.
        let mut x = group.x + (child.x + child.width / 2.0 - self.child_x) * self.scale_x;
        let mut y = group.y + (child.y + child.height / 2.0 - self.child_y) * self.scale_y;
        let (centre_x, centre_y) = (group.x + group.width / 2.0, group.y + group.height / 2.0);
        if self.flip_h {
            x = 2.0 * centre_x - x;
        }
        if self.flip_v {
            y = 2.0 * centre_y - y;
        }
        // Clockwise on the slide, whose y axis points down.
        let (sin, cos) = group.rotation.to_radians().sin_cos();
        let (dx, dy) = (x - centre_x, y - centre_y);
        let (x, y) = (
            centre_x + dx * cos - dy * sin,
            centre_y + dx * sin + dy * cos,
        );
        // One mirror reverses the member's turn; two are a half turn, which
        // keeps it.
        let own = if self.flip_h != self.flip_v {
            -child.rotation
        } else {
            child.rotation
        };
        SlideRect {
            x: x - width / 2.0,
            y: y - height / 2.0,
            width,
            height,
            rotation: (own + group.rotation).rem_euclid(360.0),
        }
    }
}
