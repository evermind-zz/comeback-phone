use comeback_phone::control::{ControlCmd, ControlEvent};
use comeback_phone::crypto::{encrypt_packet, decrypt_packet, ReplayWindow, SessionKeys};
use comeback_phone::protocol::{decode_one, encode, CtrlMessage, Frame};
use comeback_phone::state::AppState;
use comeback_phone::config::AppConfig;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::{sleep, Duration};

#[tokio::test]
async fn protocol_netstring_roundtrip() {
    let m = CtrlMessage {
        command: "auth".into(),
        params: serde_json::Value::String("secret".into()),
        token: Some("t1".into()),
        ..Default::default()
    };
    let enc = encode(&m);
    let Frame::Complete(dec, consumed) = decode_one(&enc) else {
        panic!("expected complete frame");
    };
    assert_eq!(consumed, enc.len());
    assert_eq!(dec.command, "auth");
    assert_eq!(dec.token.as_deref(), Some("t1"));
}

#[tokio::test]
async fn crypto_roundtrip_headless() {
    let keys = SessionKeys {
        session_id: [9u8; 16],
        tx_key: [1u8; 32],
        rx_key: [1u8; 32],
    };
    // make rx==tx for loopback
    let mut k = keys.clone();
    k.rx_key = k.tx_key;
    let payload = [7u8; 160];
    let pkt = encrypt_packet(&k, 42, 1000, &payload);
    let mut replay = ReplayWindow::new();
    let (seq, ts, pt) = decrypt_packet(&k, &k.session_id, &pkt, &mut replay).unwrap();
    assert_eq!(seq, 42);
    assert_eq!(ts, 1000);
    assert_eq!(pt, payload);
}

#[tokio::test]
async fn tcp_auth_flow_headless() {
    // mock server
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _n = sock.read(&mut buf).await.unwrap();
        // parse not strictly; just respond ok
        let _resp = format!(
            "{}:{}",
            // netstring response
            0, 0
        );
        // build a proper netstring response
        let json = r#"{"response":true,"ok":true,"data":""}"#;
        let _ns = format!("{}:{} ,", json.len(), json).replace(" ,", ",");
        // simpler: standard netstring
        let ns = format!("{}:{},", json.len(), json);
        sock.write_all(ns.as_bytes()).await.unwrap();
        // receive get_audio_session
        let _ = sock.read(&mut buf).await;
        let sid = "00112233445566778899aabbccddeeff";
        let tx = "11".repeat(32);
        let rx = "22".repeat(32);
        let json2 = format!(
            r#"{{"response":true,"ok":true,"session_id":"{}","session_key_tx":"{}","session_key_rx":"{}","udp_port":{}}}"#,
            sid, tx, rx, 5000
        );
        let ns2 = format!("{}:{},", json2.len(), json2);
        sock.write_all(ns2.as_bytes()).await.unwrap();
        sleep(Duration::from_secs(1)).await;
    });

    let config = AppConfig::default();
    let mut cfg = config;
    cfg.server_host = "127.0.0.1".into();
    cfg.tcp_port = addr.port();
    // This mock speaks the legacy plaintext protocol; the AEAD path needs the
    // X25519 handshake, which is covered by unit tests and live tests.
    cfg.ctrl_tcp_aead = false;
    let state = Arc::new(tokio::sync::Mutex::new(AppState::new(cfg)));
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let (mic_tx, mic_rx) = mpsc::channel(8);
    let (spk_tx, spk_rx) = mpsc::channel(8);

    tokio::spawn(comeback_phone::network::run(
        cmd_rx,
        event_tx,
        mic_rx,
        spk_tx,
        state.clone(),
    ));

    cmd_tx.send(ControlCmd::Connect).unwrap();

    // wait for Connected event
    let mut connected = false;
    for _ in 0..50 {
        if let Ok(ev) = event_rx.try_recv()
            && let ControlEvent::ConnStatus(comeback_phone::state::ConnStatus::Connected) = ev {
                connected = true;
                break;
            }
        sleep(Duration::from_millis(100)).await;
    }
    assert!(connected, "never connected");

    // request session
    cmd_tx.send(ControlCmd::RequestAudioSession).unwrap();
    let mut got_session = false;
    for _ in 0..50 {
        if let Ok(ev) = event_rx.try_recv()
            && let ControlEvent::Session(_) = ev {
                got_session = true;
                break;
            }
        sleep(Duration::from_millis(100)).await;
    }
    assert!(got_session, "no session received");

    drop(mic_tx);
    drop(spk_rx);
    server.await.unwrap();
}
