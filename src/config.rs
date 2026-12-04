//! Persistent configuration (non-sensitive). Password stored in OS keyring.

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

fn default_true() -> bool {
    true
}

fn default_volume() -> f32 {
    1.0
}

/// Default noise-suppression strength: moderate (~12 dB) sounds natural;
/// the top of the range is WebRTC's "very high" (~21 dB) and can pump.
fn default_noise_strength() -> f32 {
    0.35
}

fn default_true_bool() -> bool {
    true
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct AppConfig {
    pub server_host: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub mic_device: Option<String>,
    pub spk_device: Option<String>,
    #[serde(default = "default_volume")]
    pub mic_volume: f32,
    #[serde(default = "default_volume")]
    pub spk_volume: f32,
    pub ui_dark: bool,
    /// Encrypt and authenticate the TCP control channel with ChaCha20-Poly1305.
    /// Both the comeback-phone and Baresip must agree on this setting.
    #[serde(default)]
    pub ctrl_tcp_aead: bool,
    /// Automatically connect to the server on startup.
    #[serde(default = "default_true")]
    pub auto_connect: bool,
    /// Microphone noise suppression (WebRTC NS, classic DSP).
    #[serde(default = "default_true_bool")]
    pub noise_cancel: bool,
    /// Noise cancellation level (0.0..1.0 mapping to WebRTC Low→VeryHigh).
    #[serde(default = "default_noise_strength")]
    pub noise_strength: f32,
    /// Acoustic echo cancellation (WebRTC AEC3, classic DSP).
    #[serde(default = "default_true_bool")]
    pub echo_cancel: bool,
    /// Automatic gain control (WebRTC AGC2). Enabled by default; can be
    /// disabled if it lifts too much background noise.
    #[serde(default = "default_true_bool")]
    pub agc: bool,
    /// VAD-driven silence gate (suppresses background noise between words).
    #[serde(default = "default_true_bool")]
    pub silence_gate: bool,
    /// Whether recording was active when the app was last closed.
    #[serde(default)]
    pub record_enabled: bool,
    /// Mix speaker and microphone into a single WAV file when recording.
    #[serde(default)]
    pub record_mix: bool,
    /// Automatically stop recording when a call hangs up / ends.
    #[serde(default)]
    pub stop_record_on_hangup: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server_host: "127.0.0.1".into(),
            tcp_port: 4444,
            udp_port: 5000,
            mic_device: None,
            spk_device: None,
            mic_volume: 1.0,
            spk_volume: 1.0,
            ui_dark: true,
            ctrl_tcp_aead: false,
            auto_connect: true,
            noise_cancel: true,
            noise_strength: default_noise_strength(),
            echo_cancel: true,
            agc: true,
            silence_gate: true,
            record_enabled: false,
            record_mix: false,
            stop_record_on_hangup: false,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> Option<PathBuf> {
        let pd = ProjectDirs::from("com.github", "evermind-zz", "comeback-phone")?;
        Some(pd.config_dir().join("config.toml"))
    }

    pub fn load() -> Self {
        if let Some(p) = Self::config_path() {
            if let Ok(s) = std::fs::read_to_string(&p) {
                if let Ok(c) = toml::from_str(&s) {
                    return c;
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        if let Some(p) = Self::config_path() {
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let s = toml::to_string_pretty(self).unwrap_or_default();
            std::fs::write(&p, s)?;
        }
        Ok(())
    }
}

fn fallback_password_path() -> Option<PathBuf> {
    let pd = ProjectDirs::from("com.github", "evermind-zz", "comeback-phone")?;
    Some(pd.config_dir().join("password"))
}

pub fn store_password(password: &str) -> Result<(), keyring::Error> {
    match keyring::Entry::new("comeback-phone", "server_password")
        .and_then(|e| e.set_password(password))
    {
        Ok(()) => Ok(()),
        Err(e) => {
            // Fallback for Linux environments without a running Secret Service daemon.
            if let Some(p) = fallback_password_path() {
                if let Some(parent) = p.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::write(&p, password).is_ok() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
                    }
                    return Ok(());
                }
            }
            Err(e)
        }
    }
}

pub fn load_password() -> Result<String, keyring::Error> {
    match keyring::Entry::new("comeback-phone", "server_password")
        .and_then(|e| e.get_password())
    {
        Ok(pw) if !pw.is_empty() => Ok(pw),
        res => {
            if let Some(p) = fallback_password_path() {
                if let Ok(pw) = std::fs::read_to_string(&p) {
                    let pw = pw.trim_end_matches(&['\r', '\n'][..]).to_string();
                    if !pw.is_empty() {
                        return Ok(pw);
                    }
                }
            }
            res
        }
    }
}

pub fn delete_password() {
    if let Ok(entry) = keyring::Entry::new("comeback-phone", "server_password") {
        let _ = entry.delete_credential();
    }
    if let Some(p) = fallback_password_path() {
        let _ = std::fs::remove_file(p);
    }
}
