//! Live spreadsheet sessions: one lazy session per spreadsheet model.
//!
//! Small models hydrate a `CalcEngine` from DuckDB on first touch. Large
//! models keep provably independent values projection-backed and evaluate an
//! independent formula from only its precedent ranges. Static edits inside
//! an existing dependency graph calculate only their bounded downstream
//! formula island; dynamic references, broad islands, and structural edits
//! promote the same session to complete engine calculation truth. Both routes
//! use the identical ledger/post-state contract (see `apply`).
//!
//! ## Hydration text trap
//!
//! `CalcEngine::set_input` parses like user typing: `"10%"` becomes the
//! number `0.1`, `"1,234"` becomes `1234`. Stored TEXT cells must survive
//! hydration as text, so string values are entered with a leading apostrophe
//! (the Excel force-text prefix), including numeric-looking identifiers.
//! Display-only legacy/CSV values are typed at import, never during hydration.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use duckdb::{params as duck_params, Connection as DuckConnection};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::Value;

use crate::calc::{CalcDefinedName, CalcEngine, IronCalcEngine};
use crate::spreadsheet::a1::column_label_one_based;
use crate::spreadsheet::ops::SpreadsheetModelOperation;
use crate::storage::spreadsheet_model::{
    cell_ids_are_canonical, column_widths_for_sheet, get_model_record, ledger_operation_batches,
    model_source_package, needs_number_format_import_repair, needs_shared_formula_import_repair,
    open_duckdb, repair_projection_from_ledger, row_heights_for_sheet,
};

use super::apply::{reconcile_after_hydration, SpreadsheetApplyOutcome};

pub(crate) type DomainResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) struct SheetInfo {
    pub id: String,
    pub name: String,
    pub start_row: i64,
    pub start_column: i64,
}

/// Mirror of one projected DuckDB cell, used to diff engine state after a
/// batch so only real changes are written back and emitted.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ProjectedCell {
    pub display: String,
    pub value_json: Option<Value>,
    pub value_type: Option<String>,
    pub formula: Option<String>,
    /// Number-format code (e.g. `"0%"`); `None` means General.
    pub number_format: Option<String>,
}

/// A statically-resolved precedent rectangle used by the cold large-model
/// edit path. Coordinates are 1-based and inclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormulaPrecedentRange {
    pub sheet_index: usize,
    pub sheet_id: String,
    pub first_row: i32,
    pub last_row: i32,
    pub first_col: i32,
    pub last_col: i32,
}

/// One formula cell in the ordered workbook coordinate space. Cold sessions
/// use this compact numeric identity instead of retaining a copy of every
/// imported formula string in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct FormulaCellPosition {
    pub sheet_index: usize,
    pub row: i32,
    pub col: i32,
}

/// A statically resolved edge from one precedent rectangle to its dependent
/// formula. The full workbook can contain hundreds of thousands of copied
/// formulas, so edges keep numeric sheet coordinates and no heap strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FormulaDependencyEdge {
    dependent: FormulaCellPosition,
    precedent_sheet_index: usize,
    first_row: i32,
    last_row: i32,
    first_col: i32,
    last_col: i32,
}

/// Conservative formula dependency index for a lightweight session. Compact
/// precedent bands answer whether a value edit is independent; exact numeric
/// reverse edges identify its downstream calculation island. Dynamic
/// references, volatile functions, names, or parse errors close the fast path
/// globally.
#[derive(Debug, Clone, Default)]
pub(crate) struct FormulaDependencyIndex {
    pub precedents: Vec<FormulaPrecedentRange>,
    /// Formulas whose precedents cannot be named from the source text
    /// (`INDIRECT`, `OFFSET`, defined names, tables, parse errors). One of
    /// these means no edit anywhere is provably independent — but the edges
    /// of every *other* formula remain exact, so they are kept.
    pub unbounded: Vec<FormulaCellPosition>,
    /// Formulas whose value moves without an edit (`NOW`, `TODAY`, `RAND`).
    /// Their edges are exact; they simply belong in every dirty set.
    pub volatile: Vec<FormulaCellPosition>,
    /// Array formulas, whose results occupy cells beside their own. Those
    /// cells hold no formula, so no edge reaches what reads them and no
    /// dirty set can name them. While one exists, every recalculation is a
    /// full one.
    pub spilling: Vec<FormulaCellPosition>,
    edges: Vec<FormulaDependencyEdge>,
    /// Coarse spatial lookup from a precedent cell to candidate reverse
    /// edges. Most copied formulas reference one cell or a short range, so
    /// an edit can find its dependents without scanning every formula in a
    /// large workbook.
    edge_buckets: HashMap<(usize, i32, i32), Vec<usize>>,
    /// Very broad ranges are deliberately kept out of every bucket they
    /// cross; indexing a whole-column reference into thousands of buckets
    /// would trade edit latency for unbounded import memory.
    broad_edges: Vec<usize>,
    /// Direct lookup used when loading the precedent rectangles for an
    /// already-selected downstream formula island.
    edges_by_dependent: HashMap<FormulaCellPosition, Vec<usize>>,
}

/// The cells of one breadth-first level: ascending rows for each (sheet,
/// column), so a precedent rectangle finds one by binary search. Checking the
/// cells one by one multiplies a level's size by its candidate edges.
#[derive(Default)]
struct DependencyLevel(BTreeMap<(usize, i32), Vec<i32>>);

impl DependencyLevel {
    fn new(cells: impl IntoIterator<Item = FormulaCellPosition>) -> Self {
        let mut columns: BTreeMap<_, Vec<i32>> = BTreeMap::new();
        for cell in cells {
            columns
                .entry((cell.sheet_index, cell.col))
                .or_default()
                .push(cell.row);
        }
        for rows in columns.values_mut() {
            rows.sort_unstable();
        }
        Self(columns)
    }

    fn intersects(&self, edge: &FormulaDependencyEdge) -> bool {
        // `BTreeMap::range` panics on a reversed range.
        edge.first_col <= edge.last_col
            && self
                .0
                .range(
                    (edge.precedent_sheet_index, edge.first_col)
                        ..=(edge.precedent_sheet_index, edge.last_col),
                )
                .any(|(_, rows)| {
                    let next = rows.partition_point(|row| *row < edge.first_row);
                    rows.get(next).is_some_and(|row| *row <= edge.last_row)
                })
    }

    /// The keys of `edge_buckets` that hold this level's cells, each once.
    fn buckets(&self) -> HashSet<(usize, i32, i32)> {
        self.0
            .iter()
            .flat_map(|(&(sheet_index, col), rows)| {
                rows.iter().map(move |row| {
                    (
                        sheet_index,
                        row.div_euclid(DEPENDENCY_ROW_BUCKET_SIZE),
                        col.div_euclid(DEPENDENCY_COLUMN_BUCKET_SIZE),
                    )
                })
            })
            .collect()
    }
}

const DEPENDENCY_ROW_BUCKET_SIZE: i32 = 128;
const DEPENDENCY_COLUMN_BUCKET_SIZE: i32 = 16;
const MAX_BUCKETS_PER_DEPENDENCY_EDGE: i64 = 64;

impl FormulaDependencyIndex {
    /// Whether a bounded precedent proof exists for the whole model. False
    /// while any formula's precedents are unknowable, or while any formula
    /// is volatile — a projection-only edit skips the engine entirely, so a
    /// value that moves on its own would be left stale.
    pub fn blocks_projection_edits(&self) -> bool {
        !self.unbounded.is_empty() || !self.volatile.is_empty() || self.requires_full_evaluation()
    }

    /// Whether no dirty set, however conservative, is complete.
    pub fn requires_full_evaluation(&self) -> bool {
        !self.spilling.is_empty()
    }

    /// Record a formula this index cannot bound. Kept separate from the
    /// edge list so the rest of the graph survives.
    pub fn mark_unbounded(&mut self, position: FormulaCellPosition) {
        self.unbounded.push(position);
    }

    pub fn mark_volatile(&mut self, position: FormulaCellPosition) {
        self.volatile.push(position);
    }

    pub fn mark_spilling(&mut self, position: FormulaCellPosition) {
        self.spilling.push(position);
    }

    #[cfg(test)]
    pub fn permits_edit(&self, sheet_id: &str, row: i32, col: i32) -> bool {
        !self.blocks_projection_edits()
            && !self.precedents.iter().any(|range| {
                range.sheet_id == sheet_id
                    && row >= range.first_row
                    && row <= range.last_row
                    && col >= range.first_col
                    && col <= range.last_col
            })
    }

    /// Add one parsed formula to both sides of the cold dependency proof:
    /// compact precedent bands answer the common "is this independent?"
    /// question, while exact reverse edges identify the small formula island
    /// that must be recalculated when the answer is no.
    pub fn include_formula(&mut self, dependent: FormulaCellPosition, mut other: Self) {
        // A formula that cannot be bounded is recorded and skipped, never
        // allowed to erase what the rest of the workbook proved. `other`
        // already cleared its own ranges when its precedents were unknown,
        // so there is nothing partial to merge.
        self.unbounded.append(&mut other.unbounded);
        self.volatile.append(&mut other.volatile);
        self.spilling.append(&mut other.spilling);
        for range in &other.precedents {
            let edge = FormulaDependencyEdge {
                dependent,
                precedent_sheet_index: range.sheet_index,
                first_row: range.first_row,
                last_row: range.last_row,
                first_col: range.first_col,
                last_col: range.last_col,
            };
            let edge_index = self.edges.len();
            self.edges.push(edge);
            self.index_edge(edge_index, edge);
        }
        self.precedents.append(&mut other.precedents);
    }

    fn index_edge(&mut self, edge_index: usize, edge: FormulaDependencyEdge) {
        self.edges_by_dependent
            .entry(edge.dependent)
            .or_default()
            .push(edge_index);

        let first_row_bucket = edge.first_row.div_euclid(DEPENDENCY_ROW_BUCKET_SIZE);
        let last_row_bucket = edge.last_row.div_euclid(DEPENDENCY_ROW_BUCKET_SIZE);
        let first_col_bucket = edge.first_col.div_euclid(DEPENDENCY_COLUMN_BUCKET_SIZE);
        let last_col_bucket = edge.last_col.div_euclid(DEPENDENCY_COLUMN_BUCKET_SIZE);
        let row_bucket_count = i64::from(last_row_bucket - first_row_bucket + 1);
        let col_bucket_count = i64::from(last_col_bucket - first_col_bucket + 1);
        if row_bucket_count.saturating_mul(col_bucket_count) > MAX_BUCKETS_PER_DEPENDENCY_EDGE {
            self.broad_edges.push(edge_index);
            return;
        }
        for row_bucket in first_row_bucket..=last_row_bucket {
            for col_bucket in first_col_bucket..=last_col_bucket {
                self.edge_buckets
                    .entry((edge.precedent_sheet_index, row_bucket, col_bucket))
                    .or_default()
                    .push(edge_index);
            }
        }
    }

    fn candidate_edges(&self, level: &DependencyLevel) -> HashSet<usize> {
        let mut candidates = self.broad_edges.iter().copied().collect::<HashSet<_>>();
        for bucket in level.buckets() {
            if let Some(indices) = self.edge_buckets.get(&bucket) {
                candidates.extend(indices.iter().copied());
            }
        }
        candidates
    }

    /// Return the complete statically-known formula island downstream of the
    /// edited cells. `None` means a dynamic/volatile/unresolved formula makes
    /// projection-backed recalculation unsafe and full hydration is required.
    pub fn affected_formulas(
        &self,
        edited: &[FormulaCellPosition],
    ) -> Option<Vec<FormulaCellPosition>> {
        if self.blocks_projection_edits() {
            return None;
        }
        Some(self.downstream_closure(edited))
    }

    /// The complete dirty set for a workbook already loaded in the engine.
    ///
    /// Unlike `affected_formulas` this never gives up. A formula whose
    /// precedents are unknowable is treated as depending on everything, so
    /// it and its downstream island join every dirty set; volatile formulas
    /// join for the same reason. That keeps the set complete — the only
    /// property `evaluate_dirty_cells` requires — while the rest of the
    /// workbook still recalculates incrementally.
    pub fn complete_dirty_set(&self, edited: &[FormulaCellPosition]) -> Vec<FormulaCellPosition> {
        let mut seeds = edited.to_vec();
        seeds.extend(self.unbounded.iter().copied());
        seeds.extend(self.volatile.iter().copied());
        let mut dirty = self.downstream_closure(&seeds);
        // The always-dirty cells are seeds, not dependents, so the closure
        // does not contain them unless something else points at them.
        dirty.extend(self.unbounded.iter().copied());
        dirty.extend(self.volatile.iter().copied());
        dirty.sort_unstable();
        dirty.dedup();
        dirty
    }

    fn downstream_closure(&self, edited: &[FormulaCellPosition]) -> Vec<FormulaCellPosition> {
        let mut level = DependencyLevel::new(edited.iter().copied());
        let mut affected = HashSet::new();
        loop {
            let mut discovered = Vec::new();
            for edge_index in self.candidate_edges(&level) {
                let edge = &self.edges[edge_index];
                if !affected.contains(&edge.dependent) && level.intersects(edge) {
                    affected.insert(edge.dependent);
                    discovered.push(edge.dependent);
                }
            }
            if discovered.is_empty() {
                break;
            }
            level = DependencyLevel::new(discovered);
        }
        let mut affected = affected.into_iter().collect::<Vec<_>>();
        affected.sort_unstable();
        affected
    }

    /// Compact the precedent rectangles needed to evaluate a selected
    /// downstream island. Cached values outside the island can be loaded as
    /// constants; formulas inside it are installed into the temporary engine.
    pub fn precedents_for_formulas(
        &self,
        formulas: &[FormulaCellPosition],
        sheets: &[SheetInfo],
    ) -> Vec<FormulaPrecedentRange> {
        let formulas = formulas.iter().copied().collect::<HashSet<_>>();
        let mut index = FormulaDependencyIndex::default();
        for formula in formulas {
            let Some(edge_indices) = self.edges_by_dependent.get(&formula) else {
                continue;
            };
            index
                .precedents
                .extend(edge_indices.iter().filter_map(|edge_index| {
                    let edge = &self.edges[*edge_index];
                    Some(FormulaPrecedentRange {
                        sheet_index: edge.precedent_sheet_index,
                        sheet_id: sheets.get(edge.precedent_sheet_index)?.id.clone(),
                        first_row: edge.first_row,
                        last_row: edge.last_row,
                        first_col: edge.first_col,
                        last_col: edge.last_col,
                    })
                }));
        }
        index.compact();
        index.precedents
    }

    /// Merge vertically-adjacent precedent rectangles with identical
    /// column bounds. Copied-down workbook formulas otherwise produce one
    /// tiny allocation per row (hundreds of thousands in common exports)
    /// even though the point-query answer is one continuous band.
    pub fn compact(&mut self) {
        self.precedents.sort_by(|left, right| {
            (
                left.sheet_id.as_str(),
                left.first_col,
                left.last_col,
                left.first_row,
                left.last_row,
            )
                .cmp(&(
                    right.sheet_id.as_str(),
                    right.first_col,
                    right.last_col,
                    right.first_row,
                    right.last_row,
                ))
        });
        let mut compacted: Vec<FormulaPrecedentRange> = Vec::with_capacity(self.precedents.len());
        for range in self.precedents.drain(..) {
            if let Some(previous) = compacted.last_mut() {
                if previous.sheet_id == range.sheet_id
                    && previous.first_col == range.first_col
                    && previous.last_col == range.last_col
                    && range.first_row <= previous.last_row.saturating_add(1)
                {
                    previous.last_row = previous.last_row.max(range.last_row);
                    continue;
                }
            }
            compacted.push(range);
        }
        self.precedents = compacted;
    }
}

pub(crate) struct UndoEntry {
    pub operations: Vec<SpreadsheetModelOperation>,
    pub inverse: Vec<SpreadsheetModelOperation>,
    pub sequence: i64,
}

pub(crate) struct ModelSession {
    pub engine: Box<dyn CalcEngine>,
    /// Every cell an array formula fills, as (sheet id, cell reference),
    /// with the cell of the formula filling it where that is known: the
    /// stored `spill_cells` set. The engine writes these cells; nothing
    /// loads them into it and every recalculation reads them back.
    pub spilled: HashMap<(String, String), Option<String>>,
    /// False for a large model's lightweight session. The sheet list and
    /// undo/redo stacks are live, but cell state has not been copied into
    /// IronCalc yet. Projection-safe values and independent formulas can
    /// commit without paying that copy; dependent/structural work calls
    /// `ensure_hydrated` first.
    pub hydrated: bool,
    /// Built lazily for cold large models. Formula-free workbooks produce an
    /// empty permissive index; static formula-bearing workbooks can commit
    /// independent edits or bounded downstream recalculation without
    /// hydrating all data.
    pub formula_dependencies: Option<FormulaDependencyIndex>,
    /// Whether every stored cell's `id` spells its sheet and reference, so a
    /// cold edit may read cells by primary key. Checked once, as a cold
    /// session opens (`cell_ids_are_canonical`); a hydrated one reads its
    /// mirror instead.
    pub canonical_cell_ids: bool,
    /// Canonical sheet order (drives `sheets.sheet_index` in DuckDB). The
    /// engine's internal order can differ (undoing a sheet delete re-adds at
    /// the end), so sheets are always resolved by name, never by position.
    pub sheets: Vec<SheetInfo>,
    /// DuckDB cells mirror, keyed by sheet id then (row, col).
    pub projected: HashMap<String, HashMap<(i32, i32), ProjectedCell>>,
    /// DuckDB column_widths mirror (custom widths only, engine pixels),
    /// keyed by sheet id then 1-based column. Diffed like `projected` so
    /// structural column shifts inside the engine reach the projection.
    pub widths: HashMap<String, HashMap<i32, f64>>,
    /// DuckDB row_heights mirror (custom heights only, engine pixels),
    /// keyed by sheet id then 1-based row — the row axis of `widths`.
    pub heights: HashMap<String, HashMap<i32, f64>>,
    pub undo_stack: Vec<UndoEntry>,
    pub redo_stack: Vec<UndoEntry>,
    /// Outcome of the hydration reconcile (see
    /// `apply::reconcile_after_hydration`), waiting for a command to drain
    /// it via `take_pending_reconcile` and emit the cells_updated event
    /// BEFORE its own batch event. `None` once drained or when hydration
    /// found no divergence.
    pub pending_reconcile: Option<SpreadsheetApplyOutcome>,
    /// Declared-assertion count, read once at session build and maintained
    /// by the apply path on Add/RemoveAssertion batches. Zero means the
    /// batch choke point skips assertion work without any DuckDB read.
    pub assertion_count: usize,
}

static SESSIONS: Lazy<Mutex<HashMap<String, Arc<Mutex<ModelSession>>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

const DEFAULT_EAGER_CALCULATION_CELL_LIMIT: usize = 100_000;

fn eager_calculation_cell_limit() -> usize {
    std::env::var("GLASSWORK_SPREADSHEET_EAGER_CALC_MAX_CELLS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_EAGER_CALCULATION_CELL_LIMIT)
}

/// Whether eager all-cells IronCalc hydration is appropriate for this model.
/// The DuckDB model and packed range grid do not share this ceiling: large
/// workbooks remain complete and queryable, and a formula-free value edit can
/// remain projection-backed instead of crossing it.
pub(crate) fn supports_eager_calculation(model_id: &str) -> DomainResult<bool> {
    let cell_count = crate::storage::spreadsheet_model::model_populated_cell_count(model_id)?;
    Ok(cell_count <= eager_calculation_cell_limit())
}

pub(crate) fn session_for(model_id: &str) -> DomainResult<Arc<Mutex<ModelSession>>> {
    super::date_system::require_model(model_id)?;
    if let Some(session) = SESSIONS.lock().get(model_id).cloned() {
        return Ok(session);
    }
    // An event is committed before its DuckDB projection by design. If the
    // process crashed — or an old DuckDB indexed UPDATE rejected the final
    // commit — repair that narrow divergence before hydrating a new engine.
    repair_projection_from_ledger(model_id)?;
    // Build outside the registry lock: both paths read the model DuckDB.
    // Large models start with a lightweight session so direct value edits
    // do not automatically duplicate the complete workbook into IronCalc.
    // Formula/structural edits hydrate through `ensure_hydrated` on demand.
    let fresh = if supports_eager_calculation(model_id)? {
        hydrate(model_id)?
    } else {
        lazy_session(model_id)?
    };
    Ok(insert_or_adopt(model_id, fresh))
}

/// Obtain the least expensive correct session for annotation operations.
///
/// Models above the eager-calculation ceiling already use projection-backed
/// editing, so styles, comments, sources, and charts must not force a full
/// engine load. Smaller models still hydrate on first touch: hydration may
/// reconcile imported cached values, and that ledger event must precede a
/// user's annotation event for restart-safe ordering.
pub(crate) fn projection_session_for(model_id: &str) -> DomainResult<Arc<Mutex<ModelSession>>> {
    super::date_system::require_model(model_id)?;
    if let Some(session) = SESSIONS.lock().get(model_id).cloned() {
        return Ok(session);
    }
    if supports_eager_calculation(model_id)? {
        return session_for(model_id);
    }
    repair_projection_from_ledger(model_id)?;
    Ok(insert_or_adopt(model_id, lazy_session(model_id)?))
}

/// Registers a freshly hydrated session, resolving the first-touch race:
/// two callers can both hydrate, and the loser's session is discarded. Its
/// hydration may have committed a reconcile (ledger event + projection
/// write) and stashed the outcome — dropping that stash would mean the
/// committed reconcile is never emitted and the grid keeps stale displays.
/// The survivor adopts the stash unless it holds its own un-drained one.
fn insert_or_adopt(model_id: &str, fresh: ModelSession) -> Arc<Mutex<ModelSession>> {
    let mut sessions = SESSIONS.lock();
    match sessions.entry(model_id.to_string()) {
        Entry::Occupied(existing) => {
            let survivor = existing.get().clone();
            // Lock ordering: apply paths hold the session lock while
            // evicting (registry lock), so never lock a session while
            // holding the registry lock.
            drop(sessions);
            let mut fresh = fresh;
            let pending = fresh.pending_reconcile.take();
            let mut survivor_session = survivor.lock();
            // A projection-only edit may install a lightweight session while
            // the background warm is building a complete one. Annotation
            // state never lives in the engine, so the completed engine and
            // cell mirrors can safely promote that survivor while retaining
            // its user undo/redo stacks.
            if !survivor_session.hydrated && fresh.hydrated {
                survivor_session.engine = fresh.engine;
                survivor_session.spilled = fresh.spilled;
                survivor_session.hydrated = true;
                survivor_session.formula_dependencies = fresh.formula_dependencies;
                survivor_session.sheets = fresh.sheets;
                survivor_session.projected = fresh.projected;
                survivor_session.widths = fresh.widths;
                survivor_session.heights = fresh.heights;
                survivor_session.assertion_count = fresh.assertion_count;
            }
            if survivor_session.pending_reconcile.is_none() {
                survivor_session.pending_reconcile = pending;
            }
            drop(survivor_session);
            survivor
        }
        Entry::Vacant(slot) => slot.insert(Arc::new(Mutex::new(fresh))).clone(),
    }
}

/// Peek without hydrating (a cold session has nothing to undo).
pub(crate) fn peek_session(model_id: &str) -> Option<Arc<Mutex<ModelSession>>> {
    SESSIONS.lock().get(model_id).cloned()
}

/// Drops the live session so the next touch rehydrates from DuckDB. Used
/// after ledger restores and by tests.
pub fn evict_session(model_id: &str) {
    SESSIONS.lock().remove(model_id);
}

/// Rebuilds the engine, sheet list, and projection mirror from the last
/// committed DuckDB state, keeping undo/redo history (which was captured
/// against committed state and stays valid). Used after a failed batch left
/// the engine holding half-applied, un-ledgered mutations.
pub(crate) fn refresh_from_projection(
    session: &mut ModelSession,
    model_id: &str,
) -> DomainResult<()> {
    let fresh = hydrate(model_id)?;
    session.engine = fresh.engine;
    session.spilled = fresh.spilled;
    session.hydrated = true;
    session.formula_dependencies = None;
    session.sheets = fresh.sheets;
    session.projected = fresh.projected;
    session.widths = fresh.widths;
    session.heights = fresh.heights;
    session.assertion_count = fresh.assertion_count;
    // Keep an un-drained reconcile from the original hydration; a recovery
    // hydration normally finds none (the projection was already reconciled).
    if fresh.pending_reconcile.is_some() {
        session.pending_reconcile = fresh.pending_reconcile;
    }
    Ok(())
}

/// Promote a lightweight large-model session to a complete calculation
/// session. Undo/redo history belongs to the user session rather than the
/// engine, so it survives the promotion unchanged.
pub(crate) fn ensure_hydrated(session: &mut ModelSession, model_id: &str) -> DomainResult<()> {
    super::date_system::require_model(model_id)?;
    if session.hydrated {
        return Ok(());
    }
    let fresh = hydrate(model_id)?;
    session.engine = fresh.engine;
    session.spilled = fresh.spilled;
    session.hydrated = true;
    session.sheets = fresh.sheets;
    session.projected = fresh.projected;
    session.widths = fresh.widths;
    session.heights = fresh.heights;
    session.pending_reconcile = fresh.pending_reconcile;
    session.assertion_count = fresh.assertion_count;
    Ok(())
}

/// Ensure the model's engine session exists — hydration recomputes the
/// projection from the engine and reconciles any divergence — and drain the
/// reconcile outcome for the caller to emit. Used by the
/// `spreadsheet_session_warm` command (grid open) and the import
/// materialization path; both share this one mechanism.
pub fn warm_session(model_id: &str) -> DomainResult<Option<SpreadsheetApplyOutcome>> {
    let workbook_owner = crate::storage::spreadsheet_access::owner(model_id);
    let _access = workbook_owner.lock();
    let session = session_for(model_id)?;
    let mut session = session.lock();
    ensure_hydrated(&mut session, model_id)?;
    Ok(session.pending_reconcile.take())
}

/// Give every formula result the engine's kind before an export writes it.
/// Hydration reconciles untyped caches against IronCalc; a model whose
/// results are all typed loads no engine. Unlike [warm_session], this
/// leaves the reconcile pending for the next session command to emit.
pub(crate) fn calculate_untyped_formula_results(model_id: &str) -> DomainResult<()> {
    if !crate::storage::spreadsheet_model::model_has_untyped_formula_results(model_id)? {
        return Ok(());
    }
    let session = session_for(model_id)?;
    let mut session = session.lock();
    ensure_hydrated(&mut session, model_id)
}

fn hydrate(model_id: &str) -> DomainResult<ModelSession> {
    super::date_system::require_model(model_id)?;
    let record = get_model_record(model_id)?;
    let shared_formula_repairs = legacy_shared_formula_repairs(model_id);
    let number_format_repairs = legacy_number_format_repairs(model_id);
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();

    let mut sheets = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id, name, start_row, start_column FROM sheets
             WHERE model_id = ?1 ORDER BY sheet_index",
        )?;
        let mut rows = stmt.query(duck_params![record.model_id.as_str()])?;
        while let Some(row) = rows.next()? {
            sheets.push(SheetInfo {
                id: row.get(0)?,
                name: row.get(1)?,
                start_row: row.get::<_, i64>(2)?.max(1),
                start_column: row.get::<_, i64>(3)?.max(1),
            });
        }
    }
    if sheets.is_empty() {
        return Err(format!("Spreadsheet model {model_id} has no sheets to load.").into());
    }

    let mut engine: Box<dyn CalcEngine> = Box::new(IronCalcEngine::new_empty()?);
    if sheets[0].name != "Sheet1" {
        engine.rename_sheet("Sheet1", &sheets[0].name)?;
    }
    for sheet in sheets.iter().skip(1) {
        engine.add_sheet(&sheet.name)?;
    }
    // Before any cell, so every formula parses with the names it uses.
    engine.set_defined_names(&hydration_defined_names(&conn, &record.model_id, &sheets)?)?;

    let spilled: HashMap<(String, String), Option<String>> =
        crate::storage::spreadsheet_model::model_spill_cells(&conn, &record.model_id)?
            .into_iter()
            .map(|cell| ((cell.sheet_id, cell.cell_ref), cell.anchor_ref))
            .collect();
    let mut unloaded_spills = Vec::new();
    let mut projected: HashMap<String, HashMap<(i32, i32), ProjectedCell>> = sheets
        .iter()
        .map(|sheet| (sheet.id.clone(), HashMap::new()))
        .collect();
    let mut stmt = conn.prepare(
        "SELECT sheet_id, row_index, column_index, COALESCE(display_value, ''), value_json,
                formula, number_format, value_type
         FROM cells WHERE model_id = ?1
         ORDER BY sheet_id, row_index, column_index",
    )?;
    let mut rows = stmt.query(duck_params![record.model_id.as_str()])?;
    let mut repaired_formula_count = 0usize;
    let mut repaired_number_format_count = 0usize;
    while let Some(row) = rows.next()? {
        let sheet_id: String = row.get(0)?;
        let row_index: i64 = row.get(1)?;
        let column_index: i64 = row.get(2)?;
        let display: String = row.get(3)?;
        let value_json_text: Option<String> = row.get(4)?;
        let formula: Option<String> = row.get(5)?;
        let number_format: Option<String> = row.get(6)?;
        let value_type: Option<String> = row.get(7)?;
        let Some(engine_index) = sheets.iter().position(|sheet| sheet.id == sheet_id) else {
            continue;
        };
        let value_json = value_json_text
            .as_deref()
            .map(serde_json::from_str::<Value>)
            .transpose()?;
        let formula = formula.filter(|item| !item.trim().is_empty());
        let (row_1, col_1) = (row_index.max(1) as i32, column_index.max(1) as i32);
        let cell_ref = format!(
            "{}{}",
            column_label_one_based(column_index.max(1) as usize),
            row_index.max(1)
        );
        let repaired_formula = if formula.is_none() {
            shared_formula_repairs
                .get(&sheets[engine_index].name)
                .and_then(|sheet| sheet.get(&cell_ref))
        } else {
            None
        };
        let engine_formula = formula
            .as_deref()
            .or_else(|| repaired_formula.map(String::as_str));
        if formula.is_none() && engine_formula.is_some() {
            repaired_formula_count += 1;
        }
        let repaired_number_format = if number_format.is_none() {
            number_format_repairs
                .get(&sheets[engine_index].name)
                .and_then(|sheet| sheet.get(&cell_ref))
        } else {
            None
        };
        let engine_number_format = number_format
            .as_deref()
            .or_else(|| repaired_number_format.map(String::as_str));
        if repaired_number_format.is_some() {
            repaired_number_format_count += 1;
        }
        if let Some(input) = hydration_input_with_type(
            value_json.as_ref(),
            &display,
            engine_formula,
            value_type.as_deref(),
        ) {
            let stored_spill = (!spilled.is_empty() && engine_formula.is_none())
                .then(|| spilled.get(&(sheet_id.clone(), cell_ref.clone())))
                .flatten();
            match stored_spill {
                Some(owner) => unloaded_spills.push(UnloadedSpill {
                    sheet: engine_index as u32,
                    cell: (row_1, col_1),
                    // (column, row) to the engine's (row, column).
                    owner: owner
                        .as_deref()
                        .and_then(super::a1::parse_cell_ref)
                        .map(|(column, row)| (row as i32, column as i32)),
                    input,
                }),
                None => engine.set_input(engine_index as u32, row_1, col_1, &input)?,
            }
        }
        // Re-apply the persisted (or conservatively repaired) number format:
        // the raw hydration input ("0.1") carries no format, so without this
        // a percent cell would show "0.1" after evict/restart instead of 10%.
        // Formula input can infer a precedent's format. Hydration is not a
        // user write: absent authored formatting means General, including
        // when that engine cell is later copied to a new sheet.
        if let Some(format) = engine_number_format.or_else(|| engine_formula.map(|_| "General")) {
            engine.set_cell_number_format(engine_index as u32, row_1, col_1, format)?;
        }
        projected.entry(sheet_id).or_default().insert(
            (row_1, col_1),
            ProjectedCell {
                display,
                value_json,
                value_type,
                formula,
                number_format,
            },
        );
    }
    if repaired_formula_count > 0 {
        tracing::info!(
            target: "spreadsheet",
            "restored {repaired_formula_count} missing shared formula(s) while hydrating {model_id}"
        );
    }
    if repaired_number_format_count > 0 {
        tracing::info!(
            target: "spreadsheet",
            "restored {repaired_number_format_count} source number format(s) while hydrating {model_id}"
        );
    }
    // Re-apply persisted custom column widths and row heights so resizes
    // survive session eviction and app restart, mirroring the number-format
    // hydration above.
    let (widths, heights) = load_custom_sizes(&conn, &record.model_id, &sheets, engine.as_mut())?;
    engine.evaluate();
    restore_unclaimed_spill_cells(engine.as_mut(), unloaded_spills)?;

    let assertion_count =
        crate::storage::spreadsheet_model::assertion_count(&conn, &record.model_id)?;
    let mut session = ModelSession {
        engine,
        spilled,
        hydrated: true,
        formula_dependencies: None,
        canonical_cell_ids: false,
        sheets,
        projected,
        widths,
        heights,
        undo_stack: Vec::new(),
        redo_stack: Vec::new(),
        pending_reconcile: None,
        assertion_count,
    };
    // The projection stores what the FILE claimed (imports keep the
    // workbook's cached formula displays; no engine ran at import), while
    // the mirrors above hold that same stored state. Reconcile the freshly
    // evaluated engine against them so the projection becomes calculation
    // truth NOW instead of silently riding along on the next batch's diff.
    let pending = reconcile_after_hydration(&mut session, &record, &conn)?;
    session.pending_reconcile = pending;
    Ok(session)
}

/// A sheet's filled cells, each with the cell of the formula filling it.
type SpillOwners = HashMap<(i32, i32), (i32, i32)>;

/// A stored spill cell held out of the engine while its formula evaluates.
struct UnloadedSpill {
    sheet: u32,
    /// (row, column), 1-based.
    cell: (i32, i32),
    /// The cell of the formula recorded as filling it, where the record
    /// names one.
    owner: Option<(i32, i32)>,
    input: String,
}

/// A stored spill cell is left out of the engine so its formula can fill
/// it. It goes back in as the input it was unless that formula did fill
/// it: when no formula reached it (an array formula Excel confined to a
/// range the engine sees as one cell, or a record older than its formula),
/// and when only another formula did. A formula the engine cannot evaluate
/// fills nothing, and a neighbour whose result reaches the empty cell does
/// not own it: the stored value returns and the neighbour is obstructed,
/// as it is in the file. A record that names no formula accepts any.
fn restore_unclaimed_spill_cells(
    engine: &mut dyn CalcEngine,
    unloaded: Vec<UnloadedSpill>,
) -> DomainResult<()> {
    let mut filled: HashMap<u32, SpillOwners> = HashMap::new();
    let mut restored = false;
    for spill in unloaded {
        let filled = match filled.entry(spill.sheet) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(unknown) => {
                unknown.insert(engine.spill_cells(spill.sheet)?.into_iter().collect())
            }
        };
        let claimed = filled
            .get(&spill.cell)
            .is_some_and(|filler| spill.owner.is_none_or(|owner| owner == *filler));
        if !claimed {
            engine.set_input(spill.sheet, spill.cell.0, spill.cell.1, &spill.input)?;
            restored = true;
        }
    }
    if restored {
        engine.evaluate();
    }
    Ok(())
}

/// The model's defined names, scoped by position in `sheets`, the order
/// hydration creates the engine's sheets in. A name scoped to a sheet that
/// no longer exists is left out: Excel deletes a sheet's names with it.
fn hydration_defined_names(
    conn: &duckdb::Connection,
    model_id: &str,
    sheets: &[SheetInfo],
) -> DomainResult<Vec<CalcDefinedName>> {
    let mut stmt = conn.prepare(
        "SELECT name, range_ref, scope_sheet_id FROM named_ranges
         WHERE model_id = ?1 ORDER BY name, COALESCE(scope_sheet_id, ''), id",
    )?;
    let mut rows = stmt.query(duck_params![model_id])?;
    let mut names = Vec::new();
    while let Some(row) = rows.next()? {
        let scope_sheet_id: Option<String> = row.get(2)?;
        let scope = match scope_sheet_id {
            Some(id) => match sheets.iter().position(|sheet| sheet.id == id) {
                Some(position) => Some(position as u32),
                None => continue,
            },
            None => None,
        };
        names.push(CalcDefinedName {
            name: row.get(0)?,
            scope,
            formula: row.get(1)?,
        });
    }
    Ok(names)
}

type SizesBySheet = HashMap<String, HashMap<i32, f64>>;

/// Set every custom column width and row height the projection holds on
/// `engine`, and return them as the session's mirrors, by sheet id.
fn load_custom_sizes(
    conn: &DuckConnection,
    model_id: &str,
    sheets: &[SheetInfo],
    engine: &mut dyn CalcEngine,
) -> DomainResult<(SizesBySheet, SizesBySheet)> {
    let mut widths = SizesBySheet::new();
    let mut heights = SizesBySheet::new();
    for (index, sheet) in sheets.iter().enumerate() {
        let mut sheet_widths = HashMap::new();
        for (col, width) in column_widths_for_sheet(conn, model_id, &sheet.id)? {
            if col < 1 {
                continue;
            }
            engine.set_column_width(index as u32, col as i32, width)?;
            sheet_widths.insert(col as i32, width);
        }
        widths.insert(sheet.id.clone(), sheet_widths);
        let mut sheet_heights = HashMap::new();
        for (row, height) in row_heights_for_sheet(conn, model_id, &sheet.id)? {
            if row < 1 {
                continue;
            }
            engine.set_row_height(index as u32, row as i32, height)?;
            sheet_heights.insert(row as i32, height);
        }
        heights.insert(sheet.id.clone(), sheet_heights);
    }
    Ok((widths, heights))
}

/// Lightweight session for a large model. This intentionally loads only
/// ordered sheet identity and custom column widths and row heights: direct
/// value edits read their small pre/post images from DuckDB and a resize
/// reads its own from these sizes, while calculation work promotes the
/// session through `ensure_hydrated`.
fn lazy_session(model_id: &str) -> DomainResult<ModelSession> {
    let record = get_model_record(model_id)?;
    let conn = open_duckdb(&record.duckdb_path)?;
    let conn = conn.lock();
    let mut sheets = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT id, name, start_row, start_column FROM sheets
         WHERE model_id = ?1 ORDER BY sheet_index",
    )?;
    let mut rows = stmt.query(duck_params![record.model_id.as_str()])?;
    while let Some(row) = rows.next()? {
        sheets.push(SheetInfo {
            id: row.get(0)?,
            name: row.get(1)?,
            start_row: row.get::<_, i64>(2)?.max(1),
            start_column: row.get::<_, i64>(3)?.max(1),
        });
    }
    if sheets.is_empty() {
        return Err(format!("Spreadsheet model {model_id} has no sheets to load.").into());
    }

    // Keep a valid engine object behind the stable trait contract. It holds
    // sheet identity and custom sizes (no cells); only a resize reads it
    // before promotion replaces it with the fully hydrated engine.
    let mut engine: Box<dyn CalcEngine> = Box::new(IronCalcEngine::new_empty()?);
    if sheets[0].name != "Sheet1" {
        engine.rename_sheet("Sheet1", &sheets[0].name)?;
    }
    for sheet in sheets.iter().skip(1) {
        engine.add_sheet(&sheet.name)?;
    }

    let (widths, heights) = load_custom_sizes(&conn, &record.model_id, &sheets, engine.as_mut())?;
    let assertion_count =
        crate::storage::spreadsheet_model::assertion_count(&conn, &record.model_id)?;
    Ok(ModelSession {
        engine,
        spilled: HashMap::new(),
        hydrated: false,
        formula_dependencies: None,
        canonical_cell_ids: cell_ids_are_canonical(&conn, &record.model_id)?,
        sheets,
        projected: HashMap::new(),
        widths,
        heights,
        undo_stack: Vec::new(),
        redo_stack: Vec::new(),
        pending_reconcile: None,
        assertion_count,
    })
}

#[cfg(test)]
pub(crate) fn install_lazy_session_for_test(
    model_id: &str,
) -> DomainResult<Arc<Mutex<ModelSession>>> {
    evict_session(model_id);
    Ok(insert_or_adopt(model_id, lazy_session(model_id)?))
}

type SharedFormulaRepairs = BTreeMap<String, BTreeMap<String, String>>;

/// Recover only the formula shape Calamine omitted in pre-revision imports.
/// Every value/formula edit is excluded by ledger history, and any structural
/// edit disables repair entirely because source-package coordinates would no
/// longer be authoritative. Widths, heights, styles, comments, sources, and
/// charts do not move cells and therefore remain compatible with repair.
fn legacy_shared_formula_repairs(model_id: &str) -> SharedFormulaRepairs {
    match needs_shared_formula_import_repair(model_id) {
        Ok(true) => {}
        Ok(false) => return BTreeMap::new(),
        Err(error) => {
            tracing::warn!(
                target: "spreadsheet",
                "could not inspect formula import revision for {model_id}: {error}"
            );
            return BTreeMap::new();
        }
    }

    let Some((package, touched_cells)) = import_repair_context(model_id, "formula") else {
        return BTreeMap::new();
    };

    let mut formulas = match super::read_xlsx_shared_formula_maps(Path::new(&package)) {
        Ok(formulas) => formulas,
        Err(error) => {
            tracing::warn!(
                target: "spreadsheet",
                "could not read shared formulas for legacy repair on {model_id}: {error}"
            );
            return BTreeMap::new();
        }
    };
    for (sheet, cell) in touched_cells {
        if let Some(sheet_formulas) = formulas.get_mut(&sheet) {
            sheet_formulas.remove(&cell);
        }
    }
    formulas
}

type NumberFormatRepairs = BTreeMap<String, BTreeMap<String, String>>;

fn legacy_number_format_repairs(model_id: &str) -> NumberFormatRepairs {
    match needs_number_format_import_repair(model_id) {
        Ok(true) => {}
        Ok(false) => return BTreeMap::new(),
        Err(error) => {
            tracing::warn!(
                target: "spreadsheet",
                "could not inspect number-format import revision for {model_id}: {error}"
            );
            return BTreeMap::new();
        }
    }
    let Some((package, touched_cells)) = import_repair_context(model_id, "number-format") else {
        return BTreeMap::new();
    };
    let mut formats = match super::read_xlsx_number_format_maps(Path::new(&package)) {
        Ok(formats) => formats,
        Err(error) => {
            tracing::warn!(
                target: "spreadsheet",
                "could not read source number formats for legacy repair on {model_id}: {error}"
            );
            return BTreeMap::new();
        }
    };
    for (sheet, cell) in touched_cells {
        if let Some(sheet_formats) = formats.get_mut(&sheet) {
            sheet_formats.remove(&cell);
        }
    }
    formats
}

fn import_repair_context(
    model_id: &str,
    repair_kind: &str,
) -> Option<(String, HashSet<(String, String)>)> {
    let package = model_source_package(model_id).unwrap_or_else(|error| {
        tracing::warn!(
            target: "spreadsheet",
            "could not locate retained source package for {model_id}: {error}"
        );
        None
    })?;
    let batches = match ledger_operation_batches(model_id) {
        Ok(batches) => batches,
        Err(error) => {
            tracing::warn!(
                target: "spreadsheet",
                "could not inspect edit history for {repair_kind} repair on {model_id}: {error}"
            );
            return None;
        }
    };
    let mut touched_cells = HashSet::new();
    for batch in batches {
        for operation in batch.operations {
            match operation {
                SpreadsheetModelOperation::SetCell { sheet, cell, .. } => {
                    touched_cells.insert((sheet, cell.trim().to_ascii_uppercase()));
                }
                SpreadsheetModelOperation::SetCells { sheet_name, cells } => {
                    touched_cells.extend(cells.into_iter().map(|cell| {
                        (
                            sheet_name.clone(),
                            cell.cell_ref.trim().to_ascii_uppercase(),
                        )
                    }));
                }
                // FillDown writes cells this walk cannot enumerate without
                // replaying the fill, so like structural ops it makes the
                // touched-set unprovable — decline the repair.
                SpreadsheetModelOperation::InsertRows { .. }
                | SpreadsheetModelOperation::DeleteRows { .. }
                | SpreadsheetModelOperation::InsertCols { .. }
                | SpreadsheetModelOperation::DeleteCols { .. }
                | SpreadsheetModelOperation::AddSheet { .. }
                | SpreadsheetModelOperation::RenameSheet { .. }
                | SpreadsheetModelOperation::DeleteSheet { .. }
                | SpreadsheetModelOperation::FillDown { .. } => return None,
                _ => {}
            }
        }
    }
    Some((package, touched_cells))
}

pub(crate) fn hydration_input_with_type(
    value_json: Option<&Value>,
    display: &str,
    formula: Option<&str>,
    value_type: Option<&str>,
) -> Option<String> {
    if let Some(formula) = formula {
        return Some(normalize_formula_input(formula));
    }
    if value_type == Some("e") {
        return value_json.and_then(Value::as_str).map(ToOwned::to_owned);
    }
    match value_json {
        Some(Value::Number(number)) => Some(number.to_string()),
        Some(Value::Bool(true)) => Some("TRUE".to_string()),
        Some(Value::Bool(false)) => Some("FALSE".to_string()),
        Some(Value::String(text)) => text_hydration_input(text),
        _ if !display.is_empty() => text_hydration_input(display),
        _ => None,
    }
}

fn text_hydration_input(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    Some(format!("'{text}"))
}

pub(crate) fn normalize_formula_input(formula: &str) -> String {
    let trimmed = formula.trim();
    if trimmed.starts_with('=') {
        trimmed.to_string()
    } else {
        format!("={trimmed}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calc::CellScalar;
    use crate::spreadsheet::ops::SpreadsheetCellEdit;
    use crate::storage::db::init_with_connection;
    use crate::storage::spreadsheet_model::{
        create_model, project_model, SpreadsheetModelCreateInput, SpreadsheetModelSheetInput,
    };
    use rusqlite::Connection;
    use std::collections::BTreeMap;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn dependency_lookup_stays_bucket_bounded_for_large_copied_formula_models() {
        let mut index = FormulaDependencyIndex::default();
        for row in 1..=50_000 {
            let mut formula = FormulaDependencyIndex::default();
            formula.precedents.push(FormulaPrecedentRange {
                sheet_index: 0,
                sheet_id: "sheet-1".to_string(),
                first_row: row,
                last_row: row,
                first_col: 2,
                last_col: 2,
            });
            index.include_formula(
                FormulaCellPosition {
                    sheet_index: 0,
                    row,
                    col: 4,
                },
                formula,
            );
        }
        index.compact();

        let edited = FormulaCellPosition {
            sheet_index: 0,
            row: 25_123,
            col: 2,
        };
        let level = DependencyLevel::new([edited]);
        assert!(
            index.candidate_edges(&level).len() <= DEPENDENCY_ROW_BUCKET_SIZE as usize,
            "one point edit should inspect one row bucket, not all 50k edges"
        );
        let dependent = FormulaCellPosition {
            sheet_index: 0,
            row: 25_123,
            col: 4,
        };
        assert_eq!(index.affected_formulas(&[edited]), Some(vec![dependent]));

        let sheets = vec![SheetInfo {
            id: "sheet-1".to_string(),
            name: "Sheet1".to_string(),
            start_row: 1,
            start_column: 1,
        }];
        assert_eq!(
            index.precedents_for_formulas(&[dependent], &sheets),
            vec![FormulaPrecedentRange {
                sheet_index: 0,
                sheet_id: "sheet-1".to_string(),
                first_row: 25_123,
                last_row: 25_123,
                first_col: 2,
                last_col: 2,
            }]
        );
    }

    /// The definition the closure must equal: test every edge against every
    /// reached cell until a pass finds nothing new.
    fn brute_force_closure(
        index: &FormulaDependencyIndex,
        edited: &[FormulaCellPosition],
    ) -> Vec<FormulaCellPosition> {
        let mut affected = std::collections::BTreeSet::new();
        loop {
            let reached = edited.iter().chain(&affected).copied().collect::<Vec<_>>();
            let before = affected.len();
            for edge in &index.edges {
                if reached.iter().any(|cell| {
                    cell.sheet_index == edge.precedent_sheet_index
                        && (edge.first_row..=edge.last_row).contains(&cell.row)
                        && (edge.first_col..=edge.last_col).contains(&cell.col)
                }) {
                    affected.insert(edge.dependent);
                }
            }
            if affected.len() == before {
                return affected.into_iter().collect();
            }
        }
    }

    #[test]
    fn downstream_closure_equals_brute_force_on_random_graphs() {
        /// SplitMix64: seeded, so a failure names a graph that repeats.
        struct Random {
            state: u64,
            /// A small sheet links most formulas and closes cycles.
            rows: i32,
        }
        impl Random {
            fn below(&mut self, bound: i32) -> i32 {
                self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
                let mut value = self.state;
                value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                ((value ^ (value >> 31)) % bound as u64) as i32
            }

            /// Rows and columns cross bucket edges (128 rows, 16 columns).
            fn cell(&mut self) -> FormulaCellPosition {
                FormulaCellPosition {
                    sheet_index: self.below(3) as usize,
                    row: 1 + self.below(self.rows),
                    col: 1 + self.below(20),
                }
            }
        }

        let (mut broad, mut cycles, mut widest) = (0, 0, 0);
        for seed in 0..400 {
            let mut random = Random {
                state: seed,
                rows: if seed % 2 == 0 { 300 } else { 8 },
            };
            let mut index = FormulaDependencyIndex::default();
            for _ in 0..1 + random.below(149) {
                let dependent = random.cell();
                let mut formula = FormulaDependencyIndex::default();
                for _ in 0..1 + random.below(3) {
                    let first = random.cell();
                    let (rows, columns) = match random.below(20) {
                        0..=12 => (0, 0),
                        13..=17 => (random.below(40), random.below(4)),
                        18 => (1_048_576 - first.row, 0),
                        _ => (random.below(3), 16_384 - first.col),
                    };
                    formula.precedents.push(FormulaPrecedentRange {
                        sheet_index: first.sheet_index,
                        sheet_id: format!("sheet-{}", first.sheet_index),
                        first_row: first.row,
                        last_row: first.row + rows,
                        first_col: first.col,
                        last_col: first.col + columns,
                    });
                }
                index.include_formula(dependent, formula);
            }
            let edited = (0..1 + random.below(12))
                .map(|_| random.cell())
                .collect::<Vec<_>>();
            let expected = brute_force_closure(&index, &edited);
            assert_eq!(index.downstream_closure(&edited), expected, "seed {seed}");

            broad += index.broad_edges.len();
            widest = widest.max(expected.len());
            cycles += usize::from(
                expected
                    .iter()
                    .any(|cell| brute_force_closure(&index, &[*cell]).contains(cell)),
            );
        }
        // The graphs must hold the shapes this test exists for.
        assert!(broad > 100, "{broad} broad edges");
        assert!(cycles > 20, "{cycles} graphs with a reached cycle");
        assert!(widest > 50, "widest closure {widest}");
    }

    fn text_trap_model(dir: &std::path::Path) -> String {
        create_model(
            dir,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Hydration model".to_string(),
                source_path: None,
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Sheet1".to_string(),
                    rows: vec![
                        vec!["10%".to_string(), "100".to_string()],
                        vec!["1,234".to_string(), String::new()],
                        vec!["$5".to_string(), String::new()],
                        vec!["1E5".to_string(), "-4.5".to_string()],
                        vec!["+5".to_string(), String::new()],
                    ],
                    formulas: BTreeMap::from([("B2".to_string(), "=B1*2".to_string())]),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id
    }

    /// Corrupts a stored display like a stale import cache would, so the
    /// next hydration deterministically finds divergence to reconcile.
    fn corrupt_display(model_id: &str, cell_ref: &str) {
        let record = crate::storage::spreadsheet_model::get_model_record(model_id).unwrap();
        let conn = open_duckdb(&record.duckdb_path).unwrap();
        let conn = conn.lock();
        conn.execute(
            "UPDATE cells SET display_value = '999' WHERE model_id = ?1 AND cell_ref = ?2",
            duck_params![model_id, cell_ref],
        )
        .unwrap();
    }

    fn legacy_shared_formula_model(dir: &std::path::Path) -> String {
        let source = dir.join("legacy-shared-formulas.xlsx");
        let file = std::fs::File::create(&source).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for (name, xml) in [
            (
                "xl/workbook.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Tutorial 8" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row r="1"><c r="D1"><v>2020</v></c><c r="E1"><f t="shared" ref="E1:F1" si="0">D1+1</f><v>2021</v></c><c r="F1"><f t="shared" si="0"/><v>2022</v></c></row></sheetData></worksheet>"#,
            ),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();

        let model_id = create_model(
            dir,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Legacy shared formulas".to_string(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Tutorial 8".to_string(),
                    rows: vec![vec![
                        "2020".to_string(),
                        "2021".to_string(),
                        "2022".to_string(),
                    ]],
                    // This is the pre-fix Calamine result: the master is
                    // present, but the shared follower F1 is absent.
                    formulas: BTreeMap::from([("E1".to_string(), "=D1+1".to_string())]),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(4),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;

        // Simulate an import event written before formulaImportRevision was
        // introduced. Editing history and the retained package stay real.
        crate::storage::db::with_db(|conn| {
            let payload: String = conn.query_row(
                "SELECT payload_json FROM spreadsheet_model_events
                 WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'",
                rusqlite::params![model_id.as_str()],
                |row| row.get(0),
            )?;
            let mut payload: Value = serde_json::from_str(&payload)?;
            payload
                .as_object_mut()
                .expect("import payload is an object")
                .remove("formulaImportRevision");
            conn.execute(
                "UPDATE spreadsheet_model_events SET payload_json = ?2
                 WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'",
                rusqlite::params![model_id.as_str(), serde_json::to_string(&payload)?],
            )?;
            Ok(())
        })
        .unwrap();
        model_id
    }

    fn legacy_number_format_model(dir: &std::path::Path) -> String {
        let source = dir.join("legacy-number-formats.xlsx");
        let file = std::fs::File::create(&source).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for (name, xml) in [
            (
                "xl/workbook.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Inputs" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/styles.xml",
                r#"<styleSheet><numFmts count="1"><numFmt numFmtId="164" formatCode="0.0%"/></numFmts><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="164"/></cellXfs></styleSheet>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row r="1"><c r="A1" s="1"><v>0.07</v></c></row></sheetData></worksheet>"#,
            ),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();

        let model_id = create_model(
            dir,
            SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Legacy number formats".to_string(),
                source_path: Some(source.to_string_lossy().into_owned()),
                format: "xlsx".to_string(),
                sheets: vec![SpreadsheetModelSheetInput {
                    name: "Inputs".to_string(),
                    rows: vec![vec!["0.07".to_string()]],
                    formulas: BTreeMap::new(),
                    number_formats: BTreeMap::new(),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: Vec::new(),
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap()
        .model_id;
        crate::storage::db::with_db(|conn| {
            let payload: String = conn.query_row(
                "SELECT payload_json FROM spreadsheet_model_events
                 WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'",
                rusqlite::params![model_id.as_str()],
                |row| row.get(0),
            )?;
            let mut payload: Value = serde_json::from_str(&payload)?;
            payload
                .as_object_mut()
                .expect("import payload is an object")
                .remove("numberFormatImportRevision");
            conn.execute(
                "UPDATE spreadsheet_model_events SET payload_json = ?2
                 WHERE model_id = ?1 AND event_type = 'spreadsheet_model.imported'",
                rusqlite::params![model_id.as_str(), serde_json::to_string(&payload)?],
            )?;
            Ok(())
        })
        .unwrap();
        model_id
    }

    #[test]
    fn hydration_repairs_untouched_legacy_shared_formula_followers() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = legacy_shared_formula_model(dir.path());

        let outcome = warm_session(&model_id).unwrap();
        assert!(outcome.is_some(), "the formula repair must be reconciled");
        let projection = project_model(&model_id, None).unwrap();
        assert_eq!(
            projection.sheets[0].formulas.get("F1").map(String::as_str),
            Some("=E1+1")
        );
        assert_eq!(projection.sheets[0].rows[0][2], "2022");

        evict_session(&model_id);
    }

    #[test]
    fn hydration_repairs_untouched_legacy_number_formats() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = legacy_number_format_model(dir.path());

        evict_session(&model_id);
        let reconcile = warm_session(&model_id).unwrap();
        assert!(
            reconcile.is_some(),
            "format repair should reconcile projection"
        );
        let result = crate::storage::spreadsheet_model::query_model(
            &model_id,
            "SELECT display_value, number_format FROM cells WHERE cell_ref = 'A1'",
            1,
        )
        .unwrap();
        assert_eq!(result.rows[0][0], Value::String("7.0%".to_string()));
        assert_eq!(result.rows[0][1], Value::String("0.0%".to_string()));
    }

    #[test]
    fn hydration_does_not_repair_a_legacy_shared_cell_with_edit_history() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = legacy_shared_formula_model(dir.path());

        // A legacy single-operation event is enough to establish that F1
        // belongs to the user, even though its current value matches the
        // source cache. Repair must fail closed and preserve the constant.
        crate::storage::db::with_db(|conn| {
            conn.execute(
                "INSERT INTO spreadsheet_model_events (
                    id, model_id, session_id, sequence, event_type, actor,
                    payload_json, snapshot_id, created_at
                 ) VALUES (?1, ?2, NULL, 2, 'spreadsheet_model.operation_applied',
                    'user', ?3, NULL, ?4)",
                rusqlite::params![
                    "legacy_touch_f1",
                    model_id.as_str(),
                    serde_json::json!({
                        "type": "set_cell",
                        "sheet": "Tutorial 8",
                        "cell": "F1",
                        "value": 2022
                    })
                    .to_string(),
                    chrono::Utc::now().to_rfc3339(),
                ],
            )?;
            Ok(())
        })
        .unwrap();

        // Other imported formula cells may reconcile their cached value
        // types; only F1's authority boundary matters here.
        let _ = warm_session(&model_id).unwrap();
        let projection = project_model(&model_id, None).unwrap();
        assert!(!projection.sheets[0].formulas.contains_key("F1"));
        assert_eq!(projection.sheets[0].rows[0][2], "2022");

        evict_session(&model_id);
    }

    /// Two first-touch callers race hydration (`session_for` hydrates
    /// outside the registry lock): both hydrate, one loses the insert. The
    /// loser's hydration already committed its reconcile (ledger event +
    /// projection write) and stashed the outcome; the survivor must adopt
    /// the stash, or the committed reconcile is never emitted and the grid
    /// keeps stale displays.
    #[test]
    fn racing_hydration_transfers_pending_reconcile_to_survivor() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = text_trap_model(dir.path());
        corrupt_display(&model_id, "B2");

        // The loser hydrates first: repairs the projection, stashes the outcome.
        let loser = hydrate(&model_id).unwrap();
        assert!(loser.pending_reconcile.is_some());
        // The winner hydrates the repaired projection: nothing to reconcile.
        let winner = hydrate(&model_id).unwrap();
        assert!(winner.pending_reconcile.is_none());

        // The winner's insert lands first; the loser's stash must transfer.
        let survivor = insert_or_adopt(&model_id, winner);
        let resolved = insert_or_adopt(&model_id, loser);
        assert!(Arc::ptr_eq(&survivor, &resolved));

        // Drained exactly once through the normal command path.
        assert!(crate::spreadsheet::take_pending_reconcile(&model_id).is_some());
        assert!(crate::spreadsheet::take_pending_reconcile(&model_id).is_none());

        evict_session(&model_id);
    }

    /// The survivor's own un-drained stash wins the race: a clean racer's
    /// discarded session must not clobber it.
    #[test]
    fn racing_hydration_keeps_survivors_own_reconcile() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = text_trap_model(dir.path());
        corrupt_display(&model_id, "B2");

        let with_reconcile = hydrate(&model_id).unwrap();
        let clean = hydrate(&model_id).unwrap();
        let survivor = insert_or_adopt(&model_id, with_reconcile);
        let resolved = insert_or_adopt(&model_id, clean);
        assert!(Arc::ptr_eq(&survivor, &resolved));
        assert!(survivor.lock().pending_reconcile.is_some());

        evict_session(&model_id);
    }

    /// The hydration text trap: `set_input` parses like user typing, so
    /// numeric-looking TEXT ("10%", "1,234", "$5") must be quote-prefixed to
    /// stay text, while plain numerals stay numbers and formulas compute.
    #[test]
    fn hydration_keeps_numeric_looking_text_as_text() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = text_trap_model(dir.path());

        let session = session_for(&model_id).unwrap();
        let session = session.lock();
        assert_eq!(
            session.engine.cell_value(0, 1, 1).unwrap(),
            CellScalar::Text("10%".to_string())
        );
        assert_eq!(
            session.engine.cell_value(0, 2, 1).unwrap(),
            CellScalar::Text("1,234".to_string())
        );
        assert_eq!(
            session.engine.cell_value(0, 3, 1).unwrap(),
            CellScalar::Text("$5".to_string())
        );
        // Exponent forms and leading '+' are not plain numerals: "1E5" must
        // not rehydrate as 100000, "+5" must not rehydrate as 5.
        assert_eq!(
            session.engine.cell_value(0, 4, 1).unwrap(),
            CellScalar::Text("1E5".to_string())
        );
        assert_eq!(
            session.engine.cell_value(0, 5, 1).unwrap(),
            CellScalar::Text("+5".to_string())
        );
        // Plain numerals stay numbers so imported models keep computing.
        assert_eq!(
            session.engine.cell_value(0, 1, 2).unwrap(),
            CellScalar::Number(100.0)
        );
        assert_eq!(
            session.engine.cell_value(0, 2, 2).unwrap(),
            CellScalar::Number(200.0)
        );
        assert_eq!(
            session.engine.cell_value(0, 4, 2).unwrap(),
            CellScalar::Number(-4.5)
        );

        evict_session(&model_id);
    }

    /// Style-model continuation: custom column widths persist in the
    /// column_widths projection and hydration re-applies them, so a resize
    /// survives session eviction and app restart.
    #[test]
    fn hydration_restores_column_widths_after_evict() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = text_trap_model(dir.path());

        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetColumnWidth {
                sheet_name: "Sheet1".to_string(),
                col: 2,
                width: 240.0,
            }],
        )
        .unwrap();

        evict_session(&model_id);
        let session = session_for(&model_id).unwrap();
        let session = session.lock();
        assert_eq!(session.engine.column_width(0, 2).unwrap(), 240.0);
        assert_eq!(session.engine.column_widths(0).unwrap(), vec![(2, 240.0)]);
        // The widths mirror hydrates too, so the first post-restart diff
        // does not fabricate width deltas.
        let sheet_id = session.sheets[0].id.clone();
        assert_eq!(
            session.widths.get(&sheet_id),
            Some(&HashMap::from([(2, 240.0)]))
        );
        drop(session);

        evict_session(&model_id);
    }

    /// Style-model continuation, row axis: custom row heights persist in
    /// the row_heights projection and hydration re-applies them, so a
    /// resize survives session eviction and app restart.
    #[test]
    fn hydration_restores_row_heights_after_evict() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = text_trap_model(dir.path());

        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetRowHeight {
                sheet_name: "Sheet1".to_string(),
                row: 3,
                height: 64.0,
            }],
        )
        .unwrap();

        evict_session(&model_id);
        let session = session_for(&model_id).unwrap();
        let session = session.lock();
        assert_eq!(session.engine.row_height(0, 3).unwrap(), 64.0);
        assert_eq!(session.engine.row_heights(0).unwrap(), vec![(3, 64.0)]);
        // The heights mirror hydrates too, so the first post-restart diff
        // does not fabricate height deltas.
        let sheet_id = session.sheets[0].id.clone();
        assert_eq!(
            session.heights.get(&sheet_id),
            Some(&HashMap::from([(3, 64.0)]))
        );
        drop(session);

        evict_session(&model_id);
    }

    /// The hydration format trap (style-model milestone): typing "10%"
    /// stores the number 0.1 plus a percent format. The projection persists
    /// the format, and hydration must re-apply it after feeding the raw
    /// numeric value — otherwise the cell shows "0.1" after evict/restart.
    #[test]
    fn hydration_restores_number_formats_after_evict() {
        let _ = init_with_connection(Connection::open_in_memory().unwrap());
        let dir = tempdir().unwrap();
        let model_id = text_trap_model(dir.path());

        // Type formatted values through the real edit path: percent,
        // currency-with-thousands, and an ISO date.
        crate::spreadsheet::apply_operations(
            &model_id,
            "user",
            vec![SpreadsheetModelOperation::SetCells {
                sheet_name: "Sheet1".to_string(),
                cells: vec![
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "C1".to_string(),
                        value: Some(Value::String("10%".to_string())),
                        formula: None,
                        number_format: None,
                    },
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "C2".to_string(),
                        value: Some(Value::String("$1,234".to_string())),
                        formula: None,
                        number_format: None,
                    },
                    SpreadsheetCellEdit {
                        cached_value_type: None,
                        cell_ref: "C3".to_string(),
                        value: Some(Value::String("2026-07-06".to_string())),
                        formula: None,
                        number_format: None,
                    },
                ],
            }],
        )
        .unwrap();

        evict_session(&model_id);
        let session = session_for(&model_id).unwrap();
        let session = session.lock();

        // Values rehydrate as numbers (they keep computing)...
        assert_eq!(
            session.engine.cell_value(0, 1, 3).unwrap(),
            CellScalar::Number(0.1)
        );
        assert_eq!(
            session.engine.cell_value(0, 2, 3).unwrap(),
            CellScalar::Number(1234.0)
        );
        // ...and the persisted formats restore the display.
        assert_eq!(session.engine.formatted_value(0, 1, 3).unwrap(), "10%");
        assert_eq!(session.engine.formatted_value(0, 2, 3).unwrap(), "$1,234");
        assert_eq!(
            session.engine.formatted_value(0, 3, 3).unwrap(),
            "2026-07-06"
        );
        drop(session);

        evict_session(&model_id);
    }
}
