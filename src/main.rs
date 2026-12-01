use comeback_phone::{
    app, audio, audio_devices, codec, config, control, crypto, network, protocol, resampler, state, ui,
};

use comeback_phone::app::ComeBackPhoneApp;
use comeback_phone::config::AppConfig;
use comeback_phone::state::AppState;
use std::sync::Arc;

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt().with_env_filter("info").init();

    let config = AppConfig::load();
    let state = Arc::new(tokio::sync::Mutex::new(AppState::new(config)));

    // channels
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let (mic_tx, mic_rx) = tokio::sync::mpsc::channel(64);
    let (spk_tx, spk_rx) = tokio::sync::mpsc::channel(64);

    // tokio runtime
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let state_clone = state.clone();
    rt.spawn(network::run(cmd_rx, event_tx, mic_rx, spk_tx, state_clone));

    // eframe options
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([420.0, 720.0])
            .with_min_inner_size([360.0, 600.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let app = ComeBackPhoneApp::new(cmd_tx, event_rx, mic_tx, spk_rx, state, rt.handle().clone());
    eframe::run_native("ComeBack Phone", options, Box::new(|_cc| Ok(Box::new(app))))
}
