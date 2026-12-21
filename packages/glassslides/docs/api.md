# GlassSlides API guide

All types are in `glassslides-core`. The core accepts owned bytes and returns
owned bytes; it never opens a path.

```rust
use glassslides_core::{SlidesDocument, SlidesOperation, SlidesTransaction};

// Open: structural descriptor plus a content-addressed revision.
let document = SlidesDocument::open(bytes)?;
let descriptor = document.descriptor(); // slides, shapes, layouts, notes, capabilities, limits
let revision = document.revision();

// Edit: typed, revision-bound transactions. Both human (ribbon) and agent
// (apply_pptx_edits) edits compile to these.
let transaction = SlidesTransaction {
    base_revision: revision.clone(),
    actor: Some("reviewer".into()),
    edits: vec![SlidesOperation::SetText { anchor, text: "Q3".into() }],
};
let (written, receipt) = document.apply(&transaction)?;
// receipt.verification.passed, receipt.preservation, receipt.before/after

// Session: bounded history, undo/redo, revision guards, atomic admission.
use glassslides_core::{EditSession, EditSessionLimits};
let mut session = EditSession::new(document, EditSessionLimits::default())?;
let receipt = session.apply_if(&transaction, |document, receipt| {
    // host byte budget: admit only while the retained cost fits
    Ok(())
})?;
session.undo(&receipt.output_revision)?;
```

`descriptor.capabilities` lists what the engine can do, including what it
cannot do yet (`false`); the flags describe the core only, and a host reports
its own abilities. `descriptor.limits` (the `RESOURCE_LIMITS` constant) lists
every bound the engine enforces: package, XML, deck, image preview, edit,
creation, render and search. Refusals the core writes quote the number they
enforce; glass-opc's part-size and expanded-size refusals do not. Build forms
and tool schemas from these values instead of restating them.

Text runs report their resolved typography. `size` walks the run, its
paragraph, the shape's list style, the matching layout and master
placeholders, the master's title, body or other text style and the
presentation default, and `size_source` names the level that set it (`run`
means the run's own `sz`; `default` means nothing did and PowerPoint's 18 pt
applies). The nearest level that sets a positive `sz` decides, even outside
the 1–400 pt edit range. Dates, footers, slide numbers and objects that are
not placeholders take the master's other style; the rest of the placeholders
take its title or body style. A master or theme that cannot be read drops its
level and adds a descriptor warning; an unreadable layout still fails the
open. `SetFontSize` writes the size on every run even when it equals the
inherited one, and is a no-op only when every run, paragraph default and
end-of-paragraph mark already carries it. `color` resolves through the same
chain, and `color_source` names the level whose fill set it (`run`,
`paragraph`, `shape`, `layout`, `master`, `presentation`), with two more:
`style`, a shape style's font colour (`p:style/a:fontRef`), which only the
run, its paragraph and the shape's own list style override; and
`hyperlink`, the theme's hyperlink colour, which a linked run shows unless
its link carries the Office 2018 hyperlink-colour extension saying it takes
the run's colour. A mark's own `buClr` is `bullet`. Colours are `srgbClr`,
`sysClr` or `schemeClr` through the slide's colour map (its
`overrideClrMapping`, else its layout's, else the master's `clrMap`) and the
master's theme, with `lumMod` and `lumOff` applied in HSL and `tint` and
`shade` in linear RGB, as LibreOffice's PowerPoint import applies them.
`alpha`, `alphaMod` and `alphaOff` compose into `#RRGGBBAA` for translucent colours;
PowerPoint is unverified. `unresolved` means no level sets a colour, or the
nearest one is not a solid colour this resolves (a gradient or no fill,
`prstClr` and other colour models, `satMod` and other unsupported transforms),
or table text in a table whose unapplied style would colour it; `color` is
then the stand-in `#111827`, not the colour the text shows, and a warning on
the object names each reason. `capabilities.resolved_typography` is true.

Each slide reports its `background_fill` (the nearest `p:bg` of the slide,
its layout and its master) and, in `artwork_parts`, the keys of the layout
and master artwork whose read-only objects draw beneath it. The descriptor
stores those objects once per key in `artwork`, and background pictures once
per media part in `background_images`, so neither grows with the slide
count. Image previews (`background_images` and each picture's
`image_data_url`) stay in memory for `render` and are never serialized: the
descriptor a host sends on every open carries no image bytes, and a preview
reaches a webview only inside the SVG of a slide that shows it. A key is the
layout or master part, except that a master beneath a
layout that overrides the colour map is recoloured by it and keyed
`<master part>#<layout part>`. A slide's own objects map colours through its
`overrideClrMapping`, else its layout's, else the master's `clrMap`; what it
inherits maps through its layout's, else the master's. Artwork anchors name
the layout or master part, and operations refuse them as stale. `render`
draws the background, then the master's artwork, the layout's, and the
slide's own objects.

`render` returns a self-contained SVG: it embeds each bundled face it draws
with as an `@font-face` rule, since an SVG shown through `<img>` reaches no
other fonts, and `faces` names them. A face's rule is 0.08–1.1 MB and the same
in every render, so a host that shows many renders asks for
`render_with(index, SlideFaceEmbedding::Referenced)`: the SVG then holds an
empty `SLIDE_FACE_SLOT` instead, and replacing it with a `<style>` holding
`slide_face_css(face)` for each of `faces`, in order, gives the `render` SVG
byte for byte. GlassWork sends each face to its webview once and fills the
slot there.

`render` lays text out the way it draws it. Each run is shaped in its
preview face (`family`): the bundled metric-compatible face for its typeface
(`source_family`) — Carlito for Calibri, Caladea for Cambria, Liberation
Sans, Serif and Mono for Arial, Times New Roman and Courier New — else Inter.
Lines break at the box's inner width, after spaces and hyphens (not a
hyphen-minus before a digit, as in "-5%") and around CJK ideographs; an
`a:br` starts a line, and a word wider than the line breaks between
characters with a render warning. `text_body` gives the insets, anchor and
wrap, resolved through the shape and its layout and master placeholders,
and `autofit`: `shrink_text` (`normAutofit`) draws every run and mark at the
`font_scale` it stores and multiplies line and paragraph spacing by
`100 - line_spacing_reduction` percent (at single spacing the line is
shortened below its text, as LibreOffice does), as stored, never recomputed;
`resize_shape` (`spAutoFit`) keeps the stored box. Paragraphs give
`alignment`, `margin_left`, `indent`, `bulleted`, `mark`, `line_spacing`,
`space_before` and `space_after`, resolved like `alignment`, and an empty
paragraph's line takes `end_size`. Line metrics do not depend on the face,
as in LibreOffice's PowerPoint import: single spacing is 1.2 times a line's
largest size, the baseline sits that height minus the size above the line's
bottom, `line_spacing` (`lnSpc`) is a percentage of single spacing or exact
points, and extra spacing goes above the text. `space_before` and
`space_after` (`spcBef`, `spcAft`) are points or a percentage of the
paragraph's largest unscaled run size; the first paragraph's space before
and the last one's space after do not count. `bulleted` resolves `buChar`,
`buAutoNum` and `buBlip` against `buNone` like `alignment`, so body
placeholders inherit their master's bullets. `mark` is the run the preview
draws on the first line: the bullet character, or the number in an arabic,
alphabetic or roman scheme with its punctuation (numbers run per outline
level; paragraphs without text neither show nor count one), in `buFont`,
`buSzPct` or `buSzPts`, and `buClr` where set, else the first run's, and at
most `max_mark_chars` characters. A repeated `startAt` continues the
sequence ("IV.", "V."), on the unverified belief that PowerPoint writes
`startAt` on every paragraph of a started list; LibreOffice restarts at
each ("IV.", "IV."). A bullet in a symbol font (Wingdings or Symbol, or any
`buFont` with `charset="2"`) draws as its Unicode equivalent in Inter where
the preview has one: Wingdings' small and large squares, circle, diamonds
and check (the check lighter than Wingdings' bold one), and Symbol's
bullet. As LibreOffice places it (PowerPoint is unverified), the mark
starts at the lesser of `margin_left` and `margin_left + indent` and the
text at the greater, or right after a mark too wide for that gap. Each
`text_fit` entry reports `lines`, the widest line and the total height in
points, `line_widths` (each line's drawn width by line number, 0 for a line
with no text), a `status`, and `measuring_faces`, which names each face, marks' included,
and whether its widths are the deck typeface's (`same`,
`metric_compatible`) or Inter's (`inter_substitute`, a symbol-font bullet's
included). `fits_preview` and `shrunk_by_autofit` (fits at a stored scale
below 100 percent or a stored spacing reduction) are fits; `overflow` is measured at the stored scale,
with a render warning when an editor would refit the text or grow the box.
`unmeasured_glyphs` means a preview face lacks some characters, and
`unsupported_layout` marks vertical or multi-column text, previewed
horizontally in one column, and a paragraph whose mark the preview cannot
place (a picture bullet, another numbering scheme, a number past
`max_autonumber`, a symbol-font character without an equivalent, a bullet or
number longer than `max_mark_chars`, or a mark left of the box), with a
render warning. Tab stops are not applied.

Shapes report where their box came from. `geometry_source` is `explicit`
for an object's own transform; a placeholder without one takes the matching
layout placeholder's box (`layout`), else the matching master placeholder's
(`master`); it is `null` exactly when `rect` is. `SetGeometry` on an
inherited box writes the placeholder's own transform, first in its `spPr`,
even when the rect equals the inherited one, and the receipt's check says so;
it is a no-op only on a transform the object already owns.

`SetGeometry` writes only a transform's offset, extent and rotation.
`flip_h` and `flip_v` report the resolved transform's flips and are
read-only: a flipped object moves with its flips kept, an inherited flipped
box becomes the object's own with its flips, and `SlideRect` never carries
them. A group's box is its own `grpSpPr` transform, never a member's; moving
or resizing it leaves its child offset and extent (`chOff`, `chExt`) as they
are, so the members move and scale with it. A group without a transform of
its own has no box. `geometry_editable` says whether `SetGeometry` can move
an object: false when it has no box, for alternate content (each choice
keeps its own box) and for a placeholder with no `spPr` to hold one, each
with a shape warning; `SetGeometry` refuses those with the same reason.

`SetLayout` rebinds a slide to a layout already in the package. A placeholder
matches the new layout by the same idx-then-type rule the inheritance uses.
One the new layout has no slot for keeps its position: a box it inherited
becomes its own transform (offset, extent, rotation and flips copied), and its
text style now follows the master's title, body or other style. A matched
placeholder without its own transform follows the new layout's box, unless
that layout and its master give it none, when it keeps its box the same way.
`receipt.layout_remap` lists each placeholder's `anchor`, `matched` and
`materialized_geometry`. `ResetPlaceholders` removes the own transform of each
shape placeholder with a slot in its layout, so it follows the layout's or
master's box again (pictures, which would stretch, and graphic frames keep
theirs); text and its formatting are
untouched, placeholders without a slot keep their box, and a box that would
leave the slide refuses. When every placeholder with a box of its own keeps
it, the reset refuses and names why each one kept its box; the check of a
partial reset names them too. `SetLayout` likewise refuses when a placeholder
it moves to the new layout's box would leave the slide. Before this, `SetLayout` rewrote only the layout
relationship, so an older recorded `set_layout` whose slide has such a
placeholder no longer replays byte for byte; its receipt still holds the
post-state.

Objects the engine cannot preview faithfully or edit have `kind`
`retained_opaque`, and `opaque_kind` says what they are (`table`, `chart`,
`smart_art`, `connector`, `group`, an unpreviewable `image` and so on); it is
set exactly when `kind` is `retained_opaque`. Graphic frames classify by
their `a:graphicData` URI and `mc:AlternateContent` by the object in its
first choice, except that a wrapped shape's outline does not name it: one
that only a custom or unsupported preset outline would classify is
`alternate_content`, since its text body is not read through the wrapper.
Classification never descends into a group (reading a readable group's
members, below, does).

A table graphic frame whose `a:tbl` the reader maps onto its grid has `kind`
`table` and `table` set (`SlideTable`, `Some` exactly when `kind` is
`table`): `columns` (widths in points), and `rows`, each with its stored
`height` and one `SlideTableCell` per grid column. A cell carries its
`grid_span` and `row_span`, `merged` when an earlier cell's span covers it
(its text is kept and never drawn), `text_body` (insets from its margins,
its vertical anchor; always wrapping), `paragraphs` resolved like a text
box's, its own solid `fill`, `borders` (`left`, `right`, `top`,
`bottom`, each `unset`, `none`, `solid` with `color` and `width`, or
`unsupported`), and `editable_text` when `SetTableCellText` can rewrite it
(not merged, not layout or master artwork, and no field or hyperlink in its
text). The preview draws each unmerged cell's fill, then unset and
unsupported edges as thin grey lines, then solid edges, then its text; rows
keep their stored heights, with a warning naming the faces it measured
with when text overflows them. Table
styles are not applied: a table that names one warns that its fills,
borders and text formatting are not drawn. A table frame the reader cannot
map (no `a:tbl`, unreadable widths or heights, rows whose cell count differs
from the grid, spans that are not counts, reach past the grid or overlap,
or more than `limits.max_table_cells` grid slots) stays `retained_opaque`
with `opaque_kind` `table` and a warning naming the reason; nothing edits
it. `SetTableCellText` edits one cell of a `table`
(`capabilities.table_editing`).

A group (`p:grpSp`) whose members the reader can place has `kind` `group`
and `members` (`capabilities.group_rendering`): each member read like a slide
object, bottom first, with its `rect` on the slide. The group maps its
members' child space (`chOff`, `chExt`) onto its own box (`off`, `ext`),
then mirrors (`flipH`, `flipV`) and rotates (`rot`) them about the box's
centre; a member group places its own members the same way first. A
member's centre follows that mapping and its extent scales with the group,
the scales swapped for a member turned 45° up to 135° or 225° up to 315°; a
mirror reverses a member's turn and flips it (`flip_h`, `flip_v`), and a
child extent of zero maps one to one. The preview draws each member as it
would draw the object on the slide (a retained member as its box; in layout
or master artwork, not at all) and reports no text fit for them. Members are
read-only: they are not slide objects, their `editable_text` and
`geometry_editable` are false, a member placeholder takes no layout or
master box, an anchor naming a member refuses as `StaleAnchor` naming its
group, search reads their text through the group's `retained_text`, and the
group carries their warnings once each, a warning that does not quote the
member's name prefixed `Member '<name>': `. `SetGeometry` moves and scales the
group as a whole. A group without a readable transform of its own (no
`xfrm`, no child offset or extent, a negative child extent), with a member
the reader cannot read or would place beyond `limits.max_coordinate_emu`,
or whose members would overrun the deck's budget of `limits.max_deck_shapes`
group members stays `retained_opaque` with `opaque_kind` `group` and a
warning naming the reason, as does a group inside alternate content.

A group whose tags part holds a GlassSlides chart table (`p:nvGrpSpPr/
p:nvPr/p:custDataLst/p:tags` naming `ppt/tags/tagN.xml`, which holds
`<p:tag name="GLASSSLIDES_CHART_V1" val="{json}"/>`) has `kind` `chart`,
its table in `chart` (`SlidesChartSpec`, `Some` exactly when `kind` is
`chart`) and its drawing in `members`, read and placed like a group's
(`capabilities.charts`). Inside a chart, and nowhere else, a member outlined
by `a:custGeom` is drawn instead of retained: its `geometry` is `custom`, and
the preview draws its `moveTo`, `lnTo`, `arcTo` and `close` commands, each
path stretched from its own `w` and `h` onto the member's box, filled unless
the path says `fill="none"`, and stroked with the shape's `a:ln` solid colour
and width. An `arcTo`'s angles are visual (the point at `stAng` lies in that
direction from the ellipse's centre, as the preset shapes' `cat2` and `sat2`
guides compute it), and it is drawn as SVG arcs of at most a half turn. A
path that names a geometry guide, uses any other command (curves included)
or runs past `limits.max_path_commands` leaves that member retained with a
warning. An `arcTo` sweeping past two turns only retraces its ellipse, so
it is drawn as its last one to two turns, which end where it does: one
`arcTo` is at most four arcs, however many turns it asks for. Search reads a
chart's title, series names and categories through its `retained_text`.
Only the group's first `p:tags` counts (a customer data list holds one), and
only through an internal `tags` relationship. One open scans each tags part
once, however many groups name it, and a part backs one group: another group
naming a part an earlier one named previews as a group with a warning (the
same group read again, as a master is beneath each layout that recolours it,
keeps its chart). The
tag's value is read only from a tags part within
`limits.max_chart_data_bytes`, parsed into the typed table (unknown fields
refuse, so its depth is the table's) and checked against the chart bounds
(`limits.max_chart_series`, `max_chart_points`, `max_chart_label_chars`,
`max_chart_value`, `max_chart_decimals`, `max_number_format_chars`); data
that fails any of these leaves the group a group with a warning saying why.
A native chart (`c:chart` in a graphic frame) stays `retained_opaque` with
`opaque_kind` `chart`.

Each slide's `comments` (`capabilities.comments`) are its review comments in
the order stored, read-only: `SlideComment { id, format, author, created,
text, anchor, status, replies }`. A legacy comment (`format` `legacy`, from
the slide's `comments` relationship) has the id `<authorId>:<idx>`, the name
`commentAuthors.xml` gives its author, its stored `dt` and its text; a
legacy comment whose `p15:parentCm` names a comment that starts a thread is
that thread's reply instead. A modern comment (`format` `modern`, from the
`http://schemas.microsoft.com/office/2018/10/relationships/comments`
relationship) has its GUID, the name `authors.xml` gives its `authorId`
(matched whatever the case of its hex digits), its `created` date, its
`txBody` text (paragraphs joined by line feeds), its `status` (`active`
when it has none) and its `replyLst` replies; its `anchor` is the slide
object the first object moniker of its `deMkLst` or `txMkLst` names, when
that object is on the slide. `author` is `None` when the author list does
not name the author, and `created` is `None` when the stored value is not an
`xsd:dateTime`. A comment part that is missing, unparseable or not a
comment list, and a comment whose identity is malformed (a modern id that is
not a GUID, a legacy `authorId` or `idx` that is not an unsigned int) or
repeats one on its slide, is left out with a warning; so are comments and
replies past `limits.max_deck_comments` across the deck, and text and author
names are cut at `limits.max_comment_chars`, with a warning. No operation
writes comments; edit receipts' `before`/`after` slides leave them out.
`DeleteShape` on an object a modern comment is attached to leaves the
comment in the package naming a missing id, so it reads as on the slide;
the operation's check says how many comments that happened to.

`search(query, limit)` returns the slide objects whose text holds the query,
trimmed and case-insensitively, in slide and object order: each object's
paragraphs (`source: shape_text`, `editable` when `set_text` can rewrite
them), then either a `table`'s unmerged cells row by row (`source:
table_cell`, `cell` naming its zero-based `row` and `column`, `editable`
when `set_table_cell_text` can rewrite it) or another object's
`retained_text` (`source: retained_text`, never `editable`), the inner text
of an unreadable table's cells, a group's members, or a chart's title, series
names and categories; every hit is anchored
on the whole object (a group's hit on the group), and `cell` is `None`
except on a `table_cell` hit. A
hit's `text` is the first line holding the
query, else the start of the text (a query spanning lines), cut to
`limits.max_search_excerpt_chars`; `limits.max_retained_text_chars` bounds
each object's retained text, and a retained object, group or chart cut
there warns that the rest is not searchable (a chart at every chart bound,
213 labels of 100 characters, runs past it). A readable table's `retained_text` is a read-only
overview cut there without a warning, since search reads its cells in
full. Edit receipts' `before`/`after` slides leave retained text out
(empty), a table's cells out (`table` is `None`) and a group's members out
(`members` is empty), as they leave out image previews. `resolve_anchor(anchor)` returns the
anchored object's `slide_index` in this revision, or a `StaleAnchor` error
when no slide holds it (layout and master artwork included).

`has_macros` follows the package wiring, never a file name. It is true when
the presentation's `vbaProject` relationship reaches a part
(`macros.vba_relationship`, matched as OPC compares part names: ASCII
case-insensitively after percent-decoding), or when a macro-enabled deck has
one that reaches nothing (`macros.unresolved_vba_target`), so broken wiring
fails closed. `macros.vba_parts` lists every `vbaProject.bin`, referenced or
not; an unreferenced one, broken wiring and a referenced project in a content
type that is not macro-enabled each add a descriptor warning.

`document.format()` names the package format from the content type
`[Content_Types].xml` declares for `/ppt/presentation.xml`, never from a file
name: `Some(SlidesFormat::Pptx | Pptm | Potx)`, whose `extension()` is the one a
published copy must carry, since PowerPoint refuses a file whose extension
disagrees with its content type. It is `None` for a presentation type
GlassSlides opens but does not save under its own extension (a slideshow,
macro-enabled template or add-in) and when none is declared
(`test:the_package_format_comes_from_the_presentation_content_type_not_a_name`).

`DeleteSlide` and `MoveSlide` change the slide list. A deletion removes the
slide, its rels part and its own notes slide with the notes' rels part, their
content-type overrides, the presentation relationship and the `sldIdLst` and
`p14:sectionLst` entries; it keeps every part the slide used and lists in
`receipt.retained_unreferenced_parts` the ones no chain of relationships from
the package root reaches now, including what they use in turn (a chart's
embedded workbook). A relationship target GlassSlides cannot resolve (a `..`
escape) refuses deletion; an absolute URI such as `https://…` names no part and
does not. The last slide, a slide in a custom show and a slide another part
links to refuse. `MoveSlide` places the slide after `after` (a slide part), or
first without it, and moves its section entry beside its new neighbour.
`receipt.removed_slides` and `receipt.slide_order` (the saved order) record the
structure change.

`InsertSlide` and `DuplicateSlide` add a slide after `after`, or first without
it, and record it in `receipt.created_slides`. Each new part (slide, notes
slide and their rels parts) takes the next number in its directory past every
name the package, its content types and the transaction have used, so no part
name repeats within one transaction; it gets a content-type override, the
presentation a relationship and a `sldIdLst` entry (one past the highest id,
at least 256), and a sectioned deck a section entry beside the slide it
follows. `InsertSlide` binds a layout already in the package and writes one
placeholder per layout placeholder except date, footer and slide number,
copying `type`, `idx`, `orient` and `sz` with an empty `spPr`, so every box is
inherited (a placeholder nested inside a layout group gets no instance);
`title` and `body` fill the first title and the first body,
content or subtitle placeholder, and `notes` (even empty) adds a notes slide
as `SetNotes` does below. Text the layout has no placeholder for, and any
placeholder whose inherited box is missing or leaves the slide refuse. A deck
whose master was never rescaled to its slide size therefore cannot take a
slide from a layout that inherits the off-slide box. `DuplicateSlide` copies
the slide and notes XML byte for byte (including any `p14:creationId`) and
rewrites only the relationships that reach the source slide or its notes (the
slide's notes link, the notes' back-link, a jump to itself), which reach the
copy and its copied notes instead; layouts, pictures, media and links to
other slides are shared, not copied. A slide or notes
slide with any other internal relationship (a chart, embedded object,
diagram, comments or tags) refuses, because that part belongs to one slide.

`InsertTextBox` and `InsertShape` add one object on top of the slide `part`
(last in its shape tree, before any `extLst`) and record its anchor in
`receipt.created_shapes`; the slide part is the only part that changes. The
object has its own transform at `rect`, which must be a valid box lying on the
slide. Its shape id is one past every `cNvPr` id and every `spid` an animation
names, on the slide now or in the source, and every object id a modern comment
on the slide names, so no id the source slide used, even one the transaction
deleted, is handed out again, and neither a timing reference nor a comment
naming a missing object lands on the new one (an object added and deleted within
the same transaction may see its id reused); its name is its kind and that id
(`TextBox 7`, `Rectangle 7`, `Rounded Rectangle 7`, `Oval 7`). A text box
(`txBox="1"`, preset `rect`, `noFill`, `wrap="square"`, no autofit, so every
reader draws the stored box) holds `text`, one paragraph per line, which must
not be empty; `font_size`
writes `sz` on every run and end mark, so a later `SetFontSize` to the same
size is a no-op. A shape takes `geometry` (`rect`, `round_rect` or `ellipse`,
the presets the preview draws), a solid fill of `fill` (`#RRGGBB`) or, without
it, the theme's `accent1`, as PowerPoint fills a new shape, and no outline or
`p:style`; its body is anchored middle with centred paragraphs, and without
`text` it is one empty paragraph that `SetText` can fill later. Elements use
the prefixes the slide binds (a slide that binds no DrawingML prefix gets an
`xmlns:a` declaration on the new object). Verification checks that the
reopened slide is the slide as it was plus that one object on top, with the
requested box, outline, fill (without `fill`, an untransformed `schemeClr
accent1`), name and text.

`InsertImage` adds a picture (`p:pic`, named `Picture N` like the objects
above, with `noChangeAspect` and a stretched fill) on top of the slide `part`
and records it in `receipt.created_shapes`. `image` is a `SlidesImageSpec`:
PNG or JPEG `bytes`, which must decode whole within `max_image_preview_bytes`,
`max_image_preview_edge_pixels` and `max_image_preview_pixels` (the header is
checked before any raster is allocated), so every inserted picture is one the
preview can draw; and `alt_text`, the required one-line description written as
`descr`. The bytes become a new part `ppt/media/imageN.png` or `.jpeg`, N one
past every `imageN` name the package, its content types and the transaction
use, whatever the extension; the slide gains an image relationship to it, and
`[Content_Types].xml` a `Default` for the extension when none covers it (an
`Override` for the part when that extension's `Default` names another type).
With `rect` the picture fills that box, which must lie on the slide; without
it the picture takes its natural size, 96 pixels to the inch, scaled down to
fit the slide and centred. The picture always spells `r:embed`, declaring `r`
on itself when the slide binds that prefix to another namespace. The engine
never reads a path: a host reads the file the user picked and should record
the transaction with `bytes` emptied, as GlassWork does; such a record
refuses on replay, saying the picture must be inserted again from its file.
The receipt's check names the media part and the bytes' SHA-256. Verification
checks that the reopened slide is the slide as it was plus the picture on top,
with the box, name and description, wired through an image relationship to a
media part the deck did not have that holds exactly the bytes under the
content type of their encoding.

`SetZOrder` moves the object `anchor` names in its slide's stacking order:
`front` and `back` to the top or bottom, `forward` and `backward` past the
next object up or down, counting every object the slide lists. Only the
element's place in the shape tree changes: its bytes, its id, every other
object and every other part stay as they were, so animations still find it.
A move to where the object already is changes nothing, and a transaction of
only such moves fails the effective-change gate. Verification checks that the
reopened slide lists the same objects with that one at its new place.

`SetTextFormat { anchor, bold, italic, color, alignment }` formats a whole
text object (`kind` `text` with at least one run); at least one value is
required, and each one left out stays as it is. `bold` and `italic` are
written `"1"` or `"0"` and `color` (`#RRGGBB`) as a solid `srgbClr` fill, on
every run (`r`, `fld`, `br`; one without properties gets them), every
paragraph default (`pPr/defRPr`) and every end-of-paragraph mark, like
`SetFontSize`. The colour replaces the element's own fill (a second one is
removed) or goes right after its outline (`ln`), and each hyperlink (`hlinkClick`,
`hlinkMouseOver`) of a coloured element gains the Office 2018
hyperlink-colour extension (`hlinkClr val="tx"`, merged into its extension
list), so readers draw the linked text in that colour rather than the theme's
hyperlink colour. `alignment` (`left`,
`center`, `right`, `justify`) is written as `algn` on every paragraph's own
`pPr`, which a paragraph without one gets as its first child. Runs, fields,
hyperlinks, sizes, typefaces and every other attribute and child stay byte
for byte. Values equal to inherited ones are still written; the edit is a
no-op only when every element already carries every requested value itself
(a colour matched without regard to case, and each of its hyperlinks marked),
and an element that does stays byte-identical. A text body holding content
other than paragraphs, properties and extension lists refuses; so does a
paragraph holding content other than runs, fields, breaks, properties and
extension lists when bold, italic or colour is requested. Alignment alone
touches only each paragraph's `pPr`, so it applies whatever else the
paragraph holds.
Verification checks that every reopened run and paragraph carries the
requested values and nothing else changed: runs, text, links, sizes and
faces are as they were, and a bullet or number changes only to follow its
first run's new colour or face, as a mark without a colour or typeface of its
own does.

`SetTableCellText { anchor, row, column, text }` rewrites one cell of the
`table` object `anchor` names, `row` and `column` zero-based as
`SlideShape::table` lists them. Like `SetText`, each line becomes a
paragraph carrying the cell's first paragraph properties and first run
properties; a cell whose first paragraph has no run gives its end mark's
properties to the new run (as `SetText` and `SetNotes` now do), and a cell
without a text body gets one, ahead of its `tcPr`. Only that cell's text
body changes. The cell's spans, margins, fill and edges, every other cell and
every other part stay byte for byte. A merged continuation refuses and names
the cell that holds its text; a cell whose `editable_text` is false (it
holds a field or hyperlink), a cell outside the grid and an object that is
not a readable table refuse. The text the cell already reads is a no-op.
The receipt's check names the cell. Verification checks that the reopened
cell reads the text and that the table object is otherwise as it was: the
grid, every other cell, and the cell's own properties.

`InsertTable { part, rect, rows, header }` adds a table on top of the slide
`part` the way `InsertTextBox` adds a text box (same placement, id rule and
`created_shapes` entry), as a graphic frame named `Table` and its id with
`graphicFrameLocks noGrp="1"` and its own `p:xfrm` at `rect`, which must lie
on the slide and have a rotation of 0 (PowerPoint does not turn tables).
`rows` is each row's cell texts, top to bottom; every row has the same number
of cells, at least one, within `limits.max_table_cells` cells and
`limits.max_text_bytes` of text in all, and each text follows `SetText`'s
rules: no control character but tab and line feed, and neither U+FFFE nor
U+FFFF, which XML cannot hold. Every table on a slide counts toward the slide
part's `limits.max_xml_elements` (an empty cell is six elements, and each
line of text three more), so a transaction cannot stack tables past what the
slide can reopen: the table that would pass it refuses when applied, with
`limit_exceeded`, naming the table. The preview draws every cell's edges and
text, so a table near the cell limit renders slowly and as a large SVG. The box's width in EMU is shared among the columns (`a:gridCol`) and
its height among the rows (`a:tr h`), the first ones taking the remainder one
EMU each, so they add up to the frame exactly; a box too small to give each
column and row an EMU refuses. Each cell is a text body with one paragraph per
line (an empty line is an empty `a:p`) and an empty `a:tcPr`: no fill, edge,
margin or run formatting of its own. The table names PowerPoint's default
style, Medium Style 2 - Accent 1 (`{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}`),
with `bandRow="1"` and, when `header` is true, `firstRow="1"`, as PowerPoint
writes a table it inserts; PowerPoint and LibreOffice build that style in, so
no `tableStyles.xml` entry is added. The preview does not apply table styles:
the new table draws as a plain grid with thin grey lines, and the reader warns
so. A row too short for its text, or an empty row shorter than one line at
its end mark's size plus the cell's insets (28.8 pt at the default 18 pt),
keeps its stored height in the preview, which warns; PowerPoint and
LibreOffice grow it. Verification checks that the
reopened slide is the slide as it was plus that table: its box, name, grid to
the EMU, every cell's text with no merge, fill or edge of its own, and exactly
the `tblPr` flags and style id written.

`InsertChart { part, rect, chart }` adds a chart on top of the slide `part`
the way `InsertTextBox` adds a text box (same placement, id rule and
`created_shapes` entry), as a group named `Chart` and its id whose members
take the ids after it. `rect` must lie on the slide, have a rotation of 0 and
measure at least `limits.min_chart_width` by `limits.min_chart_height`
points; it is laid out as the EMU it is stored in. `chart` is the data table:
`kind` (`bar`, `column`, `line` or `pie`), an optional `title`, `categories`,
`series` (each a `name` and one value per category) and an optional
`number_format`, an Excel-style code `[prefix](0|#,##0)[.0 to .000000][%]
[suffix]`, prefix and suffix each at most
`limits.max_number_format_literal_chars` characters without digits or
format symbols; without one, axis values take thousands separators and the
axis step's decimals. It needs 1 to `limits.max_chart_series` series and 1 to
`limits.max_chart_points` categories; labels are one line of at most
`limits.max_chart_label_chars` characters; values are finite within
`limits.max_chart_value`. A line chart needs two categories; a pie takes one
series whose values are not negative and not all zero. The value axis steps
no finer than `limits.max_chart_decimals` digits write, so values nearer zero
than that, down to the smallest subnormal, share an axis of that step. The group's child
space is its own box, and its members are laid out deterministically from the
table and the box: gridlines, bars (or a 2 pt line per series, or pie wedges
clockwise from twelve o'clock with a white outline), the zero axis line,
value and category labels (9 pt, not wrapped; category labels that would
crowd are left out), a 14 pt bold title, and a legend of the series (or, for a
pie, the categories with their percentages) that ends in "+N more" when it
runs out of room. Label widths are estimated from character counts. Series
take the theme's accents 1 to 6, then the same six darkened
(`lumMod 60000`); gridlines, the axis and labels take fixed greys. The table
goes in a new `ppt/tags/tagN.xml` with a content-type override and the
slide's `tags` relationship to it; nothing else is added. It is shapes, not a
native chart: PowerPoint shows a group and its Edit Data is unavailable;
whether PowerPoint keeps the tag (the data) on save is unverified
(`native-powerpoint.md`, NOT RUN). LibreOffice draws the shapes and drops the
tag when it saves.
A chart counts toward the slide part's `limits.max_xml_elements`, and the
chart that would pass it refuses by name. Verification checks that the
reopened slide is the slide as it was plus that chart: its box, name and
table, every member's name, kind and box as the layout places it, and the
members' XML exactly as written, so every colour, outline, path and run is
checked.

`UpdateChartData { anchor, chart }` replaces the table of the `chart` object
`anchor` names and redraws it in its current box, keeping its id, name,
rotation and flips; its child space becomes that box, so a chart resized as a
group redraws at its new size instead of scaled. New members take fresh ids,
as new objects do. Only the slide and the chart's tags part change: the
group's interior and child space, and the tag's value, rewritten in place.
The same table in a chart already drawn as it would be is a no-op. A chart
whose tags part another relationship or another group also names refuses,
since rewriting it would change that object's data too; anything but a
`chart` refuses. Verification checks that the reopened chart holds the new
table and is drawn as the layout says, and that the rest of the slide is as
it was.

`AddAssertion { assertion }` stores a deck assertion (`SlidesAssertion
{ id, scope, predicate }`) after the deck's others, and `RemoveAssertion
{ id }` removes one; neither changes a slide. `id` is 1 to
`limits.max_assertion_name_chars` letters, digits, `-`, `_` or `.`, new to the
deck. `scope` is `{kind: "deck"}`, `{kind: "slides", parts}` or
`{kind: "shapes", anchors}`, each naming 1 to `limits.max_assertion_scope_items`
slides or objects the deck holds when it is added. `predicate` is one of:
`text_fits` (each text object's text fits its box as the preview measures it),
`within_safe_margin {inset_pt}` (each box, turned by its rotation, keeps that
many points from every slide edge), `fonts_within {families}` (each run's
Latin typeface is listed, compared without regard to case),
`colors_within {colors}` (each run's own `#RRGGBB` or `#RRGGBBAA` colour is listed),
`has_title` (each slide's title or centred-title placeholder holds text;
deck or slides scope only) or `linked_figure_resolves`, which nothing can
compute yet, so it is always stale. Lists hold 1 to
`limits.max_assertion_values` distinct values; a deck keeps at most
`limits.max_assertions`. Every variant is a struct, so a field a kind does
not take refuses. The list is stored as JSON in the presentation's tags part
(`p:custDataLst/p:tags`, tag `GLASSSLIDES_ASSERTIONS_V1`): in a new
`ppt/tags/tagN.xml` with a content-type override, a presentation
relationship and a `p:custDataLst` placed before `kinsoku`,
`defaultTextStyle`, `modifyVerifier` and `extLst`, or beside the other tags of
a tags part the presentation already names. Such a part another relationship
also names refuses, as do a customer data list naming a tags part the package
does not hold (a list names one at most) and a write past
`limits.max_assertion_data_bytes`. The reader parses at most that many bytes,
into the typed list only; a list it cannot read, or one past the other
bounds, leaves `descriptor.assertions` empty with a warning, and adding or
removing an assertion then refuses rather than write over it. Verification
checks that the reopened deck stores exactly the expected list, readable, and
the slides as they were. LibreOffice drops the tag when it saves; whether
PowerPoint keeps it is unverified (`native-powerpoint.md`, NOT RUN).

`document.evaluate_assertions()` evaluates every stored assertion against the
revision (`SlidesAssertionResult`): `status` is `pass`, `fail` or `stale`, with
a one-line `detail`, exact `passed`, `failed` and `stale` subject counts, and
the failing then stale `subjects` (each a slide `part`, an `anchor` for an
object, a `name` and its own status and detail), at most
`limits.max_assertion_subjects`. `stale` means not computed, never a pass: a
subject the evaluator cannot judge (text the preview does not measure: a
table, which PowerPoint grows to fit, a group's or chart's members, a
retained object's text, glyphs the faces lack, vertical or multi-column
text; a box the reader cannot place; a typeface it does not resolve; a colour
it does not resolve, which `SlideTextRun::color_source` names `unresolved`; a
retained object that may hold text the
reader does not read into runs, which `fonts_within` and `colors_within`
cannot judge), an object a shapes scope names that holds no text for a text
predicate, an anchor or slide no longer in the deck, a scope with nothing to
check, or `linked_figure_resolves`. The text predicates read a retained
object's own text body (a custom or unsupported preset outline's) like any
shape's, so a run there outside the list fails; SmartArt, charts, OLE
objects, equations and retained groups, tables, alternate content and
unknown objects keep text elsewhere, so they are stale unless a run the
reader does read already fails. Pictures, media, 3D models, ink and
connectors hold no text and are not text subjects in a deck or slides
scope.
A result fails when any subject fails, else is stale when any is. `text_fits`
names the faces it measured in (`measured_with`) and carries
`browser_agreement: stale`: evaluation runs no browser-engine check.
GlassWork's separate per-slide layout check compares `line_widths` with the
pinned Chromium's layout, in the same bundled faces.
Each edit's receipt carries `assertions`: the output's assertions whose scope
names a slide the transaction touched, created or removed (a deck scope, any
slide), and those it added, evaluated once against the output; the others
are not re-run, which keeps an edit's cost in what it touched.

`SetNotes` rewrites a slide's notes body as plain text, one paragraph per
line, and refuses notes holding fields, hyperlinks (click or hover) or line
breaks, which plain text would drop or, for a break, join across. On a slide without a notes part it adds one: a notes slide built from
the notes master's slide-image and body placeholders, with a rels part naming
the master and the slide, a content-type override, and a `notesSlide`
relationship from the slide. A deck without a notes master first gets the
creation template's notes master and its theme, byte for byte, each with an
override, plus a presentation relationship and a `notesMasterIdLst` entry
right after `sldMasterIdLst`. A notes master without a notes body, or a
presentation that lists a notes master its relationships do not reach,
refuses. A slide's `notes_editable` says whether `SetNotes` can write its
notes; when false, the `SetNotes` refusal says why. It is not a preview
warning, so the slide's `warnings` leave it out. When `SetNotes` or
`InsertSlide` adds the notes master, verification also checks that
`notesMasterIdLst` lists it under its presentation relationship id.

`ReplaceNotesText { part, find, replace, occurrence }` replaces one match in
a slide's notes, read as the descriptor's `notes` reads them (paragraphs
joined by line feeds, line breaks contributing nothing). `occurrence` is
1-based in notes order; without it `find` must match exactly once. The
replacement goes into the first run the match touches, keeping that run's
properties; the rest of the match leaves the runs after it, which stay, even
emptied. A match that touches a field, crosses a line break or paragraph, or
spans a hyperlink run (click or hover) and another run refuses, so fields
and links survive. A paragraph holding text outside its direct runs and
fields (for example an equation's fallback inside `mc:AlternateContent`)
refuses, since a splice could not keep that text in place.
Verification checks the reopened notes text and that the notes part kept
every paragraph, run, field, line break and link.

`apply` verifies each operation that changed something against the deck
reopened with it applied, and that reopening is the deck the next operation
applies to. The last changed operation is verified directly on the saved
output, which is reopened once in any case. A slide that an earlier
operation touched and the last did not must then equal its verified
post-state in the output, and every untouched part its source bytes. The
slides the last operation touched, and the slide order, rest on that
operation's own verification and the byte check, which in a one-edit
transaction are the whole check. A transaction therefore rereads the deck
once per changed operation, not twice or three times (S27).

`apply_text_parts` is the lower-level entry for exact byte replacements
(the agent's find/replace path); an empty or unchanged patch set fails
verification with a named reason instead of shipping a version.

`verify_slides_transaction(base_bytes, &transaction, output_bytes)` replays a
retained transaction independently — the host can verify without keeping its
own copy.

Errors are typed (`SlidesError` / `SlidesErrorKind`); `String` conversion
exists only for host boundaries. The wire contract is snake_case JSON; the
desktop TypeScript mirror lives in `apps/desktop/src/lib/ipc/glassSlides.ts`.
`slides_contract_locks.rs` checks each interface it exports against the
fields the core or host serializes, each string union against the Rust enum's
variants, and the `SlidesOperation` members against the core's operations by
exact `op: '<tag>'` token, comments ignored; `agent::pptx_tools` checks each
operation's fields against the generated schema.
`every_exported_glass_slides_type_is_named_by_a_lock` fails when the file
exports a type no lock names. The mirror is not a published package.

## Agent tools: glassslides-agent

`glassslides-agent` is the internal, unpublished tool contract over the core
that an agent host (GlassWork, or an MCP client through `glassslides mcp`)
drives. It has five tools,
`open_pptx`, `inspect_pptx`, `apply_pptx_edits`, `verify_pptx_edits` and
`save_pptx`, and `CONTRACT_VERSION` 1. `tool_catalog()` gives each tool's
name, description and input schema, generated from the request types; the
apply schema embeds the core's `SlidesOperation` union unchanged, so every
core operation is reachable
(`test:every_core_operation_is_reachable_through_apply_pptx_edits`), and
each bound a description states is read from `RESOURCE_LIMITS`
(`test:the_catalog_states_limits_from_the_constants_that_enforce_them`).
Unknown fields refuse everywhere
(`test:schema_catalog_is_exact_and_unknown_fields_refuse`).

```rust
use glassslides_agent::{SlidesToolLimits, SlidesToolServer};

let mut server = SlidesToolServer::new(host, SlidesToolLimits::default());
let opened = server.call("open_pptx", json!({"source": "deck-ref"}))?;
// copy opened["pptx_id"] and opened["revision"] into every later call
```

The crate never opens a path (`test:no_host_imports_in_agent_sources`). A
host implements `SlidesToolHost`: `authorize` sees each call's intent (its
source, asset references, the source's revision when opened, the
destination and, on save, the package format) before anything is read or
published (`test:authorization_precedes_every_read_and_publication`);
`resolve_source` and `resolve_asset` return bytes, the latter
refusing every asset by default; `write_output` publishes; `record_trace`
keeps each request and result with the contract version. A trace failure
after a save keeps the published reference and marks the result
`audit_failed`
(`test:audit_failure_after_publication_keeps_the_output_reference`).

- `open_pptx` takes a host source reference or `create` slides from the
  bundled template, and returns a `pptx_id` namespaced by the server's
  session id, so a fresh server never resolves a stale transcript's handle
  (`test:a_fresh_server_cannot_alias_a_stale_transcripts_handles`), plus
  the deck summary.
- `inspect_pptx` returns one page of records at an exact revision: `deck`,
  `slides`, `shapes` of one slide, `table`, `find`, `layouts`, `notes`,
  `unmappable` (the `retained_opaque` objects and why) and `render`,
  GlassSlides' own preview: each text object's measured fit with the faces
  it was measured with, and a PNG when `png_width` is given
  (`test:every_query_kind_reads_the_current_revision`). A `shapes` record
  carries an object's plain `text` without its formatting, a table's
  `row_count`, `column_count` and `has_merged_cells`, and a group's or
  chart's members as `member_count`; `table` pages one table's cells, a
  record each, by the `row` and `column` that `set_table_cell_text` takes,
  so a large table neither fills a page nor hides the objects after it
  (`test:a_large_table_never_hides_later_objects_and_reads_cell_by_cell`).
  A record still too large for one page comes back as a stub, with its
  place, `omitted: true`, its size and the remedy, and paging moves past it
  (`test:a_record_over_the_page_budget_is_left_out_and_paging_moves_past_it`).
  A search the core cut at `max_search_hits` reports `complete: false`
  (`test:a_capped_search_is_never_complete`). `next_cursor` is bound to the
  handle, revision and whole query; a number or a forged cursor refuses,
  and so does a `limit` outside 1 to `MAX_INSPECT_LIMIT`
  (`test:cursors_bind_handle_revision_and_query_and_numeric_offsets_refuse`).
- `apply_pptx_edits` takes a `SlidesToolTransaction`: the core transaction
  whose edits may also be `insert_image_from_asset`, which the host resolves
  within the core's per-picture limits, and within the agent's own
  `MAX_TRANSACTION_ASSET_BYTES` for the transaction, before any edit
  applies. This is a separate bound from the per-slide rendering budget:
  later slides load media after the small eager cache fills
  (`test:images_after_the_eager_cache_budget_render_from_the_retained_package`).
  A denied, missing, corrupt or non-PNG/JPEG picture commits
  nothing, and a denied one is never read
  (`test:denied_missing_corrupt_and_wrong_format_assets_commit_nothing`). The
  session applies it with byte-budget admission, so a refusal leaves the
  handle as it was
  (`test:metadata_and_result_budgets_leave_the_handle_unchanged`). The
  receipt leaves out its `before` and `after` slide snapshots and names
  `changed_slides` instead, so an edit to a dense slide fits the result
  budget (`test:an_edit_to_a_dense_slide_fits_the_default_result_budget`).
- `verify_pptx_edits` replays the last transaction on the handle's pinned
  pre-edit snapshot and requires the live bytes. It reports
  `rendered_verified: false`: nothing opens the deck in PowerPoint.
- `save_pptx` verifies, then publishes through the host under the
  format the package declares, and refuses a package that declares none
  (`test:save_names_the_declared_format_and_refuses_a_package_without_one`).
  Stale revisions, a changed source and a denied save write nothing
  (`test:stale_revisions_changed_sources_and_denied_publication_never_write`).
  A successful replay is reused only for the identical base revision,
  transaction and output revision. Authorization and source guards run on
  every save. An explicit verify before save is optional.

Replaying a run's traces through a fresh server with the same session id
and host inputs reproduces every result and output byte for byte
(`test:canonical_workflow_preserves_the_source_and_replays_every_versioned_trace`).
`glassslides-agent/tests/fixtures/slides_tool_traces` keeps recorded
workflows, one per operation family, that between them call every tool,
inspection kind and operation
(`test:the_recorded_traces_cover_every_tool_query_and_operation`). They
replay exactly through this crate
(`test:every_recorded_trace_replays_exactly_on_a_fresh_server`), through the
CLI's MCP host (`test:recorded_tool_traces_replay_exactly_through_the_root_host`),
and edit for edit through the CLI's `create`, `apply` and `verify`
(`test:the_cli_reproduces_every_recorded_edit_byte_for_byte`). GlassWork
replays a locked copy through its host adapter and runs every typed edit
(transaction) the retired `pptx_edit` can express through it, kept only
under test as an oracle, requiring the same bytes. `pptx_edit`'s exact
`replacements` mode, a run-preserving find and replace, has no canonical
operation, so nothing compares it. The
deflate backend is part of a saved deck's bytes, so glassslides-core builds
flate2 with zlib-rs, the backend GlassWork's build resolves, and both
lockfiles pin the same flate2 and zlib-rs versions; the replays fail when
either side's deflate output changes. `examples/record_tool_traces.rs`
regenerates the traces.
Native PowerPoint rendering is unverified. The GlassWork agent uses these
tools; they replaced `pptx_edit`.

### MCP

`McpSession::new(server).handle(message)` answers one JSON-RPC message and
returns `None` for a notification. It answers `initialize` with protocol
version `2025-06-18` and the `tools` capability, and refuses every method
but `ping` until the client has sent `initialize` and then
`notifications/initialized` (`-32002`). `tools/list` returns
`tool_catalog()`; `tools/call` runs the tool through the server, so a tool
refusal is a result with `isError: true` and the typed error in
`structuredContent.error`, recorded in the host's audit like any call.
Protocol misuse is a JSON-RPC error and reaches no tool: a malformed
message or id (`-32600`), an unknown method (`-32601`), a missing tool name
or non-object arguments (`-32602`)
(`test:mcp_lifecycle_and_tool_errors_are_protocol_messages`).

`glassslides mcp --root DIRECTORY` is the stdio transport, with a host that
confines every reference to the root after resolving symbolic links, and
checks again just before it publishes. An MCP session opens `report.pptx`,
edits, verifies and saves `report_v02.pptx` in the root
(`test:an_mcp_session_edits_a_deck_and_saves_the_next_version_inside_its_root`),
and refuses `..`, absolute and linked paths out of the root for sources and
destinations
(`test:an_mcp_session_refuses_paths_that_escape_its_root`,
`test:links_out_of_the_root_are_refused_for_sources_pictures_destinations_and_audit`).
Request lines are bounded at 2 MiB
(`test:request_lines_are_bounded_and_each_gets_one_response_line`). The
client in these tests is the test itself driving the real binary; no
third-party MCP client and no PowerPoint is involved.
