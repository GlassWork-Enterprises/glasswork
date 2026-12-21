//! Recalc throughput bench for the `CalcEngine` boundary.
//!
//! Synthetic model: 100 columns x 1000 rows on one sheet. Row 1 holds
//! numeric inputs; every cell below references the cell directly above
//! (`=A1*1.01` style), giving 100 independent dependency chains and
//! 99,900 formulas total.
//!
//! Measured scenarios:
//!   (a) full `evaluate()` from a freshly built, unevaluated model
//!   (b) a single-input change followed by full re-`evaluate()`
//!   (c) the same change followed by dirty evaluation of its 999-formula chain
//!
//! Run manually — this bench is NOT wired into CI gates:
//!   cargo bench --bench recalc_bench -- --quick
//!
//! Cells/sec is printed once per scenario before the criterion runs, and
//! criterion's `Throughput::Elements` reports element throughput as well.

use std::time::Instant;

use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};

use glasswork_lib::calc::{CalcCell, CalcEngine, CellScalar, IronCalcEngine};

const COLS: i32 = 100;
const ROWS: i32 = 1000;
const FORMULA_CELLS: u64 = (COLS as u64) * (ROWS as u64 - 1);

fn first_chain() -> Vec<CalcCell> {
    (2..=ROWS).map(|row| CalcCell::new(0, row, 1)).collect()
}

/// 1-based spreadsheet column label (1 -> "A", 27 -> "AA").
fn column_label(index: i32) -> String {
    let mut number = index;
    let mut label = String::new();
    while number > 0 {
        let remainder = ((number - 1) % 26) as u8;
        label.insert(0, (b'A' + remainder) as char);
        number = (number - 1) / 26;
    }
    label
}

/// Builds the synthetic model through the `CalcEngine` trait, without
/// evaluating it, so a full `evaluate()` can be timed from a cold start.
fn build_unevaluated_model() -> IronCalcEngine {
    let mut engine = IronCalcEngine::new_empty().expect("create engine");
    for col in 1..=COLS {
        let label = column_label(col);
        engine.set_input(0, 1, col, "100").expect("set input");
        for row in 2..=ROWS {
            engine
                .set_input(0, row, col, &format!("={label}{}*1.01", row - 1))
                .expect("set formula");
        }
    }
    engine
}

fn assert_model_evaluated(engine: &IronCalcEngine) {
    // Row 2 of column A must be 100 * 1.01 — guards against benching a
    // model that silently failed to evaluate.
    match engine.cell_value(0, 2, 1).expect("read A2") {
        CellScalar::Number(value) => assert!((value - 101.0).abs() < 1e-9),
        other => panic!("expected numeric A2 after evaluate, got {other:?}"),
    }
}

fn print_one_shot_throughput() {
    let mut engine = build_unevaluated_model();
    let start = Instant::now();
    engine.evaluate();
    let full = start.elapsed();
    assert_model_evaluated(&engine);
    println!(
        "recalc_bench: full evaluate of {FORMULA_CELLS} formulas took {full:.2?} \
         ({:.0} cells/sec)",
        FORMULA_CELLS as f64 / full.as_secs_f64()
    );

    engine.set_input(0, 1, 1, "200").expect("change input");
    let start = Instant::now();
    engine.evaluate();
    let incremental = start.elapsed();
    println!(
        "recalc_bench: single-input change + re-evaluate took {incremental:.2?} \
         ({:.0} cells/sec against the full {FORMULA_CELLS}-formula model)",
        FORMULA_CELLS as f64 / incremental.as_secs_f64()
    );

    engine.set_input(0, 1, 1, "300").expect("change input");
    let dirty_cells = first_chain();
    let start = Instant::now();
    engine.evaluate_dirty(&dirty_cells);
    let dirty = start.elapsed();
    println!(
        "recalc_bench: dirty evaluate of {} formulas took {dirty:.2?} ({:.0} cells/sec)",
        dirty_cells.len(),
        dirty_cells.len() as f64 / dirty.as_secs_f64()
    );
}

fn recalc_benches(c: &mut Criterion) {
    print_one_shot_throughput();

    let mut group = c.benchmark_group("recalc");
    // Model construction dominates wall time; keep sample counts small so a
    // manual run finishes in minutes.
    group.sample_size(10);
    group.throughput(Throughput::Elements(FORMULA_CELLS));

    group.bench_function("full_evaluate_99900_formulas", |b| {
        b.iter_batched(
            build_unevaluated_model,
            |mut engine| {
                engine.evaluate();
                engine
            },
            BatchSize::PerIteration,
        )
    });

    group.bench_function("single_input_change_reevaluate", |b| {
        let mut engine = build_unevaluated_model();
        engine.evaluate();
        assert_model_evaluated(&engine);
        let mut toggle = false;
        b.iter(|| {
            toggle = !toggle;
            let value = if toggle { "101" } else { "100" };
            engine.set_input(0, 1, 1, value).expect("change input");
            engine.evaluate();
        })
    });

    group.throughput(Throughput::Elements((ROWS - 1) as u64));
    group.bench_function("single_input_change_dirty_chain", |b| {
        let mut engine = build_unevaluated_model();
        engine.evaluate();
        assert_model_evaluated(&engine);
        let dirty_cells = first_chain();
        let mut toggle = false;
        b.iter(|| {
            toggle = !toggle;
            let value = if toggle { "101" } else { "100" };
            engine.set_input(0, 1, 1, value).expect("change input");
            engine.evaluate_dirty(&dirty_cells);
        })
    });

    group.finish();
}

criterion_group!(benches, recalc_benches);
criterion_main!(benches);
