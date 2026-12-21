use super::*;

// ---------------------------------------------------------------------------
// Forms
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FormFieldKind {
    Text,
    Checkbox,
    RadioButton,
    ComboBox,
    ListBox,
    PushButton,
    Signature,
    Unknown,
}

impl FormFieldKind {
    fn from_pdfium(field_type: PdfFormFieldType) -> Self {
        match field_type {
            PdfFormFieldType::Text => Self::Text,
            PdfFormFieldType::Checkbox => Self::Checkbox,
            PdfFormFieldType::RadioButton => Self::RadioButton,
            PdfFormFieldType::ComboBox => Self::ComboBox,
            PdfFormFieldType::ListBox => Self::ListBox,
            PdfFormFieldType::PushButton => Self::PushButton,
            PdfFormFieldType::Signature => Self::Signature,
            PdfFormFieldType::Unknown => Self::Unknown,
        }
    }

    /// Whether [`PdfDocument::fill_form`] can set a widget of this kind. Text
    /// fields through the field API; checkboxes and radio buttons through
    /// pdfium's own click path (`PdfPage::form_field_click_at`, GlassWork's
    /// patch to pdfium-render), because the crate's `set_checked` writes `/V`
    /// and `/AS` as PDF strings where names are required and the box renders
    /// empty; single-select combo and list boxes through pdfium's own
    /// selection (`PdfPage::form_field_select_option_at`, the same patch
    /// family). A multi-select list box is reported with its rectangle, not
    /// filled: the focusing click would add the option under it.
    fn fillable(self, multiselect: bool) -> bool {
        match self {
            Self::Text | Self::Checkbox | Self::RadioButton => true,
            Self::ComboBox | Self::ListBox => !multiselect,
            Self::PushButton | Self::Signature | Self::Unknown => false,
        }
    }
}

/// One widget as PDFium sees it — not a regex over the file bytes, so
/// fields inside compressed object streams are found and every field
/// carries the page and rectangle a caller needs to act on it.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FormFieldInfo {
    pub name: String,
    pub kind: FormFieldKind,
    /// 1-based.
    pub page: u32,
    /// `[left, bottom, right, top]` in PDF points.
    pub rect: [f32; 4],
    pub value: Option<String>,
    pub fillable: bool,
    /// A text field's `/MaxLen` as its widget dictionary states it: the most
    /// characters it accepts. `None` for other kinds, and for a text field
    /// whose widget carries none (an inherited limit is not read).
    pub max_length: Option<u32>,
    /// A combo or list box's option labels in `/Opt` order: what a
    /// `{"choice": ...}` value names. Empty for other kinds. Such a box's
    /// `value` is its (first) selected option's label, an `/Opt` pair's
    /// display text rather than its export value, and `None` when no option
    /// reads selected, as for an editable combo's typed text.
    pub options: Vec<String>,
    /// Whether a combo or list box lets several options be selected at once
    /// (`/Ff` bit 22). `fill_form` refuses such a field.
    pub multiselect: bool,
    /// A radio widget's position in its group of widgets sharing one name,
    /// 0-based (PDFium's control index): what a `{"group_option": n}` value
    /// names. `None` for other kinds. The widgets' export values are not
    /// read (pdfium-render keeps that accessor private).
    pub index_in_group: Option<u32>,
    /// Printed page text next to the widget, found by position, not a
    /// declared label: right of a checkbox or radio button, above or else
    /// left of other fields; at most 120 characters. `None` when no printed
    /// text qualifies.
    pub nearby_text: Option<String>,
}

impl PdfDocument {
    /// Enumerate every form field.
    pub fn form_fields(&self) -> Result<Vec<FormFieldInfo>, PdfError> {
        let _pdfium_guard = backend::operation_guard();
        collect_fields(self.inner(), self.hooks().as_ref())
    }
}

fn collect_fields(
    document: &PdfiumDocument<'_>,
    hooks: &dyn PdfHooks,
) -> Result<Vec<FormFieldInfo>, PdfError> {
    let mut fields: Vec<FormFieldInfo> = Vec::new();
    for (index, page) in pdfium::each_page(document, hooks).enumerate() {
        let page = page?;
        let first = fields.len();
        let annotations = page.annotations();
        for annotation_index in 0..annotations.len() {
            let Ok(annotation) = annotations.get(annotation_index) else {
                continue;
            };
            let rect = widget_rect(&annotation);
            let Some(field) = annotation.as_form_field() else {
                continue;
            };
            let kind = FormFieldKind::from_pdfium(field.field_type());
            let max_length = match &field {
                PdfFormField::Text(text) => text.max_length(),
                _ => None,
            };
            let (choices, multiselect) = match &field {
                PdfFormField::ComboBox(combo) => (Some(combo.options()), combo.is_multiselect()),
                PdfFormField::ListBox(list) => (Some(list.options()), list.is_multiselect()),
                _ => (None, false),
            };
            let options = choices.map(choice_labels).unwrap_or_default();
            let index_in_group = match &field {
                PdfFormField::RadioButton(radio) => Some(radio.index_in_group()),
                _ => None,
            };
            let value = match field {
                PdfFormField::Text(text) => text.value(),
                PdfFormField::Checkbox(checkbox) => {
                    Some(checkbox.is_checked().unwrap_or(false).to_string())
                }
                PdfFormField::RadioButton(radio) => {
                    Some(radio.is_checked().unwrap_or(false).to_string())
                }
                // The selected option's label (pdfium-render's reading),
                // the name a `choice` uses; `/V` holds an `/Opt` pair's
                // export value.
                PdfFormField::ComboBox(combo) => combo.value(),
                PdfFormField::ListBox(list) => list.value(),
                _ => None,
            };
            fields.push(FormFieldInfo {
                name: field.name().unwrap_or_default(),
                kind,
                page: index as u32 + 1,
                rect,
                value,
                fillable: kind.fillable(multiselect),
                max_length,
                options,
                multiselect,
                index_in_group,
                nearby_text: None,
            });
        }
        // Labels need the page's text, loaded only for a page with widgets.
        if fields.len() > first {
            let spans = pdfium::page_text_spans(&page);
            let widgets: Vec<([f32; 4], FormFieldKind)> = fields[first..]
                .iter()
                .map(|field| (field.rect, field.kind))
                .collect();
            for field in &mut fields[first..] {
                field.nearby_text =
                    field_labels::nearby_text(field.rect, field.kind, &widgets, &spans);
            }
        }
    }
    Ok(fields)
}

/// An annotation's `[left, bottom, right, top]` in points; all zeros when
/// PDFium cannot read its bounds.
fn widget_rect(annotation: &PdfPageAnnotation<'_>) -> [f32; 4] {
    annotation
        .bounds()
        .map(|bounds| {
            [
                bounds.left().value,
                bounds.bottom().value,
                bounds.right().value,
                bounds.top().value,
            ]
        })
        .unwrap_or([0.0; 4])
}

/// The decoded content of `field`'s normal appearance stream in
/// `document`, as PDFium reads it (`FPDFAnnot_GetAP`): the widget named
/// `field.name` at `field.rect` on `field.page`. `None` when that widget
/// has none or is not there. Caller holds the PDFium guard.
fn normal_appearance(
    document: &PdfiumDocument<'_>,
    field: &FormFieldInfo,
) -> Result<Option<String>, PdfError> {
    let page = document
        .pages()
        .get(page_index(field.page, document.pages().len())?)
        .map_err(|error| {
            PdfError::backend(format!("Could not open page {}: {error}", field.page))
        })?;
    let annotations = page.annotations();
    for annotation_index in 0..annotations.len() {
        let Ok(annotation) = annotations.get(annotation_index) else {
            continue;
        };
        if widget_rect(&annotation) != field.rect {
            continue;
        }
        if let Some(widget) = annotation
            .as_form_field()
            .filter(|widget| widget.name().as_deref() == Some(field.name.as_str()))
        {
            return Ok(widget.appearance_mode_value(PdfAppearanceMode::Normal));
        }
    }
    Ok(None)
}

/// A combo or list box's option labels in `/Opt` order. An option without
/// a label reads as "".
fn choice_labels(options: &PdfFormFieldOptions<'_>) -> Vec<String> {
    options
        .iter()
        .map(|option| option.label().cloned().unwrap_or_default())
        .collect()
}

/// A value to write into a field: text for a text field, a boolean for a
/// checkbox or a lone radio button, `{"choice": label}` for a combo or list
/// box, `{"group_option": n}` for a radio group. Untagged: a string is
/// always `Text` and a boolean `Checked`; an object is told by its one key.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged, deny_unknown_fields)]
pub enum FieldValue {
    Checked(bool),
    Text(String),
    /// One of a single-select combo or list box's options, by its label
    /// exactly as `options` lists it.
    Choice {
        choice: String,
    },
    /// The radio widget whose `index_in_group` this is, among the widgets
    /// that share the field's name.
    GroupOption {
        group_option: u32,
    },
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FilledField {
    pub name: String,
    pub kind: FormFieldKind,
    pub page: u32,
    /// The value read back from the saved file's field dictionary. For a
    /// `group_option` fill, the group indices of the widgets that read
    /// checked, comma-separated (`None` when none does).
    pub read_back: Option<String>,
    /// For a `group_option` fill, the option asked for: this entry stands
    /// for the whole radio group, measured at that widget. `None` otherwise.
    pub group_option: Option<u32>,
    /// Whether `read_back` is what was asked for: the text (`""` when
    /// `read_back` is `None`), `true` or `false`, the option's label, or
    /// exactly the requested group option checked and no other.
    pub set_as_requested: bool,
    /// Whether PDFium's render of the saved page agrees with the request
    /// inside the widget's rectangle, against the source render: ink
    /// appeared where a value or tick was written, ink went where one was
    /// cleared or unticked, nothing appeared where the widget stays empty,
    /// and a changed value changed the ink (restating the current value
    /// passes). `None` when the rectangle was unusable. It catches the
    /// appearance-stream trap in PDFium, not another viewer's font fallback
    /// or XFA rendering, and does not prove that an appearance is persisted.
    /// Ink lost alone passes a changed value, because a new value can draw
    /// inside the old one ("8" to "3", "E" to "F"); so a new value PDFium
    /// draws as nothing (glyphs neither the field's font nor PDFium's
    /// fallback has) passes too, a known limit. A changed text value whose
    /// widget keeps the appearance stream it had is false, whatever ink
    /// changed inside the rectangle.
    pub visible_in_render: Option<bool>,
    /// The source widget's [`FormFieldInfo::nearby_text`]: printed page text
    /// next to it, found by position, not a declared label.
    pub nearby_text: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FillReport {
    pub source_revision: PdfRevision,
    pub output_revision: PdfRevision,
    pub filled: Vec<FilledField>,
    /// The source form's XFA, usage-rights and AppendOnly facts.
    pub form: PdfFormTraits,
    /// What the full rewrite did to those facts; empty for a plain AcroForm.
    /// Warnings, not refusals: the values were written and verified.
    pub warnings: Vec<String>,
    /// Stated every time, because it is the one thing a caller is most
    /// likely to assume the other way.
    pub note: &'static str,
}

impl PdfDocument {
    /// Set form field values, returning the new document and a report.
    ///
    /// Every requested name must exist and be fillable; an unknown or
    /// unfillable name fails the whole call, listing what is available,
    /// rather than filling the rest and leaving one blank.
    pub fn fill_form(
        &self,
        values: &BTreeMap<String, FieldValue>,
    ) -> Result<(PdfDocument, FillReport), PdfError> {
        if values.is_empty() {
            return Err(PdfError::invalid(
                "fill_form needs at least one field value",
            ));
        }
        // Before the process-wide guard: the byte scan needs no PDFium, and
        // every other PDF operation in the app waits while the guard is held.
        // A reader-backed source is still read whole under the guard first,
        // as every read of its reader is.
        let form = self.form_traits();
        let _pdfium_guard = backend::operation_guard();
        self.ensure_rewrite_allowed()?;
        self.ensure_permitted("fill_form", PdfWritePermission::FillForms)?;
        let source = self.inner();
        let hooks = self.hooks();
        let available = collect_fields(source, hooks.as_ref())?;
        if available.is_empty() {
            return Err(PdfError::invalid(
                "This PDF has no form fields (no AcroForm widgets). Use overlay to place text at \
                 coordinates from page_content instead.",
            ));
        }
        refuse_unfillable(values, &available)?;

        let mut scratch = self.scratch()?;
        apply_fill(&mut scratch, values, &available, hooks.as_ref())?;
        let output = save_as_document(&scratch, hooks, self.password())?;
        drop(scratch);
        let filled = measure_filled(source, &available, output.inner(), values, hooks.as_ref())?;
        let report = FillReport {
            source_revision: self.revision()?.clone(),
            output_revision: output.revision()?.clone(),
            filled,
            warnings: form.fill_warnings(),
            form,
            note: "Text values are stored in /V and PDFium regenerated the widget appearance \
                   where the form allows it; checkboxes and radios were toggled through \
                   pdfium's own click path, and combo and list box options selected through \
                   pdfium's own selection, which write proper names and appearances. \
                   set_as_requested compares each value read back from the saved file with the \
                   request. visible_in_render is measured with PDFium: the saved page was rendered and each \
                   field's rectangle compared against the source. It is false when the render \
                   does not agree with the request: no ink for a written value, or ink left \
                   after a clear or untick. Other viewers' font substitution and XFA behavior are not \
                   verified; the field's value and PDFium visibility are separate from cross-viewer fidelity.",
        };
        Ok((output, report))
    }
}

/// Every widget of a field `values` names, read back from `output`, with
/// whether its render with form data agrees with the request against
/// `source` ([`render_agrees`]). A `group_option` fill is one entry for its
/// whole radio group, measured at the requested widget.
///
/// Each widget is cropped from the SOURCE render first. Ink "gained" means
/// pixels got darker than they were there and "lost" that they got
/// lighter, so a widget's own border, which renders identically before and
/// after, can never be mistaken for the value written into or cleared from
/// it. A widget is paired with the source widget of the same name at the
/// same position among that name's widgets. Caller holds the PDFium guard.
fn measure_filled(
    source: &PdfiumDocument<'_>,
    source_fields: &[FormFieldInfo],
    output: &PdfiumDocument<'_>,
    values: &BTreeMap<String, FieldValue>,
    hooks: &dyn PdfHooks,
) -> Result<Vec<FilledField>, PdfError> {
    let after = collect_fields(output, hooks)?;
    let widgets = |fields: &[FormFieldInfo], name: &str| -> Vec<FormFieldInfo> {
        fields
            .iter()
            .filter(|field| field.name == name)
            .cloned()
            .collect()
    };
    let visible = |before: Option<&FormFieldInfo>,
                   now: &FormFieldInfo,
                   value: &FieldValue|
     -> Result<Option<bool>, PdfError> {
        let Some(before) = before else {
            return Ok(None);
        };
        if now.rect.iter().all(|value| *value == 0.0) {
            return Ok(None);
        }
        // A viewer may synthesize missing text appearances while rendering.
        // The saved file must carry one for portable visible nonempty text.
        if now.kind == FormFieldKind::Text
            && requests_ink(value)
            && normal_appearance(output, now)?.is_none()
        {
            return Ok(Some(false));
        }
        let value_before = before.value.as_deref();
        // A changed text value whose widget still carries the appearance it
        // had draws the old value, whatever ink changed inside its
        // rectangle: a widget over its centre that the same fill redrew
        // changes ink there (see `apply_fill`).
        if now.kind == FormFieldKind::Text && !restates(value_before, value) {
            let had = normal_appearance(source, before)?;
            if had.is_some() && had == normal_appearance(output, now)? {
                return Ok(Some(false));
            }
        }
        let was = rect_pixels(
            source,
            page_index(before.page, source.pages().len())?,
            before.rect,
            hooks,
        )?;
        let is = rect_pixels(
            output,
            page_index(now.page, output.pages().len())?,
            now.rect,
            hooks,
        )?;
        Ok(Some(render_agrees(
            shows_ink(before.kind, value_before),
            requests_ink(value),
            restates(value_before, value),
            ink_added(&was, &is),
            ink_added(&is, &was),
        )))
    };
    let mut filled = Vec::new();
    let mut groups_done = Vec::new();
    for field in after
        .iter()
        .filter(|field| values.contains_key(&field.name))
    {
        let value = &values[&field.name];
        let was = widgets(source_fields, &field.name);
        let is = widgets(&after, &field.name);
        if let FieldValue::GroupOption { group_option } = value {
            if groups_done.contains(&&field.name) {
                continue;
            }
            groups_done.push(&field.name);
            let checked: Vec<u32> = is
                .iter()
                .filter(|widget| widget.value.as_deref() == Some("true"))
                .filter_map(|widget| widget.index_in_group)
                .collect();
            let chosen = is
                .iter()
                .find(|widget| widget.index_in_group == Some(*group_option))
                .unwrap_or(field);
            let chosen_before = was
                .iter()
                .find(|widget| widget.index_in_group == Some(*group_option));
            filled.push(FilledField {
                name: field.name.clone(),
                kind: field.kind,
                page: chosen.page,
                read_back: (!checked.is_empty()).then(|| {
                    checked
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                }),
                group_option: Some(*group_option),
                set_as_requested: checked == [*group_option],
                visible_in_render: visible(chosen_before, chosen, value)?,
                nearby_text: chosen_before.and_then(|widget| widget.nearby_text.clone()),
            });
            continue;
        }
        let ordinal = is
            .iter()
            .position(|widget| widget.page == field.page && widget.rect == field.rect)
            .unwrap_or(0);
        let set_as_requested = match value {
            // pdfium-render reads an empty text value as `None`, so a
            // cleared field compares as "".
            FieldValue::Text(text) => field.value.as_deref().unwrap_or("") == text,
            FieldValue::Checked(checked) => field.value == Some(checked.to_string()),
            FieldValue::Choice { choice } => field.value.as_deref() == Some(choice.as_str()),
            FieldValue::GroupOption { .. } => false,
        };
        filled.push(FilledField {
            name: field.name.clone(),
            kind: field.kind,
            page: field.page,
            read_back: field.value.clone(),
            group_option: None,
            set_as_requested,
            visible_in_render: visible(was.get(ordinal), field, value)?,
            nearby_text: was
                .get(ordinal)
                .and_then(|widget| widget.nearby_text.clone()),
        });
    }
    Ok(filled)
}

/// Whether a widget holding `value` draws something: a checkbox or radio
/// button when ticked, any other kind when its value is not empty.
fn shows_ink(kind: FormFieldKind, value: Option<&str>) -> bool {
    match kind {
        FormFieldKind::Checkbox | FormFieldKind::RadioButton => value == Some("true"),
        _ => value.is_some_and(|value| !value.is_empty()),
    }
}

/// Whether the request asks the widget to draw something.
fn requests_ink(value: &FieldValue) -> bool {
    match value {
        FieldValue::Text(text) => !text.is_empty(),
        FieldValue::Checked(checked) => *checked,
        FieldValue::Choice { choice } => !choice.is_empty(),
        FieldValue::GroupOption { .. } => true,
    }
}

/// Whether the request asks for the value the source widget already holds
/// (`before`, as [`collect_fields`] reads it).
fn restates(before: Option<&str>, value: &FieldValue) -> bool {
    match value {
        FieldValue::Text(text) => before.unwrap_or("") == text,
        FieldValue::Checked(checked) => before == Some(if *checked { "true" } else { "false" }),
        FieldValue::Choice { choice } => before == Some(choice.as_str()),
        FieldValue::GroupOption { .. } => before == Some("true"),
    }
}

/// Whether a widget's render agrees with a request, from whether it drew
/// something before (`had`), whether the request asks it to (`wants`),
/// whether the request restates its value (`same`), and whether ink was
/// `gained` or `lost` inside it. A write must add ink, a clear or untick
/// remove it, an empty widget stay empty, and a changed value change the
/// ink; a restate may leave the render as it was.
fn render_agrees(had: bool, wants: bool, same: bool, gained: bool, lost: bool) -> bool {
    match (had, wants) {
        (false, true) => gained,
        (true, false) => lost,
        (false, false) => !gained,
        (true, true) => same || gained || lost,
    }
}

impl PdfDocument {
    /// `fill_form`'s checks on `output`, a document that claims to be this
    /// one with `values` filled: `report` (what `fill_form` returned for the
    /// same values) with every named widget read back and its ink measured
    /// in `output` instead, against this document's render.
    pub(crate) fn recheck_fill(
        &self,
        values: &BTreeMap<String, FieldValue>,
        report: &FillReport,
        output: &PdfDocument,
    ) -> Result<FillReport, PdfError> {
        let _pdfium_guard = backend::operation_guard();
        let hooks = self.hooks().as_ref();
        let source_fields = collect_fields(self.inner(), hooks)?;
        let filled = measure_filled(self.inner(), &source_fields, output.inner(), values, hooks)?;
        Ok(FillReport {
            output_revision: output.revision()?.clone(),
            filled,
            ..report.clone()
        })
    }
}

fn refuse_unfillable(
    values: &BTreeMap<String, FieldValue>,
    available: &[FormFieldInfo],
) -> Result<(), PdfError> {
    // Each problem is either the request's fault (a name that does not
    // exist, a value of the wrong type or length, an option the field does
    // not have) or a field GlassPDF cannot set. The refusal is
    // `InvalidRequest` when any problem is the request's, so a caller fixes
    // its request before being told what cannot be done.
    let mut problems = Vec::new();
    let mut request_at_fault = false;
    let quoted = |items: &[String]| {
        items
            .iter()
            .map(|item| format!("{item:?}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    for (name, value) in values {
        let widgets: Vec<&FormFieldInfo> = available
            .iter()
            .filter(|field| &field.name == name)
            .collect();
        let Some(&field) = widgets.first() else {
            request_at_fault = true;
            problems.push(format!("no field named {name:?}"));
            continue;
        };
        let radio_group = widgets.len() > 1
            && widgets
                .iter()
                .all(|widget| widget.kind == FormFieldKind::RadioButton);
        let group_options = || {
            widgets
                .iter()
                .map(|widget| {
                    let [left, bottom, right, top] = widget.rect;
                    format!(
                        "{} (page {}, [{left:.1}, {bottom:.1}, {right:.1}, {top:.1}])",
                        widget.index_in_group.unwrap_or_default(),
                        widget.page
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        if !field.fillable {
            let [left, bottom, right, top] = field.rect;
            let why = if field.multiselect {
                "a multi-select box: selecting one option would add to the selection"
            } else {
                "no setter for that kind"
            };
            problems.push(format!(
                "field {name:?} is a {:?} on page {}, which fill_form cannot set ({why}); draw \
                 the choice with overlay inside [{left:.1}, {bottom:.1}, {right:.1}, {top:.1}]",
                field.kind, field.page
            ));
            continue;
        }
        match (field.kind, value) {
            (FormFieldKind::RadioButton, FieldValue::GroupOption { group_option }) => {
                if !widgets
                    .iter()
                    .any(|widget| widget.index_in_group == Some(*group_option))
                {
                    request_at_fault = true;
                    problems.push(format!(
                        "radio group {name:?} has no option {group_option}; its options are {}",
                        group_options()
                    ));
                }
            }
            (_, FieldValue::GroupOption { .. }) => {
                request_at_fault = true;
                problems.push(format!(
                    "field {name:?} is a {:?}; group_option addresses a radio group",
                    field.kind
                ));
            }
            _ if radio_group => {
                request_at_fault = true;
                problems.push(format!(
                    "{name:?} is a radio group of {} widgets; give it {{\"group_option\": n}} \
                     naming one of its options: {}",
                    widgets.len(),
                    group_options()
                ));
            }
            _ if widgets.len() > 1 => problems.push(format!(
                "{name:?} belongs to {} widgets that are not one radio group; fill_form \
                 addresses one widget per name — use overlay on the widget's rect",
                widgets.len()
            )),
            (FormFieldKind::Text, FieldValue::Checked(_) | FieldValue::Choice { .. }) => {
                request_at_fault = true;
                problems.push(format!("field {name:?} is a text field; give it a string"))
            }
            (FormFieldKind::Text, FieldValue::Text(text))
                if field
                    .max_length
                    .is_some_and(|max| text.chars().count() > max as usize) =>
            {
                request_at_fault = true;
                problems.push(format!(
                    "the value for {name:?} ({} characters) {MAX_LENGTH_REFUSAL} of {}; \
                     shorten it (comb fields such as SSN or EIN boxes are split across \
                     several fields)",
                    text.chars().count(),
                    field.max_length.unwrap_or_default()
                ))
            }
            (
                FormFieldKind::Checkbox | FormFieldKind::RadioButton,
                FieldValue::Text(_) | FieldValue::Choice { .. },
            ) => {
                request_at_fault = true;
                problems.push(format!(
                    "field {name:?} is a {:?}; give it true or false",
                    field.kind
                ))
            }
            (FormFieldKind::RadioButton, FieldValue::Checked(false)) => problems.push(format!(
                "field {name:?} is a radio button and cannot be turned off directly; \
                 check another option in its group"
            )),
            (FormFieldKind::ComboBox | FormFieldKind::ListBox, FieldValue::Choice { choice })
                if !field.options.contains(choice) =>
            {
                request_at_fault = true;
                problems.push(format!(
                    "{:?} {name:?} has no option {choice:?} (fill_form selects one of the \
                     listed options exactly and types no free text); its options are {}",
                    field.kind,
                    quoted(&field.options)
                ))
            }
            (
                FormFieldKind::ComboBox | FormFieldKind::ListBox,
                FieldValue::Text(_) | FieldValue::Checked(_),
            ) => {
                request_at_fault = true;
                problems.push(format!(
                    "field {name:?} is a {:?}; give it {{\"choice\": one of {}}}",
                    field.kind,
                    quoted(&field.options)
                ))
            }
            _ => {}
        }
    }
    if problems.is_empty() {
        return Ok(());
    }
    let kind = if request_at_fault {
        PdfErrorKind::InvalidRequest
    } else {
        PdfErrorKind::Unsupported
    };
    let names = available
        .iter()
        .map(|field| format!("{:?} ({:?}, page {})", field.name, field.kind, field.page))
        .collect::<Vec<_>>()
        .join(", ");
    Err(PdfError::new(
        kind,
        format!(
            "fill_form refused: {}. Available fields: {names}.",
            problems.join("; ")
        ),
    ))
}

fn apply_fill(
    scratch: &mut PdfiumDocument<'static>,
    values: &BTreeMap<String, FieldValue>,
    available: &[FormFieldInfo],
    hooks: &dyn PdfHooks,
) -> Result<(), PdfError> {
    let page_count = scratch.pages().len();
    let now = chrono::DateTime::<chrono::Utc>::from(hooks.now());
    for page in pdfium::each_page(scratch, hooks) {
        let page = page.map_err(|error| error.context("Could not fill the form"))?;
        let annotations = page.annotations();
        for annotation_index in 0..annotations.len() {
            let Ok(mut annotation) = annotations.get(annotation_index) else {
                continue;
            };
            let Some(field) = annotation.as_form_field_mut() else {
                continue;
            };
            let Some(name) = field.name() else {
                continue;
            };
            let Some(value) = values.get(&name) else {
                continue;
            };
            if let (PdfFormField::Text(text), FieldValue::Text(value)) = (field, value) {
                text.set_value(value).map_err(|error| {
                    PdfError::backend(format!("Could not set field {name:?}: {error}"))
                })?;
                // pdfium-render stamped the widget's /M with the system
                // clock; restamp it with the host's.
                annotation.set_modification_date(now).map_err(|error| {
                    PdfError::backend(format!("Could not date field {name:?}: {error}"))
                })?;
            }
        }
    }

    let centre = |[left, bottom, right, top]: [f32; 4]| {
        (
            PdfPoints::new((left + right) / 2.0),
            PdfPoints::new((bottom + top) / 2.0),
        )
    };
    let open_page = |page: u32| {
        scratch
            .pages()
            .get(page_index(page, page_count)?)
            .map_err(|error| PdfError::backend(format!("Could not open page {page}: {error}")))
    };

    // A changed text value set above changed /V only. A widget that already
    // carries an appearance (an earlier click's page view gave one to every
    // text widget on its page) would keep drawing the old value: drop it and
    // have pdfium regenerate it from /V. Missing text appearances must also
    // be persisted: QuickLook and other readers need not synthesize them.
    // Restated values with an existing appearance and zero rectangles are
    // left alone. The fork acts only when the widget at the centre
    // is this field, so a widget covering that point keeps its appearance
    // and this one keeps its stale one, which `measure_filled` reports as
    // not visible even when the covering widget's own redraw (a value the
    // same fill changed) changes ink inside this one's rectangle.
    for field in available {
        let Some(value @ FieldValue::Text(_)) = values.get(&field.name) else {
            continue;
        };
        if field.kind != FormFieldKind::Text
            || (restates(field.value.as_deref(), value)
                && normal_appearance(scratch, field)?.is_some())
            || field.rect.iter().all(|edge| *edge == 0.0)
        {
            continue;
        }
        let (x, y) = centre(field.rect);
        open_page(field.page)?
            .form_field_regenerate_appearance_at(x, y, &field.name)
            .map_err(|error| {
                PdfError::backend(format!("Could not redraw field {:?}: {error}", field.name))
            })?;
    }

    // Checkboxes and radios: click the widget's centre through pdfium's
    // form-fill environment, once, only when the current state differs
    // from the requested one. A click toggles, so a second click would
    // undo the first. A group option clicks only its own widget, when it is
    // not already on; pdfium turns the group's other widgets off. A choice
    // selects its option through pdfium's own selection on the one widget.
    for field in available {
        let Some(value) = values.get(&field.name) else {
            continue;
        };
        let current = field.value.as_deref() == Some("true");
        let click = match (field.kind, value) {
            (
                FormFieldKind::Checkbox | FormFieldKind::RadioButton,
                FieldValue::Checked(desired),
            ) => current != *desired,
            (FormFieldKind::RadioButton, FieldValue::GroupOption { group_option }) => {
                field.index_in_group == Some(*group_option) && !current
            }
            (FormFieldKind::ComboBox | FormFieldKind::ListBox, FieldValue::Choice { choice }) => {
                let option = field
                    .options
                    .iter()
                    .position(|label| label == choice)
                    .ok_or_else(|| {
                        PdfError::invalid(format!("{:?} has no option {choice:?}", field.name))
                    })?;
                let (x, y) = centre(field.rect);
                let selected = open_page(field.page)?
                    .form_field_select_option_at(x, y, option as i32)
                    .map_err(|error| {
                        PdfError::backend(format!(
                            "Could not select {choice:?} in {:?}: {error}",
                            field.name
                        ))
                    })?;
                if !selected {
                    return Err(PdfError::backend(format!(
                        "field {:?} took no selection at the centre of {:?}; the form-fill \
                         environment reported no single-select choice field there",
                        field.name, field.rect
                    )));
                }
                false
            }
            _ => false,
        };
        if !click {
            continue;
        }
        let (x, y) = centre(field.rect);
        let clicked = open_page(field.page)?
            .form_field_click_at(x, y)
            .map_err(|error| {
                PdfError::backend(format!("Could not click field {:?}: {error}", field.name))
            })?;
        if !clicked {
            return Err(PdfError::backend(format!(
                "field {:?} did not receive the click at the centre of {:?}; the form-fill \
                 environment reported no widget there",
                field.name, field.rect
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{acroform_fixture, flat_fixture, pdfium_or_skip, refusal_or_skip};
    use super::*;
    // File shims over the core; a host's own adapter is tested in the host.
    use crate::test_support::files::{fill_form, form_fields};

    #[test]
    fn form_fields_sees_widgets_with_pages_and_rects_and_flat_pdfs_have_none() {
        let dir = tempfile::tempdir().unwrap();
        let flat = flat_fixture(dir.path());
        let Some(fields) = pdfium_or_skip(form_fields(&flat), "form_fields") else {
            return;
        };
        assert!(fields.is_empty());
        let form = acroform_fixture(dir.path(), true);
        let fields = form_fields(&form).unwrap();
        assert_eq!(fields.len(), 3, "{fields:?}");
        let name = fields
            .iter()
            .find(|field| field.name == "name")
            .expect("text field");
        assert_eq!(name.kind, FormFieldKind::Text);
        assert_eq!(name.page, 1);
        assert!(name.fillable);
        assert!(
            (name.rect[0] - 150.0).abs() < 0.5 && (name.rect[3] - 715.0).abs() < 0.5,
            "{:?}",
            name.rect
        );
        let agree = fields
            .iter()
            .find(|field| field.name == "agree")
            .expect("checkbox");
        assert_eq!(agree.kind, FormFieldKind::Checkbox);
        assert_eq!(agree.value.as_deref(), Some("false"));
        assert!(agree.fillable, "checkboxes fill through the click path");
        let kind = fields
            .iter()
            .find(|field| field.name == "kind")
            .expect("combo");
        assert_eq!(kind.kind, FormFieldKind::ComboBox);
        assert!(kind.fillable, "single-select combo boxes fill by choice");
        assert_eq!(kind.options, ["Long", "Short"]);
        assert_eq!(kind.value.as_deref(), Some("Long"));
        assert!(!kind.multiselect);
        assert_eq!((name.index_in_group, agree.index_in_group), (None, None));
        assert!(name.options.is_empty() && agree.options.is_empty());
    }

    #[test]
    fn fill_form_writes_a_text_value_that_is_visible_on_the_saved_page() {
        let dir = tempfile::tempdir().unwrap();
        let source = acroform_fixture(dir.path(), true);
        let output = dir.path().join("filled.pdf");
        let before = std::fs::read(&source).unwrap();
        let mut values = BTreeMap::new();
        values.insert(
            "name".to_string(),
            FieldValue::Text("Jonathan Cornish".to_string()),
        );
        let Some(report) = pdfium_or_skip(fill_form(&source, &output, &values), "fill_form") else {
            return;
        };
        assert_eq!(std::fs::read(&source).unwrap(), before);
        assert_eq!(report.report.filled.len(), 1, "{report:?}");
        let name = &report.report.filled[0];
        assert_eq!(name.read_back.as_deref(), Some("Jonathan Cornish"));
        // The trap this guards: /V set but nothing drawn. Measured, not assumed.
        assert_eq!(name.visible_in_render, Some(true), "{report:?}");
    }

    /// Clearing a text field: PDFium reads the empty value back as no
    /// value, and the receipt still counts it as set as requested.
    #[test]
    fn clearing_a_text_field_reads_back_as_set() {
        let Some(source) = crate::corpus::open_fixture("filled-form.pdf") else {
            return;
        };
        let before = source.form_fields().unwrap();
        assert!(before[0]
            .value
            .as_deref()
            .is_some_and(|value| !value.is_empty()));
        let (output, report) = source
            .fill_form(&one("Name", FieldValue::Text(String::new())))
            .unwrap();
        let name = &report.filled[0];
        assert_eq!(name.read_back, None, "{report:?}");
        assert!(name.set_as_requested, "{report:?}");
        assert_eq!(output.form_fields().unwrap()[0].value, None);
    }

    #[test]
    fn fill_form_is_honest_when_the_form_does_not_ask_for_regenerated_appearances() {
        // Real forms often lack NeedAppearances. Whatever PDFium does then,
        // the report must carry a computed answer, and an unchanged source.
        let dir = tempfile::tempdir().unwrap();
        let source = acroform_fixture(dir.path(), false);
        let output = dir.path().join("filled.pdf");
        let mut values = BTreeMap::new();
        values.insert(
            "name".to_string(),
            FieldValue::Text("Jonathan Cornish".to_string()),
        );
        let Some(report) = pdfium_or_skip(fill_form(&source, &output, &values), "fill_form") else {
            return;
        };
        assert_eq!(
            report.report.filled[0].read_back.as_deref(),
            Some("Jonathan Cornish")
        );
        assert!(
            report.report.filled[0].visible_in_render.is_some(),
            "{report:?}"
        );
        eprintln!(
            "NeedAppearances=false → visible_in_render = {:?}",
            report.report.filled[0].visible_in_render
        );
    }

    #[test]
    fn fill_form_ticks_a_checkbox_through_pdfiums_click_path_and_it_renders() {
        let dir = tempfile::tempdir().unwrap();
        let source = acroform_fixture(dir.path(), true);
        let output = dir.path().join("ticked.pdf");
        let mut values = BTreeMap::new();
        values.insert("agree".to_string(), FieldValue::Checked(true));
        let Some(report) = pdfium_or_skip(fill_form(&source, &output, &values), "fill_form") else {
            return;
        };
        let agree = &report.report.filled[0];
        assert_eq!(agree.read_back.as_deref(), Some("true"), "{report:?}");
        // The whole point of the vendored patch: the tick is drawn.
        assert_eq!(agree.visible_in_render, Some(true), "{report:?}");
        // And /V, /AS are names now, so a name-strict reader agrees.
        let text = String::from_utf8_lossy(&std::fs::read(&output).unwrap()).into_owned();
        assert!(
            !text.contains("(/Yes)"),
            "state must be a name, not the string (/Yes)"
        );
        // Ticking an already-ticked box is a no-op, not a toggle back off.
        let again = dir.path().join("ticked-again.pdf");
        let report = fill_form(&output, &again, &values).unwrap();
        assert_eq!(report.report.filled[0].read_back.as_deref(), Some("true"));
        // And it can be cleared.
        let mut off = BTreeMap::new();
        off.insert("agree".to_string(), FieldValue::Checked(false));
        let cleared = fill_form(&output, &dir.path().join("cleared.pdf"), &off).unwrap();
        assert_eq!(
            cleared.report.filled[0].read_back.as_deref(),
            Some("false"),
            "{cleared:?}"
        );
    }

    /// The render must agree with the request, not only gain ink: an untick
    /// or clear loses ink, a restate may leave the render as it was, and a
    /// change that leaves the render unchanged (a stale appearance) fails.
    #[test]
    fn render_agrees_judges_each_kind_of_change() {
        // (had, wants, same, gained, lost) -> agrees
        for (case, expected) in [
            ((false, true, false, true, false), true),
            ((false, true, false, false, false), false),
            ((true, false, false, false, true), true),
            // An untick that leaves the tick drawn still fails.
            ((true, false, false, false, false), false),
            ((false, false, true, false, false), true),
            ((false, false, true, true, false), false),
            ((true, true, true, false, false), true),
            // A changed value with an unchanged render: a stale appearance.
            ((true, true, false, false, false), false),
            ((true, true, false, true, true), true),
            // A changed value that only loses ink: "8" to "3" draws inside
            // the 8 (measured on the vendored PDFium, Helvetica 10).
            ((true, true, false, false, true), true),
        ] {
            let (had, wants, same, gained, lost) = case;
            assert_eq!(
                render_agrees(had, wants, same, gained, lost),
                expected,
                "{case:?}"
            );
        }
    }

    /// A filled form can be unticked, cleared and restated in a verified
    /// transaction, and a fill that asks for what is already there passes.
    #[test]
    fn a_transaction_can_untick_clear_and_restate_a_filled_form() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = std::fs::read(acroform_fixture(dir.path(), true)).unwrap();
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let apply = |document: &PdfDocument, name: Option<&str>, agree: bool| {
            let mut fields = one("agree", FieldValue::Checked(agree));
            if let Some(name) = name {
                fields.insert("name".to_string(), FieldValue::Text(name.to_string()));
            }
            let (output, receipt) = document
                .apply(&crate::PdfTransaction {
                    base_revision: None,
                    actor: None,
                    edits: vec![crate::PdfOperation::FillForm { fields }],
                })
                .unwrap();
            let summary = &receipt.verification;
            assert!(summary.passed, "{name:?} {agree}: {summary:#?}");
            assert!(summary.fields_not_visible.is_empty(), "{summary:#?}");
            output
        };
        let filled = apply(&source, Some("A"), true);
        apply(&filled, Some(""), false);
        apply(&filled, Some("A"), true);
        apply(&source, None, false);
    }

    /// The live W-9 sequence: a checkbox click persists an appearance for
    /// every text widget on the page (here without NeedAppearances), so a
    /// later text fill must replace that stale appearance, not only `/V`.
    #[test]
    fn a_text_refill_after_a_checkbox_fill_redraws_the_new_value() {
        let dir = tempfile::tempdir().unwrap();
        let source = acroform_fixture(dir.path(), false);
        let first = dir.path().join("first.pdf");
        let mut values = one("agree", FieldValue::Checked(true));
        values.insert("name".to_string(), FieldValue::Text("First".to_string()));
        let Some(report) = pdfium_or_skip(fill_form(&source, &first, &values), "fill_form") else {
            return;
        };
        assert!(
            report
                .report
                .filled
                .iter()
                .all(|field| field.visible_in_render == Some(true)),
            "{report:?}"
        );
        let second = dir.path().join("second.pdf");
        let refill = one("name", FieldValue::Text("Second value".to_string()));
        let report = fill_form(&first, &second, &refill).unwrap();
        let name = &report.report.filled[0];
        assert_eq!(name.read_back.as_deref(), Some("Second value"));
        assert_eq!(name.visible_in_render, Some(true), "{report:?}");
        // An appearance was regenerated, not only dropped. PDFium's streams
        // are compressed, so the bytes cannot be grepped for the value.
        let saved = PdfDocument::open(std::fs::read(&second).unwrap()).unwrap();
        let widget = saved
            .annotations()
            .unwrap()
            .into_iter()
            .find(|annotation| annotation.rect[0] == 150.0 && annotation.rect[3] == 715.0)
            .expect("the name widget");
        assert!(widget.has_appearance, "{widget:?}");
    }

    /// A one-page form under no NeedAppearances whose widgets are
    /// `widgets` (dictionary bodies without `/Type`, `/Subtype`, `/P`,
    /// numbered from object 4 in `/Annots` order) and whose further
    /// objects are `extra`, numbered after them; object 3 is the page and
    /// the `/Helv` font comes last.
    fn widget_page(widgets: &[&str], extra: &[String]) -> Vec<u8> {
        let first_extra = 4 + widgets.len();
        let font = first_extra + extra.len();
        let refs = (4..first_extra)
            .map(|number| format!("{number} 0 R"))
            .collect::<Vec<_>>()
            .join(" ");
        let mut objects = vec![
            format!(
                "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [{refs}] \
                 /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv {font} 0 R >> >> >> >>"
            ),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [{refs}] >>"),
        ];
        objects.extend(
            widgets
                .iter()
                .map(|body| format!("<< /Type /Annot /Subtype /Widget /P 3 0 R {body} >>")),
        );
        objects.extend(extra.iter().cloned());
        objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());
        crate::testing::assemble_pdf(&objects)
    }

    /// An appearance stream `bbox` wide drawing `content`, with the form's
    /// font as `/Helv` (the last object of a [`widget_page`] with
    /// `font` its number).
    fn appearance(bbox: &str, font: usize, content: &str) -> String {
        super::super::tests::stream_with(
            &format!(
                "<< /Type /XObject /Subtype /Form /BBox [{bbox}] \
                 /Resources << /Font << /Helv {font} 0 R >> >>"
            ),
            content,
        )
    }

    /// The saved widgets of `output`, reopened from its bytes so
    /// `has_appearance` reads the file, not an appearance PDFium generated
    /// in memory while measuring the fill.
    fn saved_widgets(output: &PdfDocument) -> Vec<crate::AnnotationInfo> {
        PdfDocument::open(output.bytes().unwrap().into_owned())
            .unwrap()
            .annotations()
            .unwrap()
    }

    #[test]
    fn filling_an_ap_less_text_widget_persists_its_normal_appearance() {
        let bytes = widget_page(
            &["/FT /Tx /T (Name) /Rect [50 650 300 680] /F 4 /DA (/Helv 12 Tf 0 g)"],
            &[],
        );
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let (saved, _) = source
            .fill_form(&one("Name", FieldValue::Text("Ada Lovelace".into())))
            .unwrap();
        let widgets = saved_widgets(&saved);
        assert!(
            widgets[0].has_appearance,
            "Saved form must carry an appearance, not rely on its reader to synthesize one: {:?}",
            widgets[0]
        );
        assert_eq!(
            saved.form_fields().unwrap()[0].value.as_deref(),
            Some("Ada Lovelace")
        );
    }

    /// A checkbox later in `/Annots` covers the text field's centre. The
    /// redraw must not act on the checkbox: it keeps its own appearance,
    /// and the text field, whose stale appearance still draws "Old", is
    /// reported not visible instead of passing on the checkbox's lost ink.
    #[test]
    fn a_text_redraw_leaves_a_widget_over_its_centre_alone() {
        let bytes = widget_page(
            &[
                "/FT /Tx /T (name) /V (Old) /Rect [150 690 400 715] /F 4 \
                 /DA (/Helv 10 Tf 0 g) /AP << /N 6 0 R >>",
                "/FT /Btn /T (flag) /V /Off /AS /Off /Rect [270 697 280 707] /F 4 \
                 /AP << /N << /Yes 7 0 R /Off 8 0 R >> >>",
            ],
            &[
                appearance("0 0 250 25", 9, "BT /Helv 10 Tf 2 8 Td (Old) Tj ET"),
                appearance("0 0 10 10", 9, "0 g 2 2 6 6 re f"),
                appearance("0 0 10 10", 9, "0 0 1 rg 0 0 10 10 re f"),
            ],
        );
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let (output, report) = source
            .fill_form(&one("name", FieldValue::Text("New value".to_string())))
            .unwrap();
        let flag = &saved_widgets(&output)[1];
        assert!(flag.has_appearance, "the checkbox lost its /AP: {flag:?}");
        let name = &report.filled[0];
        assert!(name.set_as_requested, "{report:?}");
        assert_eq!(name.visible_in_render, Some(false), "{report:?}");
    }

    const OLD: &str = "BT /Helv 10 Tf 2 8 Td (Old) Tj ET";

    /// The covering widget is a text field the same fill changes: its own
    /// redraw changes ink inside the covered field's rectangle, which must
    /// not pass the covered field, whose stale appearance still draws "Old".
    #[test]
    fn a_covered_text_field_fails_when_the_widget_over_it_is_filled_too() {
        let bytes = widget_page(
            &[
                "/FT /Tx /T (name) /V (Old) /Rect [150 690 400 715] /F 4 \
                 /DA (/Helv 10 Tf 0 g) /AP << /N 6 0 R >>",
                "/FT /Tx /T (initials) /V (AB) /Rect [260 694 300 711] /F 4 \
                 /DA (/Helv 10 Tf 0 g) /AP << /N 7 0 R >>",
            ],
            &[
                appearance("0 0 250 25", 8, OLD),
                appearance("0 0 40 17", 8, "BT /Helv 10 Tf 2 5 Td (AB) Tj ET"),
            ],
        );
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let mut fields = one("name", FieldValue::Text("New value".to_string()));
        fields.insert("initials".to_string(), FieldValue::Text("XY".to_string()));
        let (output, receipt) = source
            .apply(&crate::PdfTransaction {
                base_revision: None,
                actor: None,
                edits: vec![crate::PdfOperation::FillForm { fields }],
            })
            .unwrap();
        assert!(
            inflated_streams(&output.bytes().unwrap())
                .iter()
                .any(|content| content == OLD.as_bytes()),
            "the covered field's appearance was redrawn"
        );
        let verification = &receipt.verification;
        assert_eq!(verification.fields_not_visible, ["name"], "{receipt:#?}");
        assert!(verification.fields_unverified.is_empty(), "{receipt:#?}");
        assert!(!verification.passed, "{receipt:#?}");
    }

    /// A text field whose rectangle reads all zeros has no centre to redraw
    /// at: (0, 0) would hit any later zero-rect widget, here a signature
    /// field, and strip its appearance.
    #[test]
    fn a_zero_rect_text_fill_leaves_a_zero_rect_signature_alone() {
        let bytes = widget_page(
            &[
                "/FT /Tx /T (name) /V (Old) /Rect [0 0 0 0] /F 2 \
                 /DA (/Helv 10 Tf 0 g) /AP << /N 6 0 R >>",
                "/FT /Sig /T (sig) /Rect [0 0 0 0] /F 4 /AP << /N 7 0 R >>",
            ],
            &[
                appearance("0 0 250 25", 8, "BT /Helv 10 Tf 2 8 Td (Old) Tj ET"),
                appearance("0 0 10 10", 8, "0 g 0 0 10 10 re f"),
            ],
        );
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        assert!(saved_widgets(&source)[1].has_appearance);
        let (output, report) = source
            .fill_form(&one("name", FieldValue::Text("New".to_string())))
            .unwrap();
        let sig = &saved_widgets(&output)[1];
        assert!(sig.has_appearance, "the signature lost its /AP: {sig:?}");
        assert_eq!(report.filled[0].visible_in_render, None, "{report:?}");
    }

    /// The zero-rect text field is itself the topmost widget at (0, 0), so
    /// the fork's name check would let a redraw there act on it: the skip
    /// alone keeps its appearance, unverified rather than regenerated
    /// unseen.
    #[test]
    fn a_zero_rect_text_fill_keeps_its_own_appearance() {
        let bytes = widget_page(
            &[
                "/FT /Sig /T (sig) /Rect [0 0 0 0] /F 4 /AP << /N 7 0 R >>",
                "/FT /Tx /T (name) /V (Old) /Rect [0 0 0 0] /F 2 \
                 /DA (/Helv 10 Tf 0 g) /AP << /N 6 0 R >>",
            ],
            &[
                appearance("0 0 250 25", 8, OLD),
                appearance("0 0 10 10", 8, "0 g 0 0 10 10 re f"),
            ],
        );
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let (output, report) = source
            .fill_form(&one("name", FieldValue::Text("New".to_string())))
            .unwrap();
        let saved = PdfDocument::open(output.bytes().unwrap().into_owned()).unwrap();
        let fields = saved.form_fields().unwrap();
        let name = fields.iter().find(|field| field.name == "name").unwrap();
        assert_eq!(name.value.as_deref(), Some("New"), "{name:?}");
        let appearance = {
            let _pdfium_guard = backend::operation_guard();
            normal_appearance(saved.inner(), name).unwrap()
        };
        assert!(
            appearance
                .as_deref()
                .is_some_and(|content| content.contains("(Old) Tj")),
            "the zero-rect field's appearance was redrawn: {appearance:?}"
        );
        assert_eq!(report.filled[0].visible_in_render, None, "{report:?}");
    }

    /// The decoded content of every Flate stream in `bytes`: PDFium's save
    /// compresses the streams a hand-built source left plain.
    fn inflated_streams(bytes: &[u8]) -> Vec<Vec<u8>> {
        use std::io::Read;
        regex::bytes::Regex::new(r"(?s-u)stream\r?\n(.*?)endstream")
            .unwrap()
            .captures_iter(bytes)
            .filter_map(|stream| {
                let mut content = Vec::new();
                flate2::read::ZlibDecoder::new(&stream[1])
                    .read_to_end(&mut content)
                    .ok()
                    .map(|_| content)
            })
            .collect()
    }

    /// Resending a field's current value does not redraw it: an appearance
    /// PDFium would draw differently (here "$1,234.00" for /V 1234, as a
    /// format action leaves it) survives byte for byte beside a changed
    /// sibling, and the receipt passes.
    #[test]
    fn a_restated_text_value_keeps_its_appearance() {
        const AMOUNT: &str = "BT /Helv 10 Tf 2 8 Td ($1,234.00) Tj ET";
        let bytes = widget_page(
            &[
                "/FT /Tx /T (amount) /V (1234) /Rect [150 690 400 715] /F 4 \
                 /DA (/Helv 10 Tf 0 g) /AP << /N 6 0 R >>",
                "/FT /Tx /T (name) /Rect [150 640 400 665] /F 4 /DA (/Helv 10 Tf 0 g) \
                 /AP << /N 7 0 R >>",
            ],
            &[
                appearance("0 0 250 25", 8, AMOUNT),
                appearance("0 0 250 25", 8, "0 0 0 RG 0 0 250 25 re S"),
            ],
        );
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let mut fields = one("amount", FieldValue::Text("1234".to_string()));
        fields.insert(
            "name".to_string(),
            FieldValue::Text("Ada Lovelace".to_string()),
        );
        let (output, receipt) = source
            .apply(&crate::PdfTransaction {
                base_revision: None,
                actor: None,
                edits: vec![crate::PdfOperation::FillForm { fields }],
            })
            .unwrap();
        assert!(receipt.verification.passed, "{receipt:#?}");
        assert!(
            inflated_streams(&output.bytes().unwrap())
                .iter()
                .any(|content| content == AMOUNT.as_bytes()),
            "the restated amount's appearance was redrawn"
        );
    }

    fn choice(label: &str) -> FieldValue {
        FieldValue::Choice {
            choice: label.to_string(),
        }
    }

    fn one(name: &str, value: FieldValue) -> BTreeMap<String, FieldValue> {
        BTreeMap::from([(name.to_string(), value)])
    }

    /// A one-page form with a single choice widget `field` (a `/FT /Ch`
    /// dictionary body without `/Type`, `/Rect` or `/P`), under
    /// NeedAppearances.
    fn choice_document(field: &str) -> Vec<u8> {
        crate::testing::assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /NeedAppearances true \
             /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>"
                .to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Annots [4 0 R] >>".to_string(),
            format!(
                "<< /Type /Annot /Subtype /Widget {field} /DA (/Helv 12 Tf 0 g) \
                 /Rect [120 230 270 300] /P 3 0 R /F 4 /MK << /BG [1 1 1] /BC [0 0 0] >> >>"
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ])
    }

    /// A combo box fills by `{"choice": label}` through pdfium's own
    /// selection: the label reads back, is set as requested and draws. A
    /// string or a label the box does not list is the request's fault and
    /// names the options, and nothing is written.
    #[test]
    fn fill_form_selects_a_combo_box_option_by_its_label() {
        let dir = tempfile::tempdir().unwrap();
        let source = acroform_fixture(dir.path(), true);
        let output = dir.path().join("chosen.pdf");
        let Some(report) = pdfium_or_skip(
            fill_form(&source, &output, &one("kind", choice("Short"))),
            "fill_form",
        ) else {
            return;
        };
        let kind = &report.report.filled[0];
        assert_eq!(kind.read_back.as_deref(), Some("Short"), "{report:?}");
        assert!(kind.set_as_requested, "{report:?}");
        assert_eq!(kind.visible_in_render, Some(true), "{report:?}");

        for (value, expected) in [
            (
                FieldValue::Text("Short".to_string()),
                "give it {\"choice\": one of \"Long\", \"Short\"}",
            ),
            (
                choice("Medium"),
                "has no option \"Medium\" (fill_form selects one of the listed options \
                 exactly and types no free text); its options are \"Long\", \"Short\"",
            ),
        ] {
            let never = dir.path().join("never.pdf");
            let error = fill_form(&source, &never, &one("kind", value)).unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
            assert!(error.message.contains(expected), "{error}");
            assert!(!never.exists());
        }
    }

    /// An editable combo box (`/Ff` Combo | Edit) takes only a listed
    /// option: fill_form types no free text into its edit box.
    #[test]
    fn fill_form_refuses_free_text_in_an_editable_combo_box() {
        let bytes =
            choice_document("/FT /Ch /Ff 393216 /T (City) /Opt [(Paris) (Rome)] /V (Paris)");
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        for value in [choice("Lisbon"), FieldValue::Text("Lisbon".to_string())] {
            let error = source.fill_form(&one("City", value)).unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
            assert!(error.message.contains("\"Paris\", \"Rome\""), "{error}");
        }
        let (output, report) = source.fill_form(&one("City", choice("Rome"))).unwrap();
        assert!(report.filled[0].set_as_requested, "{report:?}");
        assert_eq!(
            output.form_fields().unwrap()[0].value.as_deref(),
            Some("Rome")
        );
    }

    /// An `/Opt` pair lists its display text and stores its export value:
    /// the box reads as the selected display label, a choice names that
    /// label, and the saved `/V` is the export value.
    #[test]
    fn an_option_pair_reads_and_fills_by_its_display_label() {
        let bytes = choice_document(
            "/FT /Ch /Ff 131072 /T (State) /Opt [[(ny) (New York)] [(nj) (New Jersey)]] /V (ny)",
        );
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let field = &source.form_fields().unwrap()[0];
        assert_eq!(field.options, ["New York", "New Jersey"], "{field:?}");
        assert_eq!(field.value.as_deref(), Some("New York"), "{field:?}");
        let (output, report) = source
            .fill_form(&one("State", choice("New Jersey")))
            .unwrap();
        let state = &report.filled[0];
        assert_eq!(state.read_back.as_deref(), Some("New Jersey"), "{report:?}");
        assert!(state.set_as_requested, "{report:?}");
        let saved = String::from_utf8_lossy(&output.bytes().unwrap()).into_owned();
        assert!(
            saved.contains("/V(nj)") || saved.contains("/V (nj)"),
            "the export value is stored"
        );
    }

    /// A multi-select list box is reported with its rect, never filled:
    /// the focusing click would add the option under it to the selection.
    #[test]
    fn fill_form_refuses_a_multi_select_list_box_with_its_rect() {
        let bytes = choice_document(
            "/FT /Ch /Ff 2097152 /T (Toppings) /Opt [(Cheese) (Olives) (Basil)] /V (Cheese)",
        );
        let Some(source) = pdfium_or_skip(PdfDocument::open(bytes), "open") else {
            return;
        };
        let field = &source.form_fields().unwrap()[0];
        assert!(field.multiselect && !field.fillable, "{field:?}");
        let error = source
            .fill_form(&one("Toppings", choice("Olives")))
            .unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(
            error.message.contains("multi-select")
                && error.message.contains("[120.0, 230.0, 270.0, 300.0]"),
            "{error}"
        );
    }

    /// The corpus probe `choice-form.pdf` in one fill: `Color` = Green and
    /// `Size` = Large read back and draw, and `Plan` option 2 leaves exactly
    /// widget 2 checked. Before the fill no `Plan` widget reads checked
    /// (upstream read all three as checked while `/V` and `/AS` are `Off`).
    /// The transaction's receipt passes, and a second fill moves the group
    /// to option 0.
    #[test]
    fn fill_form_sets_choice_form_combo_list_and_radio_group() {
        let Some(source) = crate::corpus::open_fixture("choice-form.pdf") else {
            return;
        };
        let plan = |document: &PdfDocument| {
            document
                .form_fields()
                .unwrap()
                .into_iter()
                .filter(|field| field.name == "Plan")
                .map(|field| (field.index_in_group, field.value))
                .collect::<Vec<_>>()
        };
        let off = Some("false".to_string());
        assert_eq!(
            plan(&source),
            [
                (Some(0), off.clone()),
                (Some(1), off.clone()),
                (Some(2), off.clone())
            ]
        );
        let color = source.form_fields().unwrap();
        let color = color.iter().find(|field| field.name == "Color").unwrap();
        assert_eq!(color.options, ["Red", "Green", "Blue"]);
        assert!(color.fillable && !color.multiselect);

        let values = BTreeMap::from([
            ("Color".to_string(), choice("Green")),
            ("Size".to_string(), choice("Large")),
            (
                "Plan".to_string(),
                FieldValue::GroupOption { group_option: 2 },
            ),
        ]);
        let transaction = crate::PdfTransaction {
            base_revision: None,
            actor: None,
            edits: vec![crate::PdfOperation::FillForm {
                fields: values.clone(),
            }],
        };
        let (output, receipt) = source.apply(&transaction).unwrap();
        assert!(receipt.verification.passed, "{:#?}", receipt.verification);
        let crate::PdfOperationOutcome::FillForm(report) = &receipt.steps[0] else {
            panic!("{receipt:?}");
        };
        let by_name = |name: &str| {
            report
                .filled
                .iter()
                .filter(|field| field.name == name)
                .collect::<Vec<_>>()
        };
        for (name, read_back) in [("Color", "Green"), ("Size", "Large"), ("Plan", "2")] {
            let entries = by_name(name);
            assert_eq!(entries.len(), 1, "one entry per field: {report:?}");
            assert_eq!(entries[0].read_back.as_deref(), Some(read_back), "{name}");
            assert!(entries[0].set_as_requested, "{name}");
            assert_eq!(entries[0].visible_in_render, Some(true), "{name}");
        }
        assert_eq!(by_name("Plan")[0].group_option, Some(2));
        let on = Some("true".to_string());
        assert_eq!(
            plan(&output),
            [
                (Some(0), off.clone()),
                (Some(1), off.clone()),
                (Some(2), on.clone())
            ]
        );

        let (again, report) = output
            .fill_form(&one("Plan", FieldValue::GroupOption { group_option: 0 }))
            .unwrap();
        assert!(report.filled[0].set_as_requested, "{report:?}");
        assert_eq!(
            plan(&again),
            [(Some(0), on), (Some(1), off.clone()), (Some(2), off)]
        );
    }

    /// A radio group `Plan` of three widgets whose first two share the
    /// on-state `/Same`, with the field flags `flags`.
    fn shared_state_group(flags: u32) -> Vec<u8> {
        let appearance = |content: &str| {
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 16 16] /Length {} >>\nstream\n\
                 {content}\nendstream",
                content.len()
            )
        };
        let widget = |left: u32, state: &str| {
            format!(
                "<< /Type /Annot /Subtype /Widget /Parent 4 0 R /Rect [{left} 180 {} 196] \
                 /P 3 0 R /F 4 /AS /Off /MK << /BC [0 0 0] /BG [1 1 1] /CA (l) >> \
                 /AP << /N << /{state} 8 0 R /Off 9 0 R >> >> >>",
                left + 16
            )
        };
        crate::testing::assemble_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /NeedAppearances true \
             /DA (/Helv 12 Tf 0 g) >> >>"
                .to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Annots [5 0 R 6 0 R 7 0 R] >>"
                .to_string(),
            format!("<< /FT /Btn /Ff {flags} /T (Plan) /Kids [5 0 R 6 0 R 7 0 R] /V /Off >>"),
            widget(120, "Same"),
            widget(180, "Same"),
            widget(240, "Other"),
            appearance("0 0 0 rg 4 4 8 8 re f 0 0 0 RG 0.5 0.5 15 15 re S"),
            appearance("0 0 0 RG 0.5 0.5 15 15 re S"),
        ])
    }

    /// A group option is set only when it is the one widget of its group
    /// that reads checked. Under RadiosInUnison (`/Ff` bit 26) PDFium checks
    /// every widget sharing the clicked one's on-state, so option 0 leaves
    /// 0 and 1 on and is not set as requested; without the flag the same
    /// widgets check alone.
    #[test]
    fn a_group_option_that_checks_a_second_widget_is_not_set_as_requested() {
        const RADIO_NO_TOGGLE_TO_OFF: u32 = (1 << 15) | (1 << 14);
        const RADIOS_IN_UNISON: u32 = 1 << 25;
        let Some(unison) = pdfium_or_skip(
            PdfDocument::open(shared_state_group(
                RADIO_NO_TOGGLE_TO_OFF | RADIOS_IN_UNISON,
            )),
            "open",
        ) else {
            return;
        };
        let option = |group_option| one("Plan", FieldValue::GroupOption { group_option });
        let (_, report) = unison.fill_form(&option(0)).unwrap();
        let plan = &report.filled[0];
        assert_eq!(plan.read_back.as_deref(), Some("0,1"), "{report:?}");
        assert!(!plan.set_as_requested, "{report:?}");

        let alone = PdfDocument::open(shared_state_group(RADIO_NO_TOGGLE_TO_OFF)).unwrap();
        let (_, report) = alone.fill_form(&option(0)).unwrap();
        let plan = &report.filled[0];
        assert_eq!(plan.read_back.as_deref(), Some("0"), "{report:?}");
        assert!(plan.set_as_requested, "{report:?}");
    }

    /// A radio group takes `{"group_option": n}` naming one of its widgets;
    /// `true`, a missing option, a choice label or a group option given to
    /// another kind is the request's fault and names what exists. An
    /// unknown choice lists the box's options.
    #[test]
    fn fill_form_refuses_what_a_choice_or_group_cannot_take_naming_the_options() {
        let Some(source) = crate::corpus::open_fixture("choice-form.pdf") else {
            return;
        };
        for (name, value, expected) in [
            (
                "Plan",
                FieldValue::Checked(true),
                "\"Plan\" is a radio group of 3 widgets; give it {\"group_option\": n} naming \
                 one of its options: 0 (page 1, [120.0, 180.0, 136.0, 196.0]), 1 (page 1, \
                 [180.0, 180.0, 196.0, 196.0]), 2 (page 1, [240.0, 180.0, 256.0, 196.0])",
            ),
            (
                "Plan",
                FieldValue::GroupOption { group_option: 3 },
                "radio group \"Plan\" has no option 3",
            ),
            ("Plan", choice("Plus"), "radio group of 3 widgets"),
            (
                "Color",
                FieldValue::GroupOption { group_option: 1 },
                "field \"Color\" is a ComboBox; group_option addresses a radio group",
            ),
            (
                "Color",
                choice("Purple"),
                "its options are \"Red\", \"Green\", \"Blue\"",
            ),
            (
                "Size",
                FieldValue::Text("Large".to_string()),
                "field \"Size\" is a ListBox; give it {\"choice\": one of \"Small\", \
                 \"Medium\", \"Large\"}",
            ),
        ] {
            let error = source.fill_form(&one(name, value)).unwrap_err();
            assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
            assert!(error.message.contains(expected), "{expected}: {error}");
        }
    }

    /// A text field whose widgets sit on two pages is not a radio group:
    /// fill_form addresses one widget per name, so it refuses as
    /// unsupported, points at overlay, and writes nothing.
    #[test]
    fn fill_form_refuses_a_text_field_with_widgets_on_two_pages() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("two-page-field.pdf");
        std::fs::write(&source, super::super::tests::two_page_text_field()).unwrap();
        let Some(widgets) = pdfium_or_skip(form_fields(&source), "form_fields") else {
            return;
        };
        assert_eq!(
            widgets
                .iter()
                .map(|field| (field.name.as_str(), field.kind, field.page))
                .collect::<Vec<_>>(),
            [
                ("Name", FormFieldKind::Text, 1),
                ("Name", FormFieldKind::Text, 2)
            ]
        );
        let output = dir.path().join("never.pdf");
        let values = one("Name", FieldValue::Text("Grace Hopper".to_string()));
        let error = fill_form(&source, &output, &values).unwrap_err();
        assert!(!output.exists());
        assert_eq!(error.kind, PdfErrorKind::Unsupported, "{error}");
        assert!(
            error
                .message
                .contains("\"Name\" belongs to 2 widgets that are not one radio group")
                && error.message.contains("use overlay"),
            "{error}"
        );
    }

    /// The untagged wire: a boolean is `Checked`, a string `Text`, and an
    /// object is told by its one key; any other shape, or an extra key, is
    /// refused rather than read as something else.
    #[test]
    fn field_values_deserialize_unambiguously() {
        let read = |json: &str| serde_json::from_str::<FieldValue>(json);
        for (json, expected) in [
            ("true", FieldValue::Checked(true)),
            ("\"true\"", FieldValue::Text("true".to_string())),
            ("\"Green\"", FieldValue::Text("Green".to_string())),
            ("{\"choice\":\"Green\"}", choice("Green")),
            (
                "{\"group_option\":2}",
                FieldValue::GroupOption { group_option: 2 },
            ),
        ] {
            let value = read(json).unwrap_or_else(|error| panic!("{json}: {error}"));
            assert_eq!(value, expected, "{json}");
            assert_eq!(serde_json::to_string(&value).unwrap(), json);
        }
        for json in [
            "{\"choice\":\"Green\",\"group_option\":1}",
            "{\"choice\":\"Green\",\"label\":\"x\"}",
            "{\"group_option\":-1}",
            "{\"group_option\":\"2\"}",
            "{\"choice\":2}",
            "{}",
            "2",
            "null",
            "[\"Green\"]",
        ] {
            assert!(read(json).is_err(), "{json} must be refused");
        }
    }

    #[test]
    fn fill_form_refuses_unknown_names_and_flat_pdfs_with_the_way_forward() {
        let dir = tempfile::tempdir().unwrap();
        let source = acroform_fixture(dir.path(), true);
        let output = dir.path().join("never.pdf");
        let mut values = BTreeMap::new();
        values.insert("nope".to_string(), FieldValue::Text("x".to_string()));
        let Some(error) = refusal_or_skip(fill_form(&source, &output, &values), "fill_form") else {
            return;
        };
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(error.message.contains("no field named \"nope\""), "{error}");
        assert!(
            error.message.contains("\"name\"") && error.message.contains("\"agree\""),
            "must list what exists: {error}"
        );
        assert!(!output.exists());

        let flat = flat_fixture(dir.path());
        let mut values = BTreeMap::new();
        values.insert("name".to_string(), FieldValue::Text("x".to_string()));
        let error = fill_form(&flat, &output, &values).unwrap_err();
        assert_eq!(error.kind, PdfErrorKind::InvalidRequest, "{error}");
        assert!(
            error.message.contains("no form fields") && error.message.contains("overlay"),
            "{error}"
        );
    }
}
