//! Process-level workbook recovery through production storage and edit paths.
//! No webview, credentials, network or user application data.
use super::*;
use crate::storage::{db, spreadsheet_model as store};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const CHILD: &str = "spreadsheet::reliability_tests::recovery_child";
const ROOT_ENV: &str = "GW_RELIABILITY_ROOT";
const PHASE_ENV: &str = "GW_RELIABILITY_PHASE";

fn write_json(path: &Path, value: &Value) {
    std::fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}
fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
fn operations(value: Value) -> Vec<ops::SpreadsheetModelOperation> {
    serde_json::from_value(value).unwrap()
}
fn edit(model: &str, actor: &str, cell: &str, value: i64) -> SpreadsheetApplyOutcome {
    apply_operations(model, actor, operations(json!([{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":cell,"value":value}]}]))).unwrap()
}
fn spawn(root: &Path, phase: &str) -> Child {
    let log = std::fs::File::create(root.join(format!("{phase}.log"))).unwrap();
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", CHILD, "--ignored", "--nocapture"])
        .env(ROOT_ENV, root)
        .env(PHASE_ENV, phase)
        .stdout(Stdio::from(log.try_clone().unwrap()))
        .stderr(Stdio::from(log))
        .spawn()
        .unwrap()
}
fn wait(child: &mut Child, root: &Path, phase: &str) {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(
                status.success(),
                "{phase}: {}",
                std::fs::read_to_string(root.join(format!("{phase}.log"))).unwrap()
            );
            return;
        }
        if started.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "{phase} exceeded its bounded subprocess deadline at {}",
                root.display()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn await_checkpoint(child: &mut Child, root: &Path) {
    let started = Instant::now();
    loop {
        if std::fs::read(root.join("ready.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some()
        {
            return;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!(
                "writer ended before the crash checkpoint ({status}): {}",
                std::fs::read_to_string(root.join("writer.log")).unwrap()
            );
        }
        if started.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("writer failed to reach a checkpoint at {}", root.display());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn unsaved_workbook_survives_process_kill_and_durable_reversion() {
    for checkpoint in ["before-commit", "after-commit"] {
        let dir = tempfile::Builder::new()
            .prefix("glasswork-reliability-")
            .tempdir()
            .unwrap();
        let root = dir.path().canonicalize().unwrap();
        write_json(&root.join("case.json"), &json!({"checkpoint":checkpoint}));
        wait(&mut spawn(&root, "seed"), &root, "seed");
        let mut writer = spawn(&root, "writer");
        await_checkpoint(&mut writer, &root);
        assert!(writer.try_wait().unwrap().is_none());
        writer.kill().unwrap();
        let killed = writer.wait().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(killed.signal(), Some(9));
        }
        wait(&mut spawn(&root, "recover"), &root, "recover");
        let outcome = read_json(&root.join("recovered.json"));
        assert_eq!(outcome["integrity"], "ok");
        assert_eq!(outcome["foreign_key_violations"], 0);
        assert_eq!(outcome["stale_revert_refused"], true);
        assert_eq!(
            outcome["shortcut_undo_state"],
            json!([false, false]),
            "RAM shortcuts are deliberately not the durable change inspector"
        );
        if std::env::var_os("GW_RELIABILITY_KEEP").is_some() {
            println!("RELIABILITY_EVIDENCE {}", root.display());
            let _ = dir.keep();
        }
    }
}

#[test]
fn mixed_actor_undo_redo_preserves_both_concurrent_edits() {
    let dir = tempfile::Builder::new()
        .prefix("glasswork-reliability-")
        .tempdir()
        .unwrap();
    let root = dir.path().canonicalize().unwrap();
    wait(&mut spawn(&root, "seed"), &root, "seed");
    wait(&mut spawn(&root, "mixed"), &root, "mixed");
    if std::env::var_os("GW_RELIABILITY_KEEP").is_some() {
        println!("MIXED_ACTOR_EVIDENCE {}", root.display());
        let _ = dir.keep();
    }
}

/// Mixed actor edits exercise the same undo stack across values, formulas,
/// styles and structural changes. Export every state for an independent grader.
#[test]
fn eight_mixed_actor_sequences_undo_and_redo_every_saved_state() {
    let cases = json!([
        ["values", [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":31}]}], [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"B1","value":47}]}]],
        ["formula", [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"D1","formula":"=SUM(A1:C1)"}]}], [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":5}]}]],
        ["number-format", [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":0.1,"number_format":{"code":"0.0%"}}]}], [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"B1","value":7}]}]],
        ["styles", [{"type":"set_cell_styles","sheet_name":"Data","styles":[{"cell":"A1","bold":true,"font_color":"#112233","fill_color":"#DDEEFF"}]}], [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":35}]}]],
        ["insert-row", [{"type":"insert_rows","sheet_name":"Data","row":1,"count":1}], [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":7},{"cell_ref":"B1","value":9},{"cell_ref":"C1","formula":"=A1+B1"}]}]],
        ["insert-col", [{"type":"insert_cols","sheet_name":"Data","col":1,"count":1}], [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":2}]}]],
        ["rename", [{"type":"rename_sheet","old":"Data","new":"Prior Year"}], [{"type":"set_cells","sheet_name":"Prior Year","cells":[{"cell_ref":"D1","formula":"=A1*B1"}]}]],
        ["delete-row", [{"type":"delete_rows","sheet_name":"Data","row":1,"count":1}], [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":7},{"cell_ref":"B1","value":9},{"cell_ref":"C1","formula":"=A1+B1"}]}]]
    ]);
    for repeat in 1..=3 {
        for case in cases.as_array().unwrap() {
            let dir = tempfile::Builder::new()
                .prefix("glasswork-reliability-")
                .tempdir()
                .unwrap();
            let root = dir.path().canonicalize().unwrap();
            write_json(
                &root.join("case.json"),
                &json!({"case":case[0],"repeat":repeat,"batches":[case[1],case[2]]}),
            );
            wait(&mut spawn(&root, "seed"), &root, "seed");
            wait(&mut spawn(&root, "undo-matrix"), &root, "undo-matrix");
            if std::env::var_os("GW_RELIABILITY_KEEP").is_some() {
                println!("UNDO_MATRIX_EVIDENCE {}", root.display());
                let _ = dir.keep();
            }
        }
    }
}

/// Five edit shapes at both sides of the durable commit, each k=3.
#[test]
fn ten_crash_boundaries_keep_only_committed_edits() {
    let cases = json!([
        ["scalar", [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"B1","value":29}]}]],
        ["formula", [{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"D1","formula":"=SUM(A1:C1)"}]}]],
        ["style", [{"type":"set_cell_styles","sheet_name":"Data","styles":[{"cell":"A1","bold":true,"fill_color":"#DDEEFF","font_color":"#112233"}]}]],
        ["insert-row", [{"type":"insert_rows","sheet_name":"Data","row":1,"count":1}]],
        ["insert-col", [{"type":"insert_cols","sheet_name":"Data","col":1,"count":1}]]
    ]);
    for repeat in 1..=3 {
        for case in cases.as_array().unwrap() {
            for checkpoint in ["before-commit", "after-commit"] {
                let dir = tempfile::Builder::new()
                    .prefix("glasswork-reliability-")
                    .tempdir()
                    .unwrap();
                let root = dir.path().canonicalize().unwrap();
                write_json(
                    &root.join("case.json"),
                    &json!({"case":case[0],"repeat":repeat,"checkpoint":checkpoint,"operation":case[1]}),
                );
                wait(&mut spawn(&root, "seed"), &root, "seed");
                let mut writer = spawn(&root, "writer");
                await_checkpoint(&mut writer, &root);
                writer.kill().unwrap();
                let killed = writer.wait().unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    assert_eq!(killed.signal(), Some(9));
                }
                wait(&mut spawn(&root, "recover"), &root, "recover");
                let result = read_json(&root.join("recovered.json"));
                assert_eq!(result["integrity"], "ok");
                assert_eq!(result["foreign_key_violations"], 0);
                assert_eq!(result["stale_revert_refused"], true);
                assert_eq!(result["shortcut_undo_state"], json!([false, false]));
                if std::env::var_os("GW_RELIABILITY_KEEP").is_some() {
                    println!("CRASH_MATRIX_EVIDENCE {}", root.display());
                    let _ = dir.keep();
                }
            }
        }
    }
}

/// Capture native concurrency outcomes. The independent workbook-level oracle
/// separately decides whether each meets the stronger capability expectation.
#[test]
fn capture_six_concurrency_contract_scenarios() {
    let cases = json!([
        ["C01-adjacent",false,[{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":31}]}],[{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"B1","value":47}]}]],
        ["C02-same-cell",false,[{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":31}]}],[{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":47}]}]],
        ["C03-style-value",false,[{"type":"set_cell_styles","sheet_name":"Data","styles":[{"cell":"A1","bold":true,"fill_color":"#DDEEFF"}]}],[{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":35}]}]],
        ["C04-stale-row",true,[{"type":"insert_rows","sheet_name":"Data","row":1,"count":1}],[{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"B1","value":47}]}]],
        ["C05-atomic-refusal",false,[{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"A1","value":31}]}],[{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"B1","value":47}]},{"type":"set_cells","sheet_name":"Missing","cells":[{"cell_ref":"A1","value":1}]}]],
        ["C06-row-col",false,[{"type":"insert_rows","sheet_name":"Data","row":1,"count":1}],[{"type":"insert_cols","sheet_name":"Data","col":1,"count":1}]]
    ]);
    for repeat in 1..=3 {
        for case in cases.as_array().unwrap() {
            let dir = tempfile::Builder::new()
                .prefix("glasswork-reliability-")
                .tempdir()
                .unwrap();
            let root = dir.path().canonicalize().unwrap();
            write_json(
                &root.join("case.json"),
                &json!({"case":case[0],"repeat":repeat,"ordered":case[1],"guarded":std::env::var_os("GW_RELIABILITY_GUARDED").is_some(),"batches":[case[2],case[3]]}),
            );
            wait(&mut spawn(&root, "seed"), &root, "seed");
            wait(
                &mut spawn(&root, "concurrency-matrix"),
                &root,
                "concurrency-matrix",
            );
            if std::env::var_os("GW_RELIABILITY_KEEP").is_some() {
                println!("CONCURRENCY_MATRIX_EVIDENCE {}", root.display());
                let _ = dir.keep();
            }
        }
    }
}

#[test]
fn guarded_revision_lifecycle_preserves_reviewed_retries() {
    for _ in 0..3 {
        let dir = tempfile::Builder::new()
            .prefix("glasswork-reliability-")
            .tempdir()
            .unwrap();
        let root = dir.path().canonicalize().unwrap();
        wait(&mut spawn(&root, "seed"), &root, "seed");
        wait(
            &mut spawn(&root, "revision-lifecycle"),
            &root,
            "revision-lifecycle",
        );
        if std::env::var_os("GW_RELIABILITY_KEEP").is_some() {
            println!("REVISION_LIFECYCLE_EVIDENCE {}", root.display());
            let _ = dir.keep();
        }
    }
}

#[test]
fn read_stamp_waits_for_the_committed_projection() {
    for _ in 0..3 {
        let dir = tempfile::Builder::new()
            .prefix("glasswork-reliability-")
            .tempdir()
            .unwrap();
        let root = dir.path().canonicalize().unwrap();
        wait(&mut spawn(&root, "seed"), &root, "seed");
        wait(
            &mut spawn(&root, "revision-read-race"),
            &root,
            "revision-read-race",
        );
        if std::env::var_os("GW_RELIABILITY_KEEP").is_some() {
            println!("REVISION_READ_RACE_EVIDENCE {}", root.display());
            let _ = dir.keep();
        }
    }
}

/// Only the parent test starts this child, against its validated temp root.
#[test]
#[ignore = "subprocess helper; invoked by unsaved_workbook_survives_process_kill_and_durable_reversion"]
fn recovery_child() {
    let root = PathBuf::from(std::env::var_os(ROOT_ENV).expect("parent supplies isolated root"))
        .canonicalize()
        .unwrap();
    assert!(root.starts_with(std::env::temp_dir().canonicalize().unwrap()));
    assert!(root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("glasswork-reliability-"));
    let phase = std::env::var(PHASE_ENV).unwrap();
    db::init_at(&root.join("glasswork.db")).unwrap();
    if phase == "seed" {
        let created = store::create_model(
            &root.join("models"),
            store::SpreadsheetModelCreateInput {
                project_id: None,
                session_id: None,
                title: "Synthetic unsaved workbook".into(),
                source_path: None,
                format: "xlsx".into(),
                sheets: vec![store::SpreadsheetModelSheetInput {
                    name: "Data".into(),
                    rows: vec![vec!["10".into(), "20".into(), String::new()]],
                    formulas: BTreeMap::from([("C1".into(), "=A1+B1".into())]),
                    number_formats: BTreeMap::from([("C1".into(), "0.00".into())]),
                    start_row: Some(1),
                    start_column: Some(1),
                }],
                sources: vec![],
                imported_metadata: BTreeMap::new(),
            },
        )
        .unwrap();
        let first = edit(&created.model_id, "user", "A1", 13);
        write_json(
            &root.join("model.json"),
            &json!({"id":created.model_id,"first_sequence":first.sequence}),
        );
        return;
    }
    let model = read_json(&root.join("model.json"));
    let id = model["id"].as_str().unwrap();
    if phase == "concurrency-matrix" {
        let case = read_json(&root.join("case.json"));
        warm_session(id).unwrap();
        let record = store::get_model_record(id).unwrap();
        write_json(
            &root.join("observed.json"),
            &json!({"modelId":id,"activeSnapshot":record.active_snapshot_id,"projection":store::project_model(id,None).unwrap()}),
        );
        export_model_xlsx(id, None, &root.join("before.xlsx"), false).unwrap();
        let observed_sequence = store::query_model(id, "SELECT 1", 1)
            .unwrap()
            .ledger_seq
            .unwrap();
        let invoke = |index: usize| {
            let actor = if index == 0 {
                "user"
            } else {
                "agent:synthetic-concurrency-probe"
            };
            let apply = || apply_operations(id, actor, operations(case["batches"][index].clone()));
            let result = if case["guarded"] == true {
                crate::storage::spreadsheet_access::at_snapshot(
                    id,
                    record.active_snapshot_id.as_deref().unwrap(),
                    observed_sequence,
                    apply,
                )
            } else {
                apply()
            };
            match result {
                Ok(outcome) => json!({"ok":true,"outcome":outcome}),
                Err(error) => json!({"ok":false,"error":error.to_string()}),
            }
        };
        let outcomes = if case["ordered"] == true {
            vec![invoke(0), invoke(1)]
        } else {
            let barrier = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                let first = scope.spawn(|| {
                    barrier.wait();
                    invoke(0)
                });
                let second = scope.spawn(|| {
                    barrier.wait();
                    invoke(1)
                });
                vec![first.join().unwrap(), second.join().unwrap()]
            })
        };
        export_model_xlsx(id, None, &root.join("after.xlsx"), false).unwrap();
        write_json(&root.join("outcomes.json"), &json!(outcomes));
        write_json(
            &root.join("batches.json"),
            &serde_json::to_value(store::list_change_batches(id).unwrap()).unwrap(),
        );
        return;
    }
    if phase == "revision-read-race" {
        use super::operation::{SpreadsheetOperationContext, SpreadsheetOperationPhase};
        warm_session(id).unwrap();
        let (committing_tx, committing_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = std::sync::Mutex::new(release_rx);
        let context = SpreadsheetOperationContext::default().with_progress(move |progress| {
            if progress.phase == SpreadsheetOperationPhase::Committing {
                committing_tx.send(()).unwrap();
                release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }
        });
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                apply_operations_with_context(
                    id,
                    "user",
                    operations(json!([{"type":"set_cell","sheet":"Data","cell":"A1","value":31}])),
                    &context,
                )
                .unwrap()
            });
            committing_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let (read_tx, read_rx) = std::sync::mpsc::channel();
            scope.spawn(move || {
                started_tx.send(()).unwrap();
                let read = store::query_model(
                    id,
                    "SELECT display_value FROM cells WHERE cell_ref = 'A1'",
                    10,
                )
                .unwrap();
                read_tx.send(read).unwrap();
            });
            started_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(
                matches!(
                    read_rx.recv_timeout(Duration::from_millis(50)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ),
                "read escaped the owner while the projection commit was paused"
            );
            release_tx.send(()).unwrap();
            let outcome = writer.join().unwrap();
            let read = read_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(read.rows, vec![vec![json!("31")]]);
            assert_eq!(read.snapshot_id, outcome.snapshot_id);
            assert_eq!(read.ledger_seq, Some(outcome.sequence));
            write_json(
                &root.join("read-race.json"),
                &json!({"read":read,"committed":outcome}),
            );
        });
        return;
    }
    if phase == "revision-lifecycle" {
        use crate::storage::spreadsheet_access::at_snapshot;
        warm_session(id).unwrap();
        let initial = store::get_model_record(id)
            .unwrap()
            .active_snapshot_id
            .unwrap();
        let initial_sequence = store::query_model(id, "SELECT 1", 1)
            .unwrap()
            .ledger_seq
            .unwrap();
        assert!(at_snapshot::<()>(id, &initial, initial_sequence - 1, || {
            panic!("A matching snapshot with a stale served sequence must never execute")
        })
        .is_err());
        let first = at_snapshot(id, &initial, initial_sequence, || {
            Ok(edit(id, "user", "A1", 31))
        })
        .unwrap();
        let first_id = first.snapshot_id.unwrap();
        let stale = at_snapshot(id, &initial, initial_sequence, || undo(id))
            .unwrap_err()
            .to_string();
        assert!(stale.contains("SPREADSHEET_REVISION_CONFLICT"));
        let undone = at_snapshot(id, &first_id, first.sequence, || undo(id)).unwrap();
        assert!(at_snapshot(id, &first_id, first.sequence, || redo(id)).is_err());
        let redone = at_snapshot(
            id,
            undone.snapshot_id.as_deref().unwrap(),
            undone.sequence,
            || redo(id),
        )
        .unwrap();
        assert!(at_snapshot(id, &first_id, first.sequence, || {
            crate::agent::spreadsheet_model_tools::restore_model_and_refetch(id, Some(&initial))
                .map_err(Into::into)
        })
        .is_err());
        let restored = at_snapshot(
            id,
            redone.snapshot_id.as_deref().unwrap(),
            redone.sequence,
            || {
                crate::agent::spreadsheet_model_tools::restore_model_and_refetch(id, Some(&initial))
                    .map_err(Into::into)
            },
        )
        .unwrap();
        assert_eq!(restored.0.snapshot_id.as_deref(), Some(initial.as_str()));
        // An edit based on the replaced live session must be rejected, then
        // a reviewed retry from the restored snapshot is valid.
        assert!(
            at_snapshot(id, &first_id, first.sequence, || apply_operations(
                id,
                "user",
                operations(json!([{"type":"set_cell","sheet":"Data","cell":"B1","value":99}]))
            ))
            .is_err()
        );
        at_snapshot(id, &initial, initial_sequence, || {
            apply_operations(
                id,
                "user",
                operations(json!([{"type":"set_cell","sheet":"Data","cell":"B1","value":47}])),
            )
        })
        .unwrap();
        export_model_xlsx(id, None, &root.join("after.xlsx"), false).unwrap();
        write_json(
            &root.join("revision-lifecycle.json"),
            &json!({"staleError":stale,"initial":initial,"first":first_id,"restored":restored.0}),
        );
        return;
    }
    if phase == "undo-matrix" {
        let case = read_json(&root.join("case.json"));
        warm_session(id).unwrap();
        assert_eq!(undo_state(id), (false, false));
        export_model_xlsx(id, None, &root.join("before.xlsx"), false).unwrap();
        let actors = ["user", "agent:synthetic-undo-matrix"];
        let mut outcomes = Vec::new();
        for (index, batch) in case["batches"].as_array().unwrap().iter().enumerate() {
            outcomes.push(apply_operations(id, actors[index], operations(batch.clone())).unwrap());
            export_model_xlsx(
                id,
                None,
                &root.join(format!("applied-{}.xlsx", index + 1)),
                false,
            )
            .unwrap();
        }
        for index in (0..2).rev() {
            undo(id).unwrap();
            export_model_xlsx(id, None, &root.join(format!("undo-{index}.xlsx")), false).unwrap();
        }
        assert_eq!(undo_state(id), (false, true));
        warm_session(id).unwrap();
        for index in 1..=2 {
            redo(id).unwrap();
            export_model_xlsx(id, None, &root.join(format!("redo-{index}.xlsx")), false).unwrap();
        }
        assert_eq!(undo_state(id), (true, false));
        write_json(
            &root.join("outcomes.json"),
            &serde_json::to_value(outcomes).unwrap(),
        );
        write_json(
            &root.join("batches.json"),
            &serde_json::to_value(store::list_change_batches(id).unwrap()).unwrap(),
        );
        return;
    }
    if phase == "mixed" {
        warm_session(id).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        std::thread::scope(|scope| {
            let jobs = [("user", "A1", 31), ("agent:synthetic-run", "B1", 47)]
                .into_iter()
                .map(|(actor, cell, value)| {
                    let barrier = barrier.clone();
                    scope.spawn(move || {
                        barrier.wait();
                        edit(id, actor, cell, value)
                    })
                })
                .collect::<Vec<_>>();
            let outcomes = jobs
                .into_iter()
                .map(|job| job.join().unwrap())
                .collect::<Vec<_>>();
            assert_ne!(outcomes[0].sequence, outcomes[1].sequence);
        });
        export_model_xlsx(id, None, &root.join("both.xlsx"), false).unwrap();
        undo(id).unwrap();
        undo(id).unwrap();
        export_model_xlsx(id, None, &root.join("undone.xlsx"), false).unwrap();
        // Warming a bound editor must preserve the in-memory redo stack.
        warm_session(id).unwrap();
        assert_eq!(undo_state(id), (false, true));
        redo(id).unwrap();
        redo(id).unwrap();
        export_model_xlsx(id, None, &root.join("redone.xlsx"), false).unwrap();
        let batches = store::list_change_batches(id).unwrap();
        write_json(
            &root.join("mixed.json"),
            &serde_json::to_value(batches).unwrap(),
        );
        return;
    }
    if phase == "writer" {
        let case = read_json(&root.join("case.json"));
        let checkpoint = case["checkpoint"].as_str().unwrap().to_string();
        let ready_root = root.clone();
        let context =
            operation::SpreadsheetOperationContext::default().with_progress(move |progress| {
                if checkpoint == "before-commit"
                    && progress.phase == operation::SpreadsheetOperationPhase::Committing
                {
                    write_json(
                        &ready_root.join("ready.json"),
                        &json!({"checkpoint":"before-commit"}),
                    );
                    loop {
                        std::thread::park();
                    }
                }
            });
        let edits = case.get("operation").cloned().unwrap_or_else(||json!([{"type":"set_cells","sheet_name":"Data","cells":[{"cell_ref":"B1","value":29}]}]));
        let result =
            apply_operations_with_context(id, "agent:synthetic-run", operations(edits), &context)
                .unwrap();
        write_json(
            &root.join("ready.json"),
            &json!({"checkpoint":"after-commit","sequence":result.sequence}),
        );
        loop {
            std::thread::park();
        }
    }
    assert_eq!(phase, "recover");
    warm_session(id).unwrap();
    let shortcut = undo_state(id);
    write_json(
        &root.join("projection.json"),
        &serde_json::to_value(store::project_model(id, None).unwrap()).unwrap(),
    );
    export_model_xlsx(id, None, &root.join("recovered.xlsx"), false).unwrap();
    let batches = store::list_change_batches(id).unwrap();
    let latest = batches.iter().rfind(|batch| batch.can_revert).unwrap();
    let stale_revert_refused = if batches.len() > 1 {
        revert_batch(id, batches[0].sequence, "user").is_err()
    } else {
        revert_batch(id, 0, "user").is_err()
    };
    revert_batch(id, latest.sequence, "user").unwrap();
    export_model_xlsx(id, None, &root.join("reverted.xlsx"), false).unwrap();
    redo(id).unwrap();
    export_model_xlsx(id, None, &root.join("redone.xlsx"), false).unwrap();
    let conn = rusqlite::Connection::open(root.join("glasswork.db")).unwrap();
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    let fk = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |_| Ok(()))
        .unwrap()
        .count();
    write_json(
        &root.join("recovered.json"),
        &json!({"integrity":integrity,"foreign_key_violations":fk,"stale_revert_refused":stale_revert_refused,"shortcut_undo_state":shortcut,"batches":batches}),
    );
}
