//! TCP control + UDP audio tasks with reconnection.

use crate::config::AudioTransport;
use crate::control::{ControlCmd, ControlEvent};
use crate::crypto::{
    decrypt_frame, decrypt_packet, derive_all_keys, derive_kx_auth_key, encrypt_frame,
    encrypt_packet, kx_server_tag, KxClient, ReplayWindow, StrictSeq, SessionKeys,
    AUDIO_PAYLOAD, KEY_LEN, KX_PUB_LEN, KX_TAG_LEN, SESSION_ID_LEN,
};
use crate::protocol::{
    decode_one_bytes, decode_one_tcp_audio_frame, encode, encode_bytes,
    cmd, encode_tcp_audio_frame, from_json, to_json, CtrlMessage,
    DEFAULT_AUDIO_PORT, Frame, MAX_CTRL_FRAME, TCP_AUDIO_MAX_FRAME,
};
use crate::state::{CallStatus, SessionInfo, AppState};
use parking_lot::Mutex as SyncMutex;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream, UdpSocket};
use tokio::net::tcp::OwnedReadHalf;
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, timeout};
use std::net::UdpSocket as StdUdpSocket;
use zeroize::{Zeroize, Zeroizing};

const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const READ_BUF: usize = 4096;
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);
const RECONNECT_JITTER_MS: u64 = 200;
const IDLE_POLL_MS: u64 = 50;
const TCP_AUDIO_RETRY_MS: u64 = 500;
const SESSION_POLL_MS: u64 = 100;
const LOG_EVERY_PACKETS: u64 = 50;
const TCP_AUDIO_SOCKET_BUF: u32 = 16 * 1024;
const NETSTRING_SLACK: usize = 64;
const TCP_MIC_CHANNEL_CAPACITY: usize = 64;
const TCP_MSG_CHANNEL_CAPACITY: usize = 32;
const CMD_CHANNEL_CAPACITY: usize = 32;

/// Control-channel codec. Keys are derived from the ephemeral X25519 shared
/// secret and the `session_id` returned by the server. The password is only
/// sent after encryption is active, so it never appears on the wire.
struct CtrlCrypto {
    enabled: bool,
    ready: bool,
    kx_shared: [u8; KEY_LEN],
    session_id: [u8; SESSION_ID_LEN],
    tx_key: [u8; KEY_LEN],
    rx_key: [u8; KEY_LEN],
    tx_seq: u64,
    rx_seq: StrictSeq,
}

impl Drop for CtrlCrypto {
    fn drop(&mut self) {
        self.kx_shared.zeroize();
        self.tx_key.zeroize();
        self.rx_key.zeroize();
    }
}

impl CtrlCrypto {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            ready: false,
            kx_shared: [0u8; KEY_LEN],
            session_id: [0u8; SESSION_ID_LEN],
            tx_key: [0u8; KEY_LEN],
            rx_key: [0u8; KEY_LEN],
            tx_seq: 0,
            rx_seq: StrictSeq::new(),
        }
    }

    fn install_session(&mut self, session_id: [u8; SESSION_ID_LEN], shared: [u8; KEY_LEN]) {
        let keys = derive_all_keys(&shared, &session_id);
        self.kx_shared = shared;
        self.session_id = session_id;
        self.tx_key = keys.ctrl_c2s;
        self.rx_key = keys.ctrl_s2c;
        self.tx_seq = 0;
        self.rx_seq.reset();
        self.ready = true;
    }

    fn seal(&mut self, msg: &CtrlMessage) -> Vec<u8> {
        let json = to_json(msg);
        let payload = if self.enabled && self.ready {
            self.tx_seq += 1;
            encrypt_frame(&self.tx_key, &self.session_id, self.tx_seq, 0, &json)
        } else {
            json
        };
        encode_bytes(&payload)
    }

    fn open(&mut self, payload: &[u8]) -> Option<CtrlMessage> {
        let json = if self.enabled && self.ready {
            let (seq, _ts, pt) = match decrypt_frame(&self.rx_key, &self.session_id, payload) {
                Ok(v) => v,
                Err(e) => {
                    tracing::debug!("net: control decrypt failed: {e}");
                    return None;
                }
            };
            if !self.rx_seq.accept(seq) {
                tracing::debug!("net: control replay rejected: seq={}", seq);
                return None;
            }
            pt
        } else {
            payload.to_vec()
        };
        let msg = from_json(&json);
        if msg.is_none() {
            // Never log the payload: it can contain legacy session keys or
            // peer identifiers, and a hostile peer can flood the log.
            tracing::debug!("net: control JSON decode failed ({} bytes)", json.len());
        }
        msg
    }
}

async fn send_ctrl<W: AsyncWriteExt + Unpin>(
    wr: &mut W,
    crypto: &SyncMutex<CtrlCrypto>,
    msg: &CtrlMessage,
) -> std::io::Result<()> {
    let bytes = crypto.lock().seal(msg);
    wr.write_all(&bytes).await
}

/// Connect a TCP audio stream with low-latency socket options:
/// no Nagle delay and small kernel buffers.
async fn tcp_audio_connect(addr: &str) -> std::io::Result<TcpStream> {
    let sock_addr: SocketAddr = addr
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let sock = TcpSocket::new_v4()?;
    // Small buffers bound bufferbloat; one audio frame is ~211 bytes.
    let _ = sock.set_recv_buffer_size(TCP_AUDIO_SOCKET_BUF);
    let _ = sock.set_send_buffer_size(TCP_AUDIO_SOCKET_BUF);
    let stream = sock.connect(sock_addr).await?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

/// Read one length-prefixed TCP audio frame. Returns Ok(None) on clean EOF.
async fn tcp_audio_read_frame(
    rd: &mut OwnedReadHalf,
    buf: &mut Vec<u8>,
) -> std::io::Result<Option<Vec<u8>>> {
    loop {
        match decode_one_tcp_audio_frame(buf) {
            Frame::Complete(frame, consumed) => {
                let out = frame.to_vec();
                buf.drain(..consumed);
                return Ok(Some(out));
            }
            Frame::Invalid => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "invalid TCP audio frame",
                ));
            }
            Frame::Incomplete => {}
        }
        if buf.len() > TCP_AUDIO_MAX_FRAME * 4 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "TCP audio receive buffer overflow",
            ));
        }
        let mut tmp = [0u8; 1024];
        let n = rd.read(&mut tmp).await?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

/// Read netstrings until one decrypts to a control message.
async fn recv_ctrl<R: AsyncReadExt + Unpin>(
    rd: &mut R,
    acc: &mut Vec<u8>,
    crypto: &SyncMutex<CtrlCrypto>,
) -> Option<CtrlMessage> {
    loop {
        match decode_one_bytes(acc) {
            Frame::Complete(payload, consumed) => {
                let payload = payload.to_vec();
                acc.drain(..consumed);
                if let Some(msg) = crypto.lock().open(&payload) {
                    return Some(msg);
                }
                continue;
            }
            Frame::Invalid => {
                tracing::debug!("net: invalid netstring");
                return None;
            }
            Frame::Incomplete => {}
        }
        let mut tmp = [0u8; READ_BUF];
        let n = rd.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        acc.extend_from_slice(&tmp[..n]);
        if acc.len() > MAX_CTRL_FRAME + NETSTRING_SLACK {
            tracing::debug!("net: control frame exceeds maximum size");
            return None;
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// Constant-time byte comparison (the tag check must not leak a prefix match).
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

fn hex_fixed<const N: usize>(s: &str) -> Option<[u8; N]> {
    let v = hex_decode(s).ok()?;
    if v.len() != N {
        return None;
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&v);
    Some(out)
}

pub async fn run(
    cmd_rx: crossbeam_channel::Receiver<ControlCmd>,
    event_tx: crossbeam_channel::Sender<ControlEvent>,
    mic_pcma_rx: mpsc::Receiver<[u8; AUDIO_PAYLOAD]>,
    spk_pcma_tx: mpsc::Sender<Vec<u8>>,
    state: Arc<tokio::sync::Mutex<AppState>>,
) {
    tracing::debug!("net: network::run started");
    let mut retry_delay = Duration::from_secs(1);
    let mut should_run = true;

    // UDP socket (bound once) - use std socket for cloning, then convert to tokio
    let std_udp = match StdUdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(e) => {
            let _ = event_tx.send(ControlEvent::Log(format!("udp bind failed: {}", e)));
            return;
        }
    };
    std_udp.set_nonblocking(true).ok();
    let udp_std = std_udp; // keep for cloning
    tracing::debug!("net: UDP socket bound");

    // Session state shared between tasks
    let (session_tx, session_rx) = watch::channel(None::<SessionInfo>);

    // Spawn persistent UDP receive task
    let spk_pcma_tx_udp = spk_pcma_tx.clone();
    let udp_udp = match UdpSocket::from_std(udp_std.try_clone().expect("udp clone")) { Ok(s) => s, Err(e) => { tracing::debug!("net: udp task: convert failed: {}", e); return; } };
    let mut session_rx_udp = session_rx.clone();
    tokio::spawn(async move {
        let mut udp_buf = [0u8; READ_BUF];
        let mut replay = ReplayWindow::new();
        let mut session_opt: Option<SessionInfo> = None;
        loop {
            tokio::select! {
                r = udp_udp.recv_from(&mut udp_buf) => {
                    if let Ok((n, _)) = r
                        && let Some(sess) = &session_opt {
                            match decrypt_packet(&sess.keys, &sess.session_id, &udp_buf[..n], &mut replay) {
                                Ok((_seq, _ts, payload)) => {
                                    let _ = spk_pcma_tx_udp.send(payload.to_vec()).await;
                                }
                                Err(e) => tracing::debug!("net: udp decrypt failed: {}", e),
                            }
                        }
                }
                res = session_rx_udp.changed() => {
                    if res.is_err() {
                        return;
                    }
                    // A new session has fresh keys and its sequence numbers
                    // restart at 1, so the old replay window must not carry
                    // over or it would reject the new stream.
                    replay.reset();
                    session_opt = session_rx_udp.borrow_and_update().clone();
                    tracing::debug!("net: udp session updated");
                }
            }
        }
    });

    // Spawn persistent mic audio send task
    // Use a shared Arc<Mutex> for session to avoid select! starvation
    let session_mic = Arc::new(tokio::sync::Mutex::new(None::<SessionInfo>));
    let session_mic_watch = session_mic.clone();
    
    // Task to watch session changes - use crossbeam channel for Send safety
    let (session_update_tx, session_update_rx) = crossbeam_channel::bounded(1);
    let mut session_rx_mic = session_rx.clone();
    tokio::spawn(async move {
        loop {
            if let Ok(()) = session_rx_mic.changed().await
                && let Some(sess) = session_rx_mic.borrow().as_ref() {
                    let _ = session_update_tx.send(sess.clone());
                }
        }
    });

    let udp_mic = match UdpSocket::from_std(udp_std.try_clone().expect("udp clone")) { Ok(s) => s, Err(e) => { tracing::debug!("net: mic task: convert failed: {}", e); return; } };
    // Channel carrying encrypted mic frames to the TCP audio task.
    // A single seq counter feeds both transports so the server replay window
    // stays consistent if the transport changes mid-session.
    let (tcp_mic_tx, tcp_mic_rx) = mpsc::channel::<Vec<u8>>(TCP_MIC_CHANNEL_CAPACITY);
    let state_mic = state.clone();
    tokio::spawn(async move {
        let mut mic_pcma_rx = mic_pcma_rx;
        let mut seq_counter: u64 = 0;
        loop {
            // Check for session updates
            if let Ok(sess) = session_update_rx.try_recv() {
                let mut guard = session_mic_watch.lock().await;
                *guard = Some(sess);
            }

            let frame = mic_pcma_rx.recv().await;
            if let Some(frame) = frame {
                // Get current session
                let session_opt = session_mic.lock().await.clone();
                if let Some(sess) = session_opt {
                    // Do not stream audio while no call is active. Otherwise the
                    // frames queue up in the server socket (the server only
                    // reads during a call) and a later call starts with a stale
                    // backlog and wrong timing.
                    let in_call = state_mic.lock().await.in_call();
                    if !in_call {
                        continue;
                    }
                    seq_counter += 1;
                    if seq_counter.is_multiple_of(LOG_EVERY_PACKETS) {
                        tracing::debug!("audio: sent {} mic packets", seq_counter);
                    }
                    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
                    let payload: [u8; AUDIO_PAYLOAD] = frame;
                    let pkt = encrypt_packet(&sess.keys, seq_counter, ts, &payload);
                    if sess.transport == AudioTransport::Tcp {
                        if tcp_mic_tx.try_send(pkt).is_err() {
                            tracing::debug!("net: mic task: tcp audio channel full, dropping frame");
                        }
                    } else {
                        let dest = format!("{}:{}", sess.server_host, sess.server_udp_port);
                        if seq_counter <= 3 {
                            tracing::debug!("net: mic task: sending audio to {}", dest);
                        }
                        if let Ok(addr) = dest.parse::<SocketAddr>() {
                            match udp_mic.send_to(&pkt, addr).await {
                                Ok(n) => { if seq_counter <= 3 { tracing::debug!("net: mic task: sent {} bytes to {}", n, addr); } }
                                Err(e) => tracing::debug!("net: mic task: send_to failed: {}", e),
                            }
                        }
                    }
                }
            }
        }
    });

    // Spawn persistent TCP audio task. Active only while the current session
    // uses the TCP transport; otherwise it idles. Reconnects automatically,
    // keeping seq state per session so the server replay window stays valid.
    {
        let spk_pcma_tx_tcp = spk_pcma_tx.clone();
        let mut session_rx_tcp = session_rx.clone();
        let event_tx_tcp_audio = event_tx.clone();
        tokio::spawn(async move {
            let mut tcp_mic_rx = tcp_mic_rx;
            // (session_id, rx_seq) kept across reconnects within one session.
            let mut seq_state: Option<([u8; SESSION_ID_LEN], StrictSeq)> = None;
            loop {
                let sess = session_rx_tcp.borrow().clone().filter(|s: &SessionInfo| s.transport == AudioTransport::Tcp);
                let Some(sess) = sess else {
                    seq_state = None;
                    if session_rx_tcp.changed().await.is_err() {
                        return;
                    }
                    continue;
                };
                if seq_state.as_ref().map(|(sid, _)| *sid != sess.session_id).unwrap_or(true) {
                    seq_state = Some((sess.session_id, StrictSeq::new()));
                }
                let addr = format!("{}:{}", sess.server_host, sess.server_tcp_port.unwrap_or(DEFAULT_AUDIO_PORT));
                let stream = match tcp_audio_connect(&addr).await {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::debug!("net: tcp audio connect to {} failed ({}), retrying", addr, e);
                        sleep(Duration::from_millis(TCP_AUDIO_RETRY_MS)).await;
                        continue;
                    }
                };
                tracing::debug!("net: tcp audio: connected to {}", addr);
                let _ = event_tx_tcp_audio.send(ControlEvent::Log(format!("tcp audio connected: {}", addr)));
                let (mut rd, mut wr) = stream.into_split();
                let mut read_buf: Vec<u8> = Vec::new();
                // I/O loop for this connection. Drops out on error/EOF or when
                // the session no longer wants TCP, then reconnects if needed.
                loop {
                    tokio::select! {
                        biased;
                        _ = session_rx_tcp.changed() => {
                            tracing::debug!("net: tcp audio: session changed, closing connection");
                            break;
                        }
                        r = tcp_audio_read_frame(&mut rd, &mut read_buf) => {
                            match r {
                                Ok(Some(frame)) => {
                                    let (_, state) = seq_state.as_mut().expect("seq state set");
                                    match decrypt_frame(&sess.keys.rx_key, &sess.session_id, &frame) {
                                        Ok((seq, _ts, pt)) if state.accept(seq) && pt.len() == AUDIO_PAYLOAD => {
                                            let mut payload = [0u8; AUDIO_PAYLOAD];
                                            payload.copy_from_slice(&pt);
                                            let _ = spk_pcma_tx_tcp.send(payload.to_vec()).await;
                                        }
                                        Ok(_) => tracing::debug!("net: tcp audio: replay/length rejected"),
                                        Err(e) => tracing::debug!("net: tcp audio decrypt failed: {}", e),
                                    }
                                }
                                _ => {
                                    tracing::debug!("net: tcp audio: read failed/EOF, reconnecting");
                                    break;
                                }
                            }
                        }
                        m = tcp_mic_rx.recv() => {
                            match m {
                                Some(pkt) => {
                                    match encode_tcp_audio_frame(&pkt) {
                                        Some(out) => {
                                            if wr.write_all(&out).await.is_err() {
                                                tracing::debug!("net: tcp audio: write failed, reconnecting");
                                                break;
                                            }
                                        }
                                        None => tracing::debug!("net: tcp audio: oversized frame dropped"),
                                    }
                                }
                                None => {
                                    // Mic task gone; nothing left to send.
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        });
    }

    // Outer loop: wait for connect commands / run connection
    while should_run {
        // Wait for a Connect command when disconnected
        let cmd = cmd_rx.try_recv();
        match cmd {
            Ok(ControlCmd::Connect) => { tracing::debug!("net: got Connect cmd"); }
            Ok(ControlCmd::Shutdown) => { break; }
            Ok(_) => { continue; }
            Err(_) => {
                sleep(Duration::from_millis(IDLE_POLL_MS)).await;
                continue;
            }
        }

        // Attempt connection with retries until Disconnect or success
        let mut attempt = 0;
        'conn: loop {
            attempt += 1;
            let (host, tcp_port, password, aead_enabled) = {
                let st = state.lock().await;
                (
                    st.config.server_host.clone(),
                    st.config.tcp_port,
                    Zeroizing::new(st.password.clone()),
                    st.config.ctrl_tcp_aead,
                )
            };
            let crypto = Arc::new(SyncMutex::new(CtrlCrypto::new(aead_enabled)));
            let _ = event_tx.send(ControlEvent::ConnStatus(crate::state::ConnStatus::Connecting));

            let addr = format!("{}:{}", host, tcp_port);
            tracing::debug!("net: connecting to {}", addr);
            match TcpStream::connect(&addr).await {
                Ok(stream) => {
                    tracing::debug!("net: TCP connected");
                    let token = format!("req-{}", attempt);
                    let auth_msg = CtrlMessage {
                        command: cmd::AUTH.into(),
                        params: serde_json::Value::String(password.to_string()),
                        token: Some(token.clone()),
                        ..Default::default()
                    };
                    let (mut rd, mut wr) = stream.into_split();
                    let mut acc: Vec<u8> = Vec::new();
                    let mut auth_ok = false;

                    if aead_enabled {
                        // X25519 bootstrap. The plaintext exchange only contains
                        // ephemeral public keys; the password is sent afterwards,
                        // inside the encrypted channel.
                        let auth_key = derive_kx_auth_key(password.as_bytes());
                        let kx = KxClient::generate();
                        let hello = CtrlMessage {
                            command: cmd::KX_HELLO.into(),
                            params: serde_json::Value::String(hex_encode(&kx.public)),
                            token: Some(token.clone()),
                            ..Default::default()
                        };
                        if wr.write_all(&encode(&hello)).await.is_ok() {
                            let resp = match timeout(
                                AUTH_TIMEOUT,
                                recv_ctrl(&mut rd, &mut acc, &crypto),
                            )
                            .await
                            {
                                Ok(Some(m)) => Some(m),
                                _ => None,
                            };
                            if let Some(resp) = resp {
                                let server_pub = resp
                                    .kx_pub
                                    .as_deref()
                                    .and_then(hex_fixed::<KX_PUB_LEN>);
                                let sid = resp
                                    .session_id
                                    .as_deref()
                                    .and_then(hex_fixed::<SESSION_ID_LEN>);
                                let tag = resp.kx_tag.as_deref().and_then(hex_fixed::<KX_TAG_LEN>);
                                if let (Some(server_pub), Some(sid), Some(tag)) =
                                    (server_pub, sid, tag)
                                {
                                    // Verify the server knows the password before
                                    // trusting its ephemeral key.
                                    if ct_eq(&kx_server_tag(&auth_key, &kx.public, &server_pub), &tag)
                                        && let Some(shared) = kx.shared_with(server_pub)
                                    {
                                        crypto.lock().install_session(sid, shared);
                                        if send_ctrl(&mut wr, &crypto, &auth_msg).await.is_ok() {
                                            auth_ok = matches!(
                                                timeout(
                                                    AUTH_TIMEOUT,
                                                    recv_ctrl(&mut rd, &mut acc, &crypto)
                                                )
                                                .await,
                                                Ok(Some(m))
                                                    if m.ok == Some(true)
                                                        || m.status.as_deref() == Some("ok")
                                            );
                                        }
                                    } else {
                                        tracing::warn!("net: X25519 tag mismatch or invalid server key");
                                    }
                                }
                            }
                        }
                    } else if wr.write_all(&encode(&auth_msg)).await.is_ok() {
                        auth_ok = matches!(
                            timeout(AUTH_TIMEOUT, recv_ctrl(&mut rd, &mut acc, &crypto)).await,
                            Ok(Some(m)) if m.ok == Some(true) || m.status.as_deref() == Some("ok")
                        );
                    }

                    tracing::debug!("net: auth_ok={}", auth_ok);
                    if !auth_ok {
                        let _ = event_tx.send(ControlEvent::ConnStatus(crate::state::ConnStatus::AuthFailed));
                        let _ = event_tx.send(ControlEvent::Log("authentication failed".into()));
                        sleep(Duration::from_secs(5)).await;
                        break 'conn;
                    }
                        let _ = event_tx.send(ControlEvent::ConnStatus(crate::state::ConnStatus::Connected));
                        let _ = event_tx.send(ControlEvent::Log("connected".into()));

                        // Create per-connection channels
                        let (tcp_msg_tx_sess, mut tcp_msg_rx_sess) = mpsc::channel::<CtrlMessage>(TCP_MSG_CHANNEL_CAPACITY);
                        let (cmd_tx_sess, mut cmd_rx_sess) = mpsc::channel::<ControlCmd>(CMD_CHANNEL_CAPACITY);

                        // Request audio session
                        let req = CtrlMessage {
                            command: cmd::GET_AUDIO_SESSION.into(),
                            ..Default::default()
                        };
                        let _ = send_ctrl(&mut wr, &crypto, &req).await;
                        tracing::debug!("net: get_audio_session sent");

                        // Resynchronise call state (in case a call is already active,
                        // e.g. when the dialer reconnects mid-call).
                        let state_req = CtrlMessage {
                            command: cmd::GET_CALL_STATE.into(),
                            ..Default::default()
                        };
                        let _ = send_ctrl(&mut wr, &crypto, &state_req).await;
                        tracing::debug!("net: get_call_state sent");

                        // Task 1: TCP read loop (per connection)
                        let event_tx_tcp = event_tx.clone();
                        let tcp_msg_tx_tcp = tcp_msg_tx_sess.clone();
                        let crypto_tcp = crypto.clone();
                        let (tcp_closed_tx, mut tcp_closed_rx) = tokio::sync::oneshot::channel::<()>();
                        let mut rd_tcp = rd;
                        tokio::spawn(async move {
                            let mut read_buf = acc;
                            let mut tmp = [0u8; READ_BUF];
                            loop {
                                match rd_tcp.read(&mut tmp).await {
                                    Ok(0) => {
                                        tracing::debug!("net: tcp read: disconnected");
                                        let _ = event_tx_tcp.send(ControlEvent::Log("tcp disconnected".into()));
                                        break;
                                    }
                                    Ok(n) => {
                                        read_buf.extend_from_slice(&tmp[..n]);
                                        if read_buf.len() > MAX_CTRL_FRAME + NETSTRING_SLACK {
                                            tracing::debug!("net: control frame exceeds maximum size");
                                            let _ = event_tx_tcp.send(ControlEvent::Log("tcp frame too large".into()));
                                            break;
                                        }
                                        let mut bad_frame = false;
                                        loop {
                                            let decoded = decode_one_bytes(&read_buf);
                                            let (payload, consumed) = match decoded {
                                                Frame::Complete(p, n) => (p.to_vec(), n),
                                                Frame::Invalid => {
                                                    bad_frame = true;
                                                    break;
                                                }
                                                Frame::Incomplete => break,
                                            };
                                            read_buf.drain(..consumed);
                                            // Netstring framing stays untouched; only the payload
                                            // is decrypted when AEAD mode is active.
                                            let Some(msg) = crypto_tcp.lock().open(&payload) else {
                                                tracing::debug!("net: tcp read: dropped undecryptable frame");
                                                continue;
                                            };
                                            tracing::debug!("net: tcp read: decoded cmd={} event={:?} type={:?} ok={:?}", msg.command, msg.event, msg.event_type, msg.ok);
                                            // Forward session messages to session task
                                            if msg.session_id.is_some() {
                                                let _ = tcp_msg_tx_tcp.send(msg.clone()).await;
                                            }
                                            // Call-state resync response (has_call present)
                                            if msg.has_call.is_some()
                                                && let Some(cs) = call_status_from_state(&msg) {
                                                    let _ = event_tx_tcp.send(ControlEvent::CallStatus(cs));
                                                }
                                            // Forward events to event task
                                            if msg.event == Some(true) {
                                                if let Some(cs) = map_call_event(&msg) {
                                                    let _ = event_tx_tcp.send(ControlEvent::CallStatus(cs));
                                                }
                                                let _ = event_tx_tcp.send(ControlEvent::Log(format!("event: {:?}", msg.event_type)));
                                            }
                                        }
                                        if bad_frame {
                                            let _ = event_tx_tcp.send(ControlEvent::Log("invalid control frame".into()));
                                            break;
                                        }
                                    }
                                    Err(e) => {
                                        tracing::debug!("net: tcp read error: {}", e);
                                        let _ = event_tx_tcp.send(ControlEvent::Log(format!("tcp read err: {}", e)));
                                        break;
                                    }
                                }
                            }
                            let _ = tcp_closed_tx.send(());
                        });

                        // Task 2: Session manager - processes session messages and commands (per connection)
                        let event_tx_sess = event_tx.clone();
                        let state_sess = state.clone();
                        let mut wr_sess = wr;
                        let session_tx_sess = session_tx.clone();
                        let session_rx_sess = session_rx.clone();
                        let crypto_sess = crypto.clone();
                        tokio::spawn(async move {
                            loop {
                                tokio::select! {
                                    // Process session messages from TCP
                                    Some(msg) = tcp_msg_rx_sess.recv() => {
                                        tracing::debug!("net: session mgr: got session msg");
                                        if let Some(sid_hex) = &msg.session_id
                                            && let Ok(sid_bytes) = hex_decode(sid_hex)
                                                && sid_bytes.len() == SESSION_ID_LEN {
                                                    let mut sid = [0u8; SESSION_ID_LEN];
                                                    sid.copy_from_slice(&sid_bytes);
                                                    let port = msg.udp_port.unwrap_or(DEFAULT_AUDIO_PORT);
                                                    let tcp_port = msg.tcp_port.filter(|p| *p != 0);
                                                    let st = state_sess.lock().await;
                                                    let host = st.config.server_host.clone();
                                                    let want_tcp = st.config.audio_transport == AudioTransport::Tcp;
                                                    drop(st);
                                                    // TCP only if requested and the server listens
                                                    // for it; otherwise fall back to UDP.
                                                    let transport = if want_tcp && tcp_port.is_some() {
                                                        AudioTransport::Tcp
                                                    } else {
                                                        if want_tcp {
                                                            tracing::debug!("net: session mgr: server has no TCP audio port, using UDP");
                                                        }
                                                        AudioTransport::Udp
                                                    };
                                                    // AEAD mode derives audio keys locally; legacy mode
                                                    // still uses the hex keys supplied by the server.
                                                    let (tx_key, rx_key) = {
                                                        let c = crypto_sess.lock();
                                                        if c.enabled {
                                                            let dk = derive_all_keys(&c.kx_shared, &sid);
                                                            (dk.audio_c2s, dk.audio_s2c)
                                                        } else {
                                                            let tk = msg.session_key_tx.as_ref()
                                                                .and_then(|v| hex_decode(v).ok());
                                                            let rk = msg.session_key_rx.as_ref()
                                                                .and_then(|v| hex_decode(v).ok());
                                                            match (tk, rk) {
                                                                (Some(t), Some(r))
                                                                    if t.len() == KEY_LEN && r.len() == KEY_LEN => {
                                                                    let mut tk = [0u8; KEY_LEN];
                                                                    tk.copy_from_slice(&t);
                                                                    let mut rk = [0u8; KEY_LEN];
                                                                    rk.copy_from_slice(&r);
                                                                    (tk, rk)
                                                                }
                                                                _ => continue,
                                                            }
                                                        }
                                                    };
                                                    let sess = SessionInfo {
                                                        session_id: sid,
                                                        keys: SessionKeys {
                                                            session_id: sid,
                                                            tx_key,
                                                            rx_key,
                                                        },
                                                        server_udp_port: port,
                                                        server_tcp_port: tcp_port,
                                                        server_host: host,
                                                        transport,
                                                    };
                                                    let _ = session_tx_sess.send(Some(sess.clone()));
                                                    let _ = event_tx_sess.send(ControlEvent::Session(sess));
                                                    tracing::debug!("net: session mgr: session stored");
                                                }
                                    }
                                    // Process commands
                                    Some(cmd) = cmd_rx_sess.recv() => {
                                        match cmd {
                                            ControlCmd::Disconnect => {
                                                let _ = wr_sess.shutdown().await;
                                                break;
                                            }
                                            ControlCmd::Shutdown => { break; }
                                            ControlCmd::Dial(n) => {
                                                tracing::debug!("net: session mgr: sending dial {}", n);
                                                let m = CtrlMessage {
                                                    command: cmd::DIAL.into(),
                                                    params: serde_json::Value::String(n),
                                                    ..Default::default()
                                                };
                                                let _ = send_ctrl(&mut wr_sess, &crypto_sess, &m).await;
                                            }
                                            ControlCmd::Answer => {
                                                // Baresip's accept-incoming-call command is "accept"
                                                let m = CtrlMessage { command: cmd::ACCEPT.into(), ..Default::default() };
                                                let _ = send_ctrl(&mut wr_sess, &crypto_sess, &m).await;
                                            }
                                            ControlCmd::Hangup => {
                                                let m = CtrlMessage { command: cmd::HANGUP.into(), ..Default::default() };
                                                let _ = send_ctrl(&mut wr_sess, &crypto_sess, &m).await;
                                            }
                                            ControlCmd::Hold => {
                                                let m = CtrlMessage { command: cmd::HOLD.into(), ..Default::default() };
                                                let _ = send_ctrl(&mut wr_sess, &crypto_sess, &m).await;
                                            }
                                            ControlCmd::Resume => {
                                                let m = CtrlMessage { command: cmd::RESUME.into(), ..Default::default() };
                                                let _ = send_ctrl(&mut wr_sess, &crypto_sess, &m).await;
                                            }
                                            ControlCmd::SendDtmf(digits) => {
                                                let m = CtrlMessage {
                                                    command: cmd::SNDCODE.into(),
                                                    params: serde_json::Value::String(digits),
                                                    ..Default::default()
                                                };
                                                let _ = send_ctrl(&mut wr_sess, &crypto_sess, &m).await;
                                            }
                                            ControlCmd::GetStatus => {
                                                let m = CtrlMessage { command: cmd::GET_STATUS.into(), ..Default::default() };
                                                let _ = send_ctrl(&mut wr_sess, &crypto_sess, &m).await;
                                            }
                                            ControlCmd::GetCallState => {
                                                let m = CtrlMessage { command: cmd::GET_CALL_STATE.into(), ..Default::default() };
                                                let _ = send_ctrl(&mut wr_sess, &crypto_sess, &m).await;
                                            }
                                            ControlCmd::RequestAudioSession => {
                                                let m = CtrlMessage { command: cmd::GET_AUDIO_SESSION.into(), ..Default::default() };
                                                let _ = send_ctrl(&mut wr_sess, &crypto_sess, &m).await;
                                            }
                                            _ => {}
                                        }
                                    }
                                    // Periodic session update check
                                    _ = sleep(Duration::from_millis(SESSION_POLL_MS)) => {
                                        // Check current value without waiting for change
                                        let _ = session_rx_sess.borrow();
                                    }
                                }
                            }
                        });

                        // Main task: handle commands from UI and watch for TCP disconnect
                        loop {
                            if tcp_closed_rx.try_recv().is_ok() {
                                let _ = cmd_tx_sess.send(ControlCmd::Disconnect).await;
                                let _ = session_tx.send(None);
                                let _ = event_tx.send(ControlEvent::CallStatus(CallStatus::Ready));
                                break;
                            }
                            if let Ok(c) = cmd_rx.try_recv() {
                                match c {
                                    ControlCmd::Disconnect => {
                                        let _ = cmd_tx_sess.send(ControlCmd::Disconnect).await;
                                        let _ = session_tx.send(None);
                                        let _ = event_tx.send(ControlEvent::ConnStatus(crate::state::ConnStatus::Disconnected));
                                        let _ = event_tx.send(ControlEvent::CallStatus(CallStatus::Ready));
                                        break 'conn;
                                    }
                                    ControlCmd::Shutdown => {
                                        should_run = false;
                                        let _ = cmd_tx_sess.send(ControlCmd::Shutdown).await;
                                        let _ = session_tx.send(None);
                                        break 'conn;
                                    }
                                    ControlCmd::Dial(n) => {
                                        tracing::debug!("net: main: queue dial {}", n);
                                        let _ = cmd_tx_sess.send(ControlCmd::Dial(n)).await;
                                    }
                                    ControlCmd::Answer => { let _ = cmd_tx_sess.send(ControlCmd::Answer).await; }
                                    ControlCmd::Hangup => { let _ = cmd_tx_sess.send(ControlCmd::Hangup).await; }
                                    ControlCmd::Hold => { let _ = cmd_tx_sess.send(ControlCmd::Hold).await; }
                                    ControlCmd::Resume => { let _ = cmd_tx_sess.send(ControlCmd::Resume).await; }
                                    ControlCmd::SendDtmf(d) => { let _ = cmd_tx_sess.send(ControlCmd::SendDtmf(d)).await; }
                                    ControlCmd::GetStatus => { let _ = cmd_tx_sess.send(ControlCmd::GetStatus).await; }
                                    ControlCmd::GetCallState => { let _ = cmd_tx_sess.send(ControlCmd::GetCallState).await; }
                                    ControlCmd::RequestAudioSession => { let _ = cmd_tx_sess.send(ControlCmd::RequestAudioSession).await; }
                                    _ => {}
                                }
                            }
                            sleep(Duration::from_millis(10)).await;
                        }
                        retry_delay = Duration::from_secs(1);
                }
                Err(e) => {
                    let _ = event_tx.send(ControlEvent::Log(format!("connect failed: {}", e)));
                }
            }

            // retry backoff
            let _ = event_tx.send(ControlEvent::ConnStatus(crate::state::ConnStatus::Disconnected));
            sleep(retry_delay).await;
            retry_delay = (retry_delay * 2).min(MAX_RETRY_DELAY);
            let jitter = rand::random::<u64>() % RECONNECT_JITTER_MS;
            sleep(Duration::from_millis(jitter)).await;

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

fn hex_decode(s: &str) -> Result<Vec<u8>, ()> {
    fn nibble(c: u8) -> Result<u8, ()> {
        match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'a'..=b'f' => Ok(c - b'a' + 10),
            b'A'..=b'F' => Ok(c - b'A' + 10),
            _ => Err(()),
        }
    }
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(());
    }
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok(nibble(pair[0])? << 4 | nibble(pair[1])?))
        .collect()
}

/// Translate a Baresip `get_call_state` response into a UI call status.
fn call_status_from_state(msg: &CtrlMessage) -> Option<CallStatus> {
    match msg.has_call {
        Some(false) => Some(CallStatus::Ready),
        Some(true) => {
            if msg.call_incoming == Some(true) {
                return Some(CallStatus::Incoming(
                    msg.peeruri.clone().unwrap_or_default(),
                ));
            }
            if msg.on_hold == Some(true) {
                return Some(CallStatus::OnHold);
            }
            let cs = match msg.call_state.as_deref() {
                Some("INCOMING") => {
                    return Some(CallStatus::Incoming(
                        msg.peeruri.clone().unwrap_or_default(),
                    ))
                }
                Some("OUTGOING") => CallStatus::Outgoing,
                Some("RINGING") | Some("EARLY") => CallStatus::Connecting,
                Some("ESTABLISHED") => CallStatus::Connected,
                Some("TERMINATED") | Some("IDLE") => CallStatus::Ready,
                _ => CallStatus::Connected,
            };
            Some(cs)
        }
        None => None,
    }
}

/// Translate a Baresip call event into a UI call status.
fn map_call_event(msg: &CtrlMessage) -> Option<CallStatus> {
    let t = msg.event_type.as_deref()?;
    Some(match t {
        "CALL_INCOMING" => CallStatus::Incoming(msg.peeruri.clone().unwrap_or_default()),
        "CALL_OUTGOING" => CallStatus::Outgoing,
        "CALL_RINGING" | "CALL_PROGRESS" => CallStatus::Connecting,
        "CALL_ANSWERED" | "CALL_ESTABLISHED" => CallStatus::Connected,
        "CALL_CLOSED" => CallStatus::Ended,
        "CALL_HOLD" => CallStatus::OnHold,
        "CALL_RESUME" => CallStatus::Connected,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_decode_rejects_invalid_input_without_panicking() {
        assert_eq!(hex_decode("00ffAB").unwrap(), vec![0x00, 0xff, 0xab]);
        assert!(hex_decode("zz").is_err());
        assert!(hex_decode("0").is_err());
        // Multi-byte UTF-8 must not be sliced at a non-char boundary.
        assert!(hex_decode("€a").is_err());
    }

    #[test]
    fn hex_fixed_checks_length() {
        assert!(hex_fixed::<2>("00ff").is_some());
        assert!(hex_fixed::<3>("00ff").is_none());
    }
}
