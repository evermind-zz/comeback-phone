use comeback_phone::audio::{AudioControls, AUDIO_BYTES_PER_SEC, AUDIO_RATE};
use comeback_phone::audio_devices;
use comeback_phone::config::{AppConfig, AudioTransport};
use comeback_phone::control::{ControlCmd, ControlEvent};
use comeback_phone::network;
use comeback_phone::state::AppState;
use comeback_phone::timefmt::LOG_TIMESTAMP_FORMAT;
use clap::Parser;
use crossbeam_channel::unbounded;
use std::sync::Arc;
use tokio::sync::mpsc;

const WINDOW_WIDTH: f32 = 420.0;
const WINDOW_HEIGHT: f32 = 740.0;
const WINDOW_MIN_WIDTH: f32 = 360.0;
const WINDOW_MIN_HEIGHT: f32 = 620.0;
const HEADLESS_HANGUP_SETTLE_MS: u64 = 500;
const HEADLESS_SHUTDOWN_SETTLE_MS: u64 = 300;
const EVENT_POLL_MS: u64 = 50;

#[derive(Parser)]
#[command(name = "comeback-phone", version, about = "Native Rust dialer for Baresip")]
struct Cli {
    /// Run without GUI (stdin command shell)
    #[arg(long)]
    headless: bool,

    /// Path to config file (default: platform config dir)
    #[arg(long)]
    config: Option<String>,

    /// Enable debug logging
    #[arg(long)]
    debug: bool,

    /// Enable AEAD encryption of the TCP control channel
    #[arg(long)]
    ctrl_aead: bool,

    /// Disable automatic connection on startup
    #[arg(long)]
    no_auto_connect: bool,

    /// List available audio input/output devices and exit
    #[arg(long)]
    list_devices: bool,

    /// Audio transport for the media stream (udp or tcp)
    #[arg(long, value_enum)]
    audio_transport: Option<AudioTransport>,

    /// Input (microphone) device name or substring
    #[arg(long)]
    mic: Option<String>,

    /// Output (speaker) device name or substring
    #[arg(long)]
    spk: Option<String>,

    /// Microphone volume (0.0 - 2.0, default 1.0)
    #[arg(long)]
    mic_vol: Option<f32>,

    /// Speaker volume (0.0 - 2.0, default 1.0)
    #[arg(long)]
    spk_vol: Option<f32>,

    /// Disable microphone noise cancellation
    #[arg(long)]
    no_noise_cancel: bool,

    /// Disable acoustic echo cancellation
    #[arg(long)]
    no_echo_cancel: bool,

    /// Enable automatic gain control (AGC2)
    #[arg(long)]
    agc: bool,

    /// Disable automatic gain control (AGC2 is on by default)
    #[arg(long)]
    no_agc: bool,

    /// Disable the VAD-driven silence gate
    #[arg(long)]
    no_silence_gate: bool,

    /// Noise cancellation strength (0.0 - 1.0, default 1.0)
    #[arg(long)]
    noise_strength: Option<f32>,

    /// Automatically dial this number once connected (headless)
    #[arg(long)]
    dial: Option<String>,

    /// Record received (speaker) audio to a WAV file (8 kHz mono)
    #[arg(long)]
    record: Option<String>,

    /// Record captured (microphone) audio to a WAV file (8 kHz mono)
    #[arg(long)]
    record_mic: Option<String>,

    /// Record mixed speaker + microphone audio to a single WAV file (8 kHz mono)
    #[arg(long)]
    record_mix: Option<String>,

    /// Headless: run for N seconds, then hang up and exit (non-interactive)
    #[arg(long)]
    run_secs: Option<u64>,
}

fn main() {
    let cli = Cli::parse();

    if cli.list_devices {
        println!("Input devices (microphones):");
        for d in audio_devices::input_devices() {
            println!("  - {}", d.name);
        }
        println!("Output devices (speakers):");
        for d in audio_devices::output_devices() {
            println!("  - {}", d.name);
        }
        println!(
            "Selected defaults: mic={:?}, spk={:?}",
            audio_devices::default_input_name(),
            audio_devices::default_output_name()
        );
        return;
    }

    let log_level = if cli.debug { "debug" } else { "info" };
    tracing_subscriber::fmt()
        .with_timer(tracing_subscriber::fmt::time::ChronoLocal::new(
            LOG_TIMESTAMP_FORMAT.to_string(),
        ))
        .with_env_filter(log_level)
        .init();

    let mut config = AppConfig::load();
    if let Some(p) = &cli.config
        && let Ok(s) = std::fs::read_to_string(p)
            && let Ok(c) = toml::from_str(&s) {
                config = c;
            }
    if cli.no_auto_connect {
        config.auto_connect = false;
    }
    if cli.ctrl_aead {
        config.ctrl_tcp_aead = true;
    }
    if let Some(t) = cli.audio_transport {
        config.audio_transport = t;
    }
    if let Some(m) = cli.mic {
        config.mic_device = Some(m);
    }
    if let Some(s) = cli.spk {
        config.spk_device = Some(s);
    }
    if let Some(v) = cli.mic_vol {
        config.mic_volume = v.clamp(0.0, 2.0);
    }
    if let Some(v) = cli.spk_vol {
        config.spk_volume = v.clamp(0.0, 2.0);
    }
    if cli.no_noise_cancel {
        config.noise_cancel = false;
    }
    if cli.no_echo_cancel {
        config.echo_cancel = false;
    }
    if cli.agc {
        config.agc = true;
    }
    if cli.no_agc {
        config.agc = false;
    }
    if cli.no_silence_gate {
        config.silence_gate = false;
    }
    if let Some(v) = cli.noise_strength {
        config.noise_strength = v.clamp(0.0, 1.0);
    }

    if cli.headless {
        run_headless(
            config,
            cli.dial,
            cli.record,
            cli.record_mic,
            cli.record_mix,
            cli.run_secs,
        );
    } else {
        run_gui(config);
    }
}

fn run_gui(config: AppConfig) {
    use comeback_phone::app::ComeBackPhoneApp;
    let mut state_inner = AppState::new(config.clone());
    if let Ok(pw) = std::env::var("BARESIP_PASSWORD") {
        state_inner.password = pw;
    }
    let state = Arc::new(tokio::sync::Mutex::new(state_inner));
    let (cmd_tx, cmd_rx) = unbounded();
    let (event_tx, event_rx) = unbounded();
    let (mic_tx, mic_rx) = mpsc::channel(64);
    let (spk_tx, spk_rx) = mpsc::channel(64);

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let state_clone = state.clone();
    rt.spawn(network::run(cmd_rx, event_tx, mic_rx, spk_tx, state_clone));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([WINDOW_WIDTH, WINDOW_HEIGHT])
            .with_min_inner_size([WINDOW_MIN_WIDTH, WINDOW_MIN_HEIGHT]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let app = ComeBackPhoneApp::new(cmd_tx, event_rx, mic_tx, spk_rx, state, rt.handle().clone());
    let _ = eframe::run_native("ComeBack Phone", options, Box::new(|_cc| Ok(Box::new(app))));
}

fn make_recorder(
    path: &Option<String>,
    slot: &Arc<std::sync::Mutex<Option<comeback_phone::recorder::SharedRecorder>>>,
    label: &str,
) -> Result<Option<comeback_phone::recorder::SharedRecorder>, String> {
    let Some(path) = path else {
        return Ok(None);
    };
    let rec = comeback_phone::recorder::WavRecorder::create(
        std::path::Path::new(path),
        AUDIO_RATE,
        1,
    )
    .map_err(|e| format!("{label}: cannot create {path}: {e}"))?;
    let shared = comeback_phone::recorder::shared(rec);
    if let Ok(mut g) = slot.lock() {
        *g = Some(shared.clone());
    }
    Ok(Some(shared))
}

fn run_headless(
    config: AppConfig,
    auto_dial: Option<String>,
    record_spk: Option<String>,
    record_mic: Option<String>,
    record_mix: Option<String>,
    run_secs: Option<u64>,
) {
    use comeback_phone::state::{CallStatus, ConnStatus};

    let mut state_inner = AppState::new(config.clone());
    if let Ok(pw) = std::env::var("BARESIP_PASSWORD") {
        state_inner.password = pw;
    }
    let auto_connect = state_inner.config.auto_connect;
    let mute = state_inner.mute.clone();
    let mic_vol = state_inner.config.mic_volume;
    let spk_vol = state_inner.config.spk_volume;
    let mic_name = state_inner.config.mic_device.clone();
    let spk_name = state_inner.config.spk_device.clone();
    let noise_cancel = state_inner.config.noise_cancel;
    let noise_strength = state_inner.config.noise_strength;
    let echo_cancel = state_inner.config.echo_cancel;
    let agc = state_inner.config.agc;
    let silence_gate = state_inner.config.silence_gate;

    let state = Arc::new(tokio::sync::Mutex::new(state_inner));
    let (cmd_tx, cmd_rx) = unbounded();
    let (event_tx, event_rx) = unbounded();
    let (mic_tx, mic_rx) = mpsc::channel(64);
    let (spk_tx, spk_rx) = mpsc::channel(64);

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    rt.spawn(network::run(cmd_rx, event_tx, mic_rx, spk_tx, state.clone()));

    let controls = AudioControls::new(mute.clone(), mic_vol, spk_vol)
        .with_noise_cancel(noise_cancel, noise_strength)
        .with_echo_cancel(echo_cancel)
        .with_agc(agc)
        .with_silence_gate(silence_gate);

    // Optional recorders (speaker, microphone, mixed)
    let spk_recorder = match make_recorder(&record_spk, &controls.spk_recorder, "record") {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return;
        }
    };
    let mic_recorder = match make_recorder(&record_mic, &controls.mic_recorder, "record-mic") {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return;
        }
    };
    let mix_recorder = match make_recorder(&record_mix, &controls.mix_recorder, "record-mix") {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return;
        }
    };

    // Start audio capture/playback
    let audio_handles = match comeback_phone::audio::start(
        mic_name.as_deref(),
        spk_name.as_deref(),
        mic_tx.clone(),
        spk_rx,
        controls.clone(),
    ) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("audio start failed: {}", e);
            return;
        }
    };
    println!(
        "STATUS: audio mic={} ({}Hz, vol {:.2}), spk={} ({}Hz, vol {:.2})",
        audio_handles.mic_name,
        audio_handles.mic_rate,
        controls.mic_volume(),
        audio_handles.spk_name,
        audio_handles.spk_rate,
        controls.spk_volume()
    );
    if let Some(path) = &record_spk {
        println!("STATUS: recording speaker audio to {} (8 kHz mono)", path);
    }
    if let Some(path) = &record_mic {
        println!("STATUS: recording mic audio to {} (8 kHz mono)", path);
    }

    // Auto-connect shortly after startup.
    if auto_connect {
        let tx = cmd_tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let _ = tx.send(ControlCmd::Connect);
        });
    } else {
        println!("auto-connect disabled; type 'connect'");
    }

    let mut conn = ConnStatus::Disconnected;
    let mut call = CallStatus::Ready;
    let mut dial_sent = false;

    let print_status = |conn: &ConnStatus, call: &CallStatus| {
        let line = if *conn == ConnStatus::Connected {
            format!("{} · {}", conn.label(), call.label())
        } else {
            conn.label().to_string()
        };
        println!("STATUS: {}", line);
    };

    // Keep the shared state in sync with events. The network task gates mic
    // streaming on AppState::in_call(), so headless mode must update it too.
    let apply_event = |state: &Arc<tokio::sync::Mutex<AppState>>, ev: &ControlEvent| {
        let mut st = state.blocking_lock();
        match ev {
            ControlEvent::ConnStatus(s) => st.conn_status = *s,
            ControlEvent::CallStatus(cs) => {
                if matches!(cs, CallStatus::Connected) {
                    st.call_start = Some(std::time::Instant::now());
                }
                if matches!(cs, CallStatus::Ended | CallStatus::Ready) {
                    st.call_start = None;
                }
                st.call_status = cs.clone();
            }
            ControlEvent::Incoming(c) => st.incoming_caller = Some(c.clone()),
            ControlEvent::Session(s) => st.session = Some(s.clone()),
            ControlEvent::Log(m) => st.log(m.clone()),
            ControlEvent::Levels(m, s) => {
                st.mic_level = *m;
                st.spk_level = *s;
            }
        }
    };

    let handle_event = |ev: ControlEvent,
                        conn: &mut ConnStatus,
                        call: &mut CallStatus,
                        dial_sent: &mut bool| {
        match &ev {
            ControlEvent::ConnStatus(s) => *conn = *s,
            ControlEvent::CallStatus(cs) => *call = cs.clone(),
            ControlEvent::Log(m) => println!("  log: {}", m),
            ControlEvent::Session(_) => println!("  [audio session negotiated]"),
            ControlEvent::Incoming(c) => println!("  [incoming from {}]", c),
            ControlEvent::Levels(_, _) => return,
        }
        match &ev {
            ControlEvent::ConnStatus(_) | ControlEvent::CallStatus(_) => {
                print_status(conn, call)
            }
            _ => {}
        }
        if *conn == ConnStatus::Connected && !*dial_sent
            && let Some(num) = &auto_dial {
                println!("STATUS: auto-dialing {}", num);
                let _ = cmd_tx.send(ControlCmd::Dial(num.clone()));
                *dial_sent = true;
            }
    };

    if let Some(secs) = run_secs {
        println!("headless: timed run for {}s", secs);
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(secs) {
            while let Ok(ev) = event_rx.try_recv() {
                apply_event(&state, &ev);
                handle_event(ev, &mut conn, &mut call, &mut dial_sent);
            }
            std::thread::sleep(std::time::Duration::from_millis(EVENT_POLL_MS));
        }
    } else {
        let print_help = || {
            println!("Commands:");
            println!("  connect               Connect to baresip control server");
            println!("  disconnect            Disconnect from baresip");
            println!("  dial <number>         Place a call");
            println!("  dtmf <digits>         Send DTMF tones during a call (0-9, *, #)");
            println!("  hangup                End the current call");
            println!("  answer                Answer an incoming call");
            println!("  hold                  Put the current call on hold");
            println!("  resume                Resume a held call");
            println!("  mute / unmute         Mute or unmute the microphone");
            println!("  mic-vol <0.0..2.0>    Set microphone gain");
            println!("  spk-vol <0.0..2.0>    Set speaker gain");
            println!("  devices               List available audio input/output devices");
            println!("  status                Query current connection/call status");
            println!("  help                  Show this help message");
            println!("  quit / exit           Hang up and exit");
        };
        println!("headless mode. Type 'help' for commands (Up/Down for history).");
        let tx_events = cmd_tx.clone();
        let state_printer = state.clone();
        let printer = std::thread::spawn(move || {
            let mut conn = ConnStatus::Disconnected;
            let mut call = CallStatus::Ready;
            let mut dial_sent = false;
            let auto_dial = auto_dial.clone();
            while let Ok(ev) = event_rx.recv() {
                apply_event(&state_printer, &ev);
                match &ev {
                    ControlEvent::ConnStatus(s) => conn = *s,
                    ControlEvent::CallStatus(cs) => call = cs.clone(),
                    ControlEvent::Log(m) => {
                        println!("  log: {}", m);
                        continue;
                    }
                    ControlEvent::Session(_) => {
                        println!("  [audio session negotiated]");
                        continue;
                    }
                    _ => continue,
                }
                if conn == ConnStatus::Connected {
                    println!("STATUS: {} · {}", conn.label(), call.label());
                } else {
                    println!("STATUS: {}", conn.label());
                }
                if conn == ConnStatus::Connected && !dial_sent
                    && let Some(num) = &auto_dial {
                        println!("STATUS: auto-dialing {}", num);
                        let _ = tx_events.send(ControlCmd::Dial(num.clone()));
                        dial_sent = true;
                    }
            }
        });

        let mut rl = rustyline::DefaultEditor::new().expect("line editor");
        loop {
            let line = match rl.readline("dialer> ") {
                Ok(l) => l,
                Err(
                    rustyline::error::ReadlineError::Interrupted
                    | rustyline::error::ReadlineError::Eof,
                ) => {
                    let _ = cmd_tx.send(ControlCmd::Shutdown);
                    break;
                }
                Err(_) => break,
            };
            let line = line.trim().to_string();
            if line.is_empty() {
                continue;
            }
            let _ = rl.add_history_entry(line.as_str());
            let parts: Vec<&str> = line.splitn(2, ' ').collect();
            match parts[0] {
                "help" | "?" => print_help(),
                "connect" => {
                    let _ = cmd_tx.send(ControlCmd::Connect);
                }
                "disconnect" => {
                    let _ = cmd_tx.send(ControlCmd::Disconnect);
                }
                "dial" => {
                    if parts.len() < 2 {
                        println!("usage: dial <number>");
                    } else {
                        let _ = cmd_tx.send(ControlCmd::Dial(parts[1].to_string()));
                    }
                }
                "dtmf" => {
                    if parts.len() < 2 {
                        println!("usage: dtmf <digits>");
                    } else {
                        let _ = cmd_tx.send(ControlCmd::SendDtmf(parts[1].to_string()));
                    }
                }
                "hangup" => {
                    let _ = cmd_tx.send(ControlCmd::Hangup);
                }
                "answer" => {
                    let _ = cmd_tx.send(ControlCmd::Answer);
                }
                "hold" => {
                    let _ = cmd_tx.send(ControlCmd::Hold);
                }
                "resume" => {
                    let _ = cmd_tx.send(ControlCmd::Resume);
                }
                "mute" => {
                    mute.store(true, std::sync::atomic::Ordering::Relaxed);
                    println!("STATUS: muted");
                }
                "unmute" => {
                    mute.store(false, std::sync::atomic::Ordering::Relaxed);
                    println!("STATUS: unmuted");
                }
                "mic-vol" => {
                    if let Some(v) = parts.get(1).and_then(|s| s.parse::<f32>().ok()) {
                        controls.set_mic_volume(v);
                        println!("STATUS: mic volume = {:.2}", controls.mic_volume());
                    } else {
                        println!("usage: mic-vol <0.0..2.0>");
                    }
                }
                "spk-vol" => {
                    if let Some(v) = parts.get(1).and_then(|s| s.parse::<f32>().ok()) {
                        controls.set_spk_volume(v);
                        println!("STATUS: spk volume = {:.2}", controls.spk_volume());
                    } else {
                        println!("usage: spk-vol <0.0..2.0>");
                    }
                }
                "devices" => {
                    println!("Inputs:");
                    for d in audio_devices::input_devices() {
                        println!("  - {}", d.name);
                    }
                    println!("Outputs:");
                    for d in audio_devices::output_devices() {
                        println!("  - {}", d.name);
                    }
                }
                "status" => {
                    let _ = cmd_tx.send(ControlCmd::GetStatus);
                }
                "quit" | "exit" => {
                    let _ = cmd_tx.send(ControlCmd::Shutdown);
                    break;
                }
                other => println!("unknown command: {} (type 'help' for commands)", other),
            }
        }
        drop(printer);
    }

    // Teardown: hang up, stop the link, then finalize recordings.
    let _ = cmd_tx.send(ControlCmd::Hangup);
    std::thread::sleep(std::time::Duration::from_millis(HEADLESS_HANGUP_SETTLE_MS));
    let _ = cmd_tx.send(ControlCmd::Shutdown);
    std::thread::sleep(std::time::Duration::from_millis(HEADLESS_SHUTDOWN_SETTLE_MS));
    drop(audio_handles);
    if let Some(rec) = &spk_recorder
        && let Some(bytes) = comeback_phone::recorder::finish_shared(rec) {
            println!(
                "STATUS: speaker recording finalized: {} bytes PCM ({:.1}s @ 8kHz mono)",
                bytes,
                bytes as f64 / AUDIO_BYTES_PER_SEC
            );
        }
    if let Some(rec) = &mic_recorder
        && let Some(bytes) = comeback_phone::recorder::finish_shared(rec) {
            println!(
                "STATUS: mic recording finalized: {} bytes PCM ({:.1}s @ 8kHz mono)",
                bytes,
                bytes as f64 / AUDIO_BYTES_PER_SEC
            );
        }
    if let Some(rec) = &mix_recorder
        && let Some(bytes) = comeback_phone::recorder::finish_shared(rec) {
            println!(
                "STATUS: mix recording finalized: {} bytes PCM ({:.1}s @ 8kHz mono)",
                bytes,
                bytes as f64 / AUDIO_BYTES_PER_SEC
            );
        }
    rt.shutdown_background();
}
