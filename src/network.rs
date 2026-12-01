//! TCP control + UDP audio tasks with reconnection.

use crate::control::{ControlCmd, ControlEvent};
use crate::crypto::{decrypt_packet, encrypt_packet, ReplayWindow, SessionKeys, VERSION};
use crate::protocol::{decode_one, encode, CtrlMessage};
use crate::state::{SessionInfo, AppState};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const READ_BUF: usize = 4096;
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);

pub async fn run(
    mut cmd_rx: crossbeam_channel::Receiver<ControlCmd>,
    event_tx: crossbeam_channel::Sender<ControlEvent>,
    mut mic_pcma_rx: mpsc::Receiver<Vec<u8>>,
    spk_pcma_tx: mpsc::Sender<Vec<u8>>,
    state: Arc<tokio::sync::Mutex<AppState>>,
) {
    let mut retry_delay = Duration::from_secs(1);
    let mut connected_session: Option<SessionInfo> = None;
    let mut should_run = true;

    // UDP socket (bound once)
    let udp = match UdpSocket::bind("0.0.0.0:0").await {
        Ok(s) => s,
        Err(e) => {
            let _ = event_tx.send(ControlEvent::Log(format!("udp bind failed: {}", e)));
            return;
        }
    };

    // Outer loop: wait for connect commands / run connection
    while should_run {
        // Wait for a Connect command when disconnected
        // We'll poll cmd_rx
        // If already connected, handle commands and IO
        // Simpler: process commands in a loop with select

        // Check for pending commands
        // We'll do a select over cmd_rx and a small sleep to avoid busy loop when idle
        // Actually use tokio select with crossbeam recv via spawn_blocking? crossbeam recv is sync.
        // Use try_recv in loop.
        let cmd = cmd_rx.try_recv();
        match cmd {
            Ok(ControlCmd::Connect) => {}
            Ok(ControlCmd::Shutdown) => { should_run = false; break; }
            Ok(_) => {
                // ignore until connected
                continue;
            }
            Err(_) => {
                sleep(Duration::from_millis(50)).await;
                continue;
            }
        }

        // Attempt connection with retries until Disconnect or success
        let mut attempt = 0;
        'conn: loop {
            attempt += 1;
            // get current config
            let (host, tcp_port, udp_port, password) = {
                let st = state.lock().await;
                (st.config.server_host.clone(), st.config.tcp_port, st.config.udp_port, st.password.clone())
            };
            let _ = event_tx.send(ControlEvent::ConnStatus(crate::state::ConnStatus::Connecting));

            let addr = format!("{}:{}", host, tcp_port);
            match TcpStream::connect(&addr).await {
                Ok(mut stream) => {
                    // auth
                    let token = format!("req-{}", attempt);
                    let auth_msg = CtrlMessage {
                        command: "auth".into(),
                        params: serde_json::Value::String(password.clone()),
                        token: Some(token.clone()),
                        ..Default::default()
                    };
                    let data = encode(&auth_msg);
                    if stream.write_all(&data).await.is_err() {
                        // retry
                    } else {
                        // read response with timeout
                        let mut buf = vec![0u8; READ_BUF];
                        let auth_ok = match timeout(AUTH_TIMEOUT, stream.read(&mut buf)).await {
                            Ok(Ok(n)) if n > 0 => {
                                // decode
                                if let Some((msg, _)) = decode_one(&buf[..n]) {
                                    msg.ok == Some(true) || msg.status.as_deref() == Some("ok") || msg.event.as_deref() == Some("auth_ok")
                                } else { false }
                            }
                            _ => false,
                        };
                        if !auth_ok {
                            let _ = event_tx.send(ControlEvent::ConnStatus(crate::state::ConnStatus::AuthFailed));
                            let _ = event_tx.send(ControlEvent::Log("authentication failed".into()));
                            // don't retry auth failures rapidly
                            sleep(Duration::from_secs(5)).await;
                            break 'conn;
                        }
                        let _ = event_tx.send(ControlEvent::ConnStatus(crate::state::ConnStatus::Connected));
                        let _ = event_tx.send(ControlEvent::Log("connected".into()));

                        // Request audio session
                        let req = CtrlMessage {
                            command: "get_audio_session".into(),
                            ..Default::default()
                        };
                        let _ = stream.write_all(&encode(&req)).await;

                        // Now enter IO loop
                        let mut read_buf = Vec::new();
                        let mut udp_buf = [0u8; READ_BUF];
                        let mut replay = ReplayWindow::new();
                        let mut seq_counter: u64 = 0;
                        let mut session_opt: Option<SessionInfo> = connected_session.clone();

                        loop {
                            // Check commands
                            if let Ok(c) = cmd_rx.try_recv() {
                                match c {
                                    ControlCmd::Disconnect => {
                                        let _ = stream.shutdown().await;
                                        break 'conn;
                                    }
                                    ControlCmd::Shutdown => { should_run = false; break 'conn; }
                                    ControlCmd::Dial(n) => {
                                        let m = CtrlMessage {
                                            command: "dial".into(),
                                            params: serde_json::Value::String(n),
                                            ..Default::default()
                                        };
                                        let _ = stream.write_all(&encode(&m)).await;
                                    }
                                    ControlCmd::Answer => {
                                        let m = CtrlMessage { command: "answer".into(), ..Default::default() };
                                        let _ = stream.write_all(&encode(&m)).await;
                                    }
                                    ControlCmd::Hangup => {
                                        let m = CtrlMessage { command: "hangup".into(), ..Default::default() };
                                        let _ = stream.write_all(&encode(&m)).await;
                                    }
                                    ControlCmd::Hold => {
                                        let m = CtrlMessage { command: "hold".into(), ..Default::default() };
                                        let _ = stream.write_all(&encode(&m)).await;
                                    }
                                    ControlCmd::Resume => {
                                        let m = CtrlMessage { command: "resume".into(), ..Default::default() };
                                        let _ = stream.write_all(&encode(&m)).await;
                                    }
                                    ControlCmd::GetStatus => {
                                        let m = CtrlMessage { command: "get_status".into(), ..Default::default() };
                                        let _ = stream.write_all(&encode(&m)).await;
                                    }
                                    ControlCmd::RequestAudioSession => {
                                        let m = CtrlMessage { command: "get_audio_session".into(), ..Default::default() };
                                        let _ = stream.write_all(&encode(&m)).await;
                                    }
                                    _ => {}
                                }
                            }

                            // UDP receive
                            // TCP read
                            let mut tmp = [0u8; READ_BUF];
                            tokio::select! {
                                r = stream.read(&mut tmp) => {
                                    match r {
                                        Ok(0) => { // disconnected
                                            let _ = event_tx.send(ControlEvent::Log("tcp disconnected".into()));
                                            break;
                                        }
                                        Ok(n) => {
                                            read_buf.extend_from_slice(&tmp[..n]);
                                            // parse all complete messages
                                            while let Some((msg, consumed)) = decode_one(&read_buf) {
                                                read_buf.drain(..consumed);
                                                handle_server_msg(&msg, &event_tx, &mut session_opt, &state).await;
                                                if let Some(s) = &session_opt {
                                                    connected_session = Some(s.clone());
                                                }
                                            }
                                        }
                                        Err(e) => {
                                            let _ = event_tx.send(ControlEvent::Log(format!("tcp read err: {}", e)));
                                            break;
                                        }
                                    }
                                }
                                // mic audio -> encrypt & send
                                Some(frame) = mic_pcma_rx.recv() => {
                                    if let Some(sess) = &session_opt {
                                        seq_counter += 1;
                                        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
                                        let mut payload = [0u8; 160];
                                        payload.copy_from_slice(&frame[..160.min(frame.len())]);
                                        let pkt = encrypt_packet(&sess.keys, seq_counter, ts, &payload);
                                        let dest = format!("{}:{}", sess.server_host, sess.server_udp_port);
                                        if let Ok(addr) = dest.parse::<SocketAddr>() {
                                            let _ = udp.send_to(&pkt, addr).await;
                                        }
                                    }
                                }
                                // UDP receive
                                r = udp.recv_from(&mut udp_buf) => {
                                    if let Ok((n, _)) = r {
                                        if let Some(sess) = &session_opt {
                                            match decrypt_packet(&sess.keys, &sess.session_id, &udp_buf[..n], &mut replay) {
                                                Ok((_seq, _ts, payload)) => {
                                                    let _ = spk_pcma_tx.send(payload.to_vec()).await;
                                                }
                                                Err(_) => {}
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        // exited IO loop -> connection lost; fall through to retry
                        break 'conn;
                    }
                }
                Err(e) => {
                    let _ = event_tx.send(ControlEvent::Log(format!("connect failed: {}", e)));
                }
            }

            // retry backoff
            let _ = event_tx.send(ControlEvent::ConnStatus(crate::state::ConnStatus::Disconnected));
            sleep(retry_delay).await;
            retry_delay = (retry_delay * 2).min(MAX_RETRY_DELAY);
            // add jitter
            let jitter = rand::random::<u64>() % 200;
            sleep(Duration::from_millis(jitter)).await;

            // check for disconnect command
            if let Ok(ControlCmd::Disconnect) = cmd_rx.try_recv() {
                break 'conn;
            }
            if let Ok(ControlCmd::Shutdown) = cmd_rx.try_recv() {
                should_run = false;
                break 'conn;
            }
        }
        retry_delay = Duration::from_secs(1);
    }
}

async fn handle_server_msg(
    msg: &CtrlMessage,
    event_tx: &crossbeam_channel::Sender<ControlEvent>,
    session_opt: &mut Option<SessionInfo>,
    state: &Arc<tokio::sync::Mutex<AppState>>,
) {
    if let Some(ev) = &msg.event {
        match ev.as_str() {
            "call_incoming" => {
                let caller = msg.value.as_ref().and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
                let _ = event_tx.send(ControlEvent::Incoming(caller.clone()));
                let _ = event_tx.send(ControlEvent::CallStatus(crate::state::CallStatus::Incoming(caller)));
            }
            "call_outgoing" => {
                let _ = event_tx.send(ControlEvent::CallStatus(crate::state::CallStatus::Outgoing));
            }
            "call_connected" => {
                let _ = event_tx.send(ControlEvent::CallStatus(crate::state::CallStatus::Connected));
            }
            "call_ended" => {
                let _ = event_tx.send(ControlEvent::CallStatus(crate::state::CallStatus::Ended));
            }
            "call_on_hold" => {
                let _ = event_tx.send(ControlEvent::CallStatus(crate::state::CallStatus::OnHold));
            }
            "audio_session" => {
                // parse session
                if let Some(sid_hex) = &msg.session_id {
                    if let Some(tx) = &msg.session_key_tx {
                        if let Some(rx) = &msg.session_key_rx {
                            if let (Ok(sid_bytes), Ok(tx_bytes), Ok(rx_bytes)) = (hex_decode(sid_hex), hex_decode(tx), hex_decode(rx)) {
                                if sid_bytes.len() == 16 && tx_bytes.len() == 32 && rx_bytes.len() == 32 {
                                    let mut sid = [0u8; 16];
                                    sid.copy_from_slice(&sid_bytes);
                                    let mut tk = [0u8; 32];
                                    tk.copy_from_slice(&tx_bytes);
                                    let mut rk = [0u8; 32];
                                    rk.copy_from_slice(&rx_bytes);
                                    let host = state.lock().await.config.server_host.clone();
                                    let port = msg.udp_port.unwrap_or(5000);
                                    let sess = SessionInfo {
                                        session_id: sid,
                                        keys: SessionKeys { session_id: sid, tx_key: tk, rx_key: rk },
                                        server_udp_port: port,
                                        server_host: host,
                                    };
                                    *session_opt = Some(sess.clone());
                                    let _ = event_tx.send(ControlEvent::Session(sess));
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    // session may be delivered as a command response
    if msg.session_id.is_some() {
        if let Some(sid_hex) = &msg.session_id {
            if let Some(tx) = &msg.session_key_tx {
                if let Some(rx) = &msg.session_key_rx {
                    if let (Ok(sid_bytes), Ok(tx_bytes), Ok(rx_bytes)) =
                        (hex_decode(sid_hex), hex_decode(tx), hex_decode(rx))
                    {
                        if sid_bytes.len() == 16 && tx_bytes.len() == 32 && rx_bytes.len() == 32 {
                            let mut sid = [0u8; 16];
                            sid.copy_from_slice(&sid_bytes);
                            let mut tk = [0u8; 32];
                            tk.copy_from_slice(&tx_bytes);
                            let mut rk = [0u8; 32];
                            rk.copy_from_slice(&rx_bytes);
                            let host = state.lock().await.config.server_host.clone();
                            let port = msg.udp_port.unwrap_or(5000);
                            let sess = SessionInfo {
                                session_id: sid,
                                keys: SessionKeys {
                                    session_id: sid,
                                    tx_key: tk,
                                    rx_key: rk,
                                },
                                server_udp_port: port,
                                server_host: host,
                            };
                            *session_opt = Some(sess.clone());
                            let _ = event_tx.send(ControlEvent::Session(sess));
                        }
                    }
                }
            }
        }
    }
}

fn hex_decode(s: &str) -> Result<Vec<u8>, ()> {
    if s.len() % 2 != 0 { return Err(()); }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| ()))
        .collect()
}

