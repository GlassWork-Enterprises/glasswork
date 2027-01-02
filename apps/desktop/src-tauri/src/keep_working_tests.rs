use super::*;

const IDLE: Work = Work {
    runs: 0,
    waiting: 0,
    programs: 0,
    terminals: 0,
};
const RUN: Work = Work { runs: 1, ..IDLE };
const WAITING_RUN: Work = Work {
    runs: 1,
    waiting: 1,
    ..IDLE
};
const PROGRAM: Work = Work {
    programs: 1,
    ..IDLE
};
const TERMINAL: Work = Work {
    terminals: 1,
    ..IDLE
};

/// Every case there is: what leaves, whether the feature applies and is on,
/// whether Keep Working was once chosen, and what goes on.
#[test]
fn closing_quitting_and_restarting_follow_the_table() {
    use Decision::{AskAsBefore, AskToKeepWorking, AskToStopTheWork, Hide, Leave};
    use Leaving::{CloseWindow, Quit, Restart};

    // As before: only a close with a live run asks, and the answer Keep
    // Working, given on another day, changes nothing.
    for agreed in [false, true] {
        for work in [IDLE, RUN, WAITING_RUN, PROGRAM, TERMINAL] {
            let close = if work.runs > 0 { AskAsBefore } else { Leave };
            assert_eq!(decide(CloseWindow, false, agreed, work), close, "{work:?}");
            assert_eq!(decide(Quit, false, agreed, work), Leave, "{work:?}");
            assert_eq!(decide(Restart, false, agreed, work), Leave, "{work:?}");
        }
    }

    for (leaving, agreed, idle, working) in [
        (CloseWindow, false, Leave, AskToKeepWorking),
        (CloseWindow, true, Leave, Hide),
        (Quit, false, Leave, AskToStopTheWork),
        (Quit, true, Leave, AskToStopTheWork),
        (Restart, false, Leave, AskToStopTheWork),
        (Restart, true, Leave, AskToStopTheWork),
    ] {
        assert_eq!(decide(leaving, true, agreed, IDLE), idle, "{leaving:?}");
        for work in [RUN, WAITING_RUN, PROGRAM, TERMINAL] {
            assert_eq!(
                decide(leaving, true, agreed, work),
                working,
                "{leaving:?} {agreed} {work:?}"
            );
        }
    }
}

#[test]
fn the_dock_badge_shows_who_waits_then_that_it_works_then_that_it_is_done() {
    let badge = |hidden, work| Shown::of(hidden, work, 0).badge;
    let label = |status| {
        if cfg!(any(debug_assertions, dev)) {
            Some(format!("DEV {status}"))
        } else {
            Some(String::from(status))
        }
    };
    let three_of_four_wait = Work {
        runs: 4,
        waiting: 3,
        programs: 1,
        ..IDLE
    };
    assert_eq!(badge(true, three_of_four_wait), label("3"));
    for work in [RUN, PROGRAM, TERMINAL] {
        assert_eq!(badge(true, work), label("•"), "{work:?}");
    }
    assert_eq!(badge(true, IDLE), label("✓"));
    for work in [
        IDLE,
        RUN,
        WAITING_RUN,
        PROGRAM,
        TERMINAL,
        three_of_four_wait,
    ] {
        assert_eq!(
            badge(false, work).as_deref(),
            cfg!(any(debug_assertions, dev)).then_some("DEV"),
            "{work:?}"
        );
    }
}

#[test]
fn the_mac_stays_awake_only_while_a_run_gets_on_without_the_user() {
    let one_of_two_waits = Work {
        runs: 2,
        waiting: 1,
        ..IDLE
    };
    for (work, activity) in [
        (IDLE, Activity::None),
        (RUN, Activity::KeepingAwake),
        (one_of_two_waits, Activity::KeepingAwake),
        (WAITING_RUN, Activity::Running),
        (PROGRAM, Activity::Running),
        (TERMINAL, Activity::Running),
    ] {
        for hidden in [false, true] {
            assert_eq!(Shown::of(hidden, work, 0).activity, activity, "{work:?}");
        }
    }
}

#[test]
fn the_question_before_quitting_says_what_stops() {
    assert_eq!(
        what_stops(RUN),
        "This stops 1 agent run. GlassWork records a stopped run as failed."
    );
    assert_eq!(what_stops(PROGRAM), "This stops 1 running program.");
    let both = Work {
        runs: 2,
        waiting: 1,
        programs: 1,
        terminals: 1,
    };
    assert_eq!(
        what_stops(both),
        "This stops 2 agent runs and 2 running programs. \
         GlassWork records a stopped run as failed."
    );
}

#[test]
fn one_question_at_a_time_and_a_lost_one_frees_the_next() {
    let keep = Arc::new(KeepWorking {
        supported: true,
        enabled: AtomicBool::new(true),
        agreed: AtomicBool::new(false),
        asking: AtomicBool::new(false),
        agent: Arc::default(),
        changed: tokio::sync::Notify::new(),
    });
    let question = keep.begin_question().expect("nothing is asked yet");
    assert!(keep.begin_question().is_none());
    drop(question);
    assert!(keep.begin_question().is_some());
}

/// The default macOS menu of Tauri 2.12.0 (`Menu::default`), as muda 0.20.0
/// labels it.
#[test]
fn only_quit_gives_way_in_the_default_menu() {
    let predefined = |texts: &[&str]| -> Vec<Option<String>> {
        texts.iter().map(|text| Some(text.to_string())).collect()
    };
    let app_menu = predefined(&[
        "About GlassWork",
        "",
        "Services",
        "",
        "Hide GlassWork",
        "Hide Others",
        "",
        "Quit GlassWork",
    ]);
    assert_eq!(quit_position(&app_menu), Some(app_menu.len() - 1));
    // Without an app name, and once ours has taken its place.
    assert_eq!(quit_position(&predefined(&["About", "Quit"])), Some(1));
    let mut ours = app_menu.clone();
    ours[7] = None;
    assert_eq!(quit_position(&ours), None);
    let edit = ["Undo", "Redo", "", "Cut", "Copy", "Paste", "Select All"];
    assert_eq!(quit_position(&predefined(&edit)), None);
}

/// EDIT MENU LOCK: macOS sends Undo, Cut, Copy, Paste and Select All to the
/// page only through the default menu's own items. GlassWork keeps that menu
/// and swaps the one item, so nothing may build or replace a menu.
#[test]
fn the_default_menu_is_kept() {
    fn sources(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|extension| extension == "rs")
                && !path.ends_with("keep_working_tests.rs")
            {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    sources(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    assert!(found.len() > 100);
    for path in found {
        let source = std::fs::read_to_string(&path).unwrap();
        for call in [
            "enable_macos_default_menu",
            ".set_menu(",
            ".remove_menu(",
            "Menu::new(",
            "Menu::with_items(",
        ] {
            assert!(!source.contains(call), "{}: {call}", path.display());
        }
    }
}

/// The window in tauri.conf.json is the one macOS opens; Windows and Linux
/// replace it whole and set nothing there.
#[test]
fn only_the_macos_window_keeps_its_hidden_page_running() {
    let throttling = |config: &str| {
        let config: serde_json::Value = serde_json::from_str(config).unwrap();
        config["app"]["windows"][0]["backgroundThrottling"].clone()
    };
    assert_eq!(
        throttling(include_str!("../tauri.conf.json")),
        serde_json::json!("disabled")
    );
    let macos: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.macos.conf.json")).unwrap();
    assert!(macos.get("app").is_none(), "it would replace that window");
    for config in [
        include_str!("../tauri.windows.conf.json"),
        include_str!("../tauri.linux.conf.json"),
    ] {
        assert!(throttling(config).is_null());
    }
}
