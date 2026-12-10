//! `egui_kittest`-driven UI tests.
//!
//! These exercise the real `ui::draw` path with a minimal app fixture: no
//! network, no audio devices, and no config persistence.

use crate::app::ComeBackPhoneApp;
use crate::config::AppConfig;
use crate::state::{AppState, CallStatus, ConnStatus};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use std::sync::Arc;
use tokio::runtime::Runtime;

const TEST_WIDTH: f32 = 420.0;
const TEST_HEIGHT: f32 = 740.0;

fn runtime() -> Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn fixture(rt: &Runtime) -> (ComeBackPhoneApp, Arc<tokio::sync::Mutex<AppState>>) {
    let config = AppConfig {
        auto_connect: false,
        ..Default::default()
    };
    let state = Arc::new(tokio::sync::Mutex::new(AppState::with_password(
        config,
        String::new(),
    )));
    let (cmd_tx, _cmd_rx) = crossbeam_channel::unbounded();
    let (_event_tx, event_rx) = crossbeam_channel::unbounded();
    let (mic_tx, _mic_rx) = tokio::sync::mpsc::channel(1);
    let (_spk_tx, spk_rx) = tokio::sync::mpsc::channel(1);
    let app = ComeBackPhoneApp::new_for_test(
        cmd_tx,
        event_rx,
        mic_tx,
        spk_rx,
        state.clone(),
        rt.handle().clone(),
    );
    (app, state)
}

fn harness(app: &mut ComeBackPhoneApp) -> Harness<'_> {
    Harness::builder()
        .with_size([TEST_WIDTH, TEST_HEIGHT])
        .with_accessibility_check(false)
        // The status dot comes from the system font in the real app; the
        // kittest font set only ships Ubuntu-Light + egui-icons.
        .allow_missing_glyphs()
        .build_ui(move |ui| crate::ui::draw(app, ui))
}

fn set_state(
    rt: &Runtime,
    state: &Arc<tokio::sync::Mutex<AppState>>,
    update: impl FnOnce(&mut AppState),
) {
    let mut st = rt.block_on(state.lock());
    update(&mut st);
}

#[test]
fn startup_renders_collapsed_sections_and_keypad() {
    let rt = runtime();
    let (mut app, _state) = fixture(&rt);
    let harness = harness(&mut app);

    assert!(harness.query_by_label("Ready").is_some());
    assert!(harness.query_by_label("Audio").is_some());
    assert!(harness.query_by_label("Connection & settings").is_some());
    assert!(harness.query_by_label("Logs").is_some());
    assert!(harness.query_by_label("1").is_some());
    assert!(harness.query_by_label("Noise cancel").is_none());
    assert!(harness.query_by_label("Host:").is_none());
}

#[test]
fn audio_section_expands_and_collapses() {
    let rt = runtime();
    let (mut app, _state) = fixture(&rt);
    let mut harness = harness(&mut app);

    harness.get_by_label("Audio").click();
    harness.run();
    assert!(harness.query_by_label("Noise cancel").is_some());
    assert!(harness.query_by_label("Echo cancel").is_some());
    assert!(harness.query_by_label("AGC").is_some());
    assert!(harness.query_by_label("Silence gate").is_some());

    harness.get_by_label("Audio").click();
    harness.run();
    assert!(harness.query_by_label("Noise cancel").is_none());
}

#[test]
fn connection_section_expands() {
    let rt = runtime();
    let (mut app, _state) = fixture(&rt);
    let mut harness = harness(&mut app);

    harness.get_by_label("Connection & settings").click();
    harness.run();
    assert!(harness.query_by_label("Host:").is_some());
    assert!(harness.query_by_label("TCP port:").is_some());
    assert!(harness.query_by_label("Password:").is_some());
}

#[test]
fn connection_section_auto_opens_after_failed_connect() {
    let rt = runtime();
    let (mut app, state) = fixture(&rt);
    set_state(&rt, &state, |st| st.conn_status = ConnStatus::Connecting);
    let mut harness = harness(&mut app);
    assert!(harness.query_by_label("Host:").is_none());

    set_state(&rt, &state, |st| st.conn_status = ConnStatus::Disconnected);
    harness.run();
    assert!(harness.query_by_label("Host:").is_some());
}

#[test]
fn mute_button_reflects_and_stores_state() {
    let rt = runtime();
    let (mut app, state) = fixture(&rt);
    set_state(&rt, &state, |st| st.audio_running = true);
    let mut harness = harness(&mut app);

    harness.get_by_label("Mute").click();
    harness.run();
    assert!(harness.query_by_label("Unmute").is_some());
    assert!(rt.block_on(state.lock()).config.mute);
}

#[test]
fn keypad_appends_digits_while_connected() {
    let rt = runtime();
    let (mut app, state) = fixture(&rt);
    set_state(&rt, &state, |st| st.conn_status = ConnStatus::Connected);
    let mut harness = harness(&mut app);

    harness.get_by_label("1").click();
    harness.run();
    harness.get_by_label("2").click();
    harness.run();
    assert_eq!(rt.block_on(state.lock()).number_input, "12");
}

#[test]
fn logs_clear_button_empties_logs() {
    let rt = runtime();
    let (mut app, state) = fixture(&rt);
    set_state(&rt, &state, |st| st.logs.push("[test] hello".to_string()));
    let mut harness = harness(&mut app);

    // The number field also has a "Clear" button; the Logs card is last.
    // It starts below the fold, so trigger the accesskit action directly.
    {
        let clears = harness.get_all_by_label("Clear");
        clears.last().expect("Logs Clear button").click_accesskit();
    }
    harness.run();
    assert!(rt.block_on(state.lock()).logs.is_empty());
}

#[test]
fn recording_path_is_visible_while_recording() {
    let rt = runtime();
    let (mut app, _state) = fixture(&rt);
    app.recording = true;
    app.last_rec_dir = Some("/tmp/rec-test-mix.wav".to_string());
    let harness = harness(&mut app);

    assert!(
        harness
            .query_by_label_contains("Recording: /tmp/rec-test-mix.wav")
            .is_some()
    );
}

#[test]
fn connected_status_stays_visible_after_call_ended() {
    let rt = runtime();
    let (mut app, state) = fixture(&rt);
    set_state(&rt, &state, |st| {
        st.conn_status = ConnStatus::Connected;
        st.call_status = CallStatus::Ended;
    });
    let harness = harness(&mut app);

    assert!(harness.query_by_label_contains("Connected ·").is_some());
    assert!(harness.query_by_label("Call ended").is_some());
}
