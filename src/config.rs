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
pub const DEFAULT_NOISE_STRENGTH: f32 = 0.35;

fn default_noise_strength() -> f32 {
    DEFAULT_NOISE_STRENGTH
}

/// Audio transport between dialer and Baresip. UDP is the default;
/// TCP avoids head-of-line blocking issues on lossy paths but adds latency.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum AudioTransport {
    #[default]
    Udp,
    Tcp,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct AppConfig {
    pub server_host: String,
    pub tcp_port: u16,
    pub mic_device: Option<String>,
    pub spk_device: Option<String>,
    #[serde(default = "default_volume")]
    pub mic_volume: f32,
    #[serde(default = "default_volume")]
    pub spk_volume: f32,
    pub ui_dark: bool,
    /// Audio transport for the media stream. The server must listen on TCP
    /// (`netaudio_tcp_port`) for `Tcp` to work; falls back to UDP otherwise.
    #[serde(default)]
    pub audio_transport: AudioTransport,
    /// Encrypt and authenticate the TCP control channel with ChaCha20-Poly1305.
    /// Both the comeback-phone and Baresip must agree on this setting.
    #[serde(default)]
    pub ctrl_tcp_aead: bool,
    /// Automatically connect to the server on startup.
    #[serde(default = "default_true")]
    pub auto_connect: bool,
    /// Whether the microphone was muted when the app was last closed.
    #[serde(default)]
    pub mute: bool,
    /// Microphone noise suppression (WebRTC NS, classic DSP).
    #[serde(default = "default_true")]
    pub noise_cancel: bool,
    /// Noise cancellation level (0.0..1.0 mapping to WebRTC Low→VeryHigh).
    #[serde(default = "default_noise_strength")]
    pub noise_strength: f32,
    /// Acoustic echo cancellation (WebRTC AEC3, classic DSP).
    #[serde(default = "default_true")]
    pub echo_cancel: bool,
    /// Automatic gain control (WebRTC AGC2). Enabled by default; can be
    /// disabled if it lifts too much background noise.
    #[serde(default = "default_true")]
    pub agc: bool,
    /// VAD-driven silence gate (suppresses background noise between words).
    #[serde(default = "default_true")]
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
            tcp_port: crate::protocol::DEFAULT_CTRL_PORT,
            mic_device: None,
            spk_device: None,
            mic_volume: 1.0,
            spk_volume: 1.0,
            ui_dark: true,
            audio_transport: AudioTransport::default(),
            ctrl_tcp_aead: true,
            auto_connect: true,
            mute: false,
            noise_cancel: true,
            noise_strength: default_noise_strength(),
            echo_cancel: true,
            agc: true,
            silence_gate: true,
            record_enabled: false,
            record_mix: true,
            stop_record_on_hangup: true,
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
            match std::fs::read_to_string(&p) {
                Ok(s) => match toml::from_str(&s) {
                    Ok(c) => return c,
                    Err(e) => tracing::warn!("config: parse {}: {}", p.display(), e),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::warn!("config: read {}: {}", p.display(), e),
            }
        }
        Self::default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        if let Some(p) = Self::config_path() {
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let s = toml::to_string_pretty(self)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            std::fs::write(&p, s)?;
        }
        Ok(())
    }
}

fn fallback_secret_path() -> Option<PathBuf> {
    let pd = ProjectDirs::from("com.github", "evermind-zz", "comeback-phone")?;
    Some(pd.config_dir().join("server_credentials"))
}

fn write_fallback_file(path: &std::path::Path, password: &str) -> bool {
    use std::io::Write;

    if let Some(parent) = path.parent() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            // Create missing directories with 0700 from the start.
            if std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .is_err()
            {
                return false;
            }
        }
        #[cfg(not(unix))]
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // mode() applies at creation time, unlike a chmod afterwards, which
        // would leave a window at the default umask.
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
        {
            Ok(f) => f,
            Err(_) => return false,
        };
        if file.write_all(password.as_bytes()).is_err() {
            return false;
        }
        // Tighten a pre-existing file too.
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        // On Windows the user profile directory is ACL'd to the user by
        // default, and the OS keyring is always available, so this fallback
        // rarely triggers.
        if std::fs::write(path, password).is_err() {
            return false;
        }
    }
    true
}

fn read_password_file(path: &std::path::Path) -> Option<String> {
    let pw = std::fs::read_to_string(path).ok()?;
    let pw = pw.trim_end_matches(&['\r', '\n'][..]).to_string();
    (!pw.is_empty()).then_some(pw)
}

pub fn store_password(password: &str) -> Result<(), keyring::Error> {
    if password.is_empty() {
        delete_password();
        return Ok(());
    }
    match keyring::Entry::new("comeback-phone", "server_password")
        .and_then(|e| e.set_password(password))
    {
        Ok(()) => {
            // Keyring won the race: remove any plaintext fallback copy so
            // the secret lives in exactly one place.
            if let Some(p) = fallback_secret_path() {
                let _ = std::fs::remove_file(p);
            }
            Ok(())
        }
        Err(e) if matches!(e, keyring::Error::NoEntry | keyring::Error::NoDefaultStore) => {
            // Fallback for environments without a running Secret Service daemon
            // (e.g. headless Linux). The file is user-readable-only (0600).
            // Other errors (locked/denied) must not silently downgrade to a
            // plaintext file.
            if let Some(p) = fallback_secret_path()
                && write_fallback_file(&p, password)
            {
                return Ok(());
            }
            Err(e)
        }
        Err(e) => Err(e),
    }
}

pub fn load_password() -> Result<String, keyring::Error> {
    match keyring::Entry::new("comeback-phone", "server_password")
        .and_then(|e| e.get_password())
    {
        Ok(pw) if !pw.is_empty() => Ok(pw),
        res => {
            if let Some(p) = fallback_secret_path()
                && let Some(pw) = read_password_file(&p) {
                    return Ok(pw);
                }
            res
        }
    }
}

pub fn delete_password() {
    if let Ok(entry) = keyring::Entry::new("comeback-phone", "server_password") {
        let _ = entry.delete_credential();
    }
    if let Some(p) = fallback_secret_path() {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mute_preference_roundtrips_and_is_optional() {
        let config = AppConfig {
            mute: true,
            ..Default::default()
        };
        let encoded = toml::to_string(&config).unwrap();
        let decoded: AppConfig = toml::from_str(&encoded).unwrap();
        assert!(decoded.mute);

        // Configs written before the field existed must keep the default.
        let without_mute = encoded.replace("mute = true\n", "");
        let decoded: AppConfig = toml::from_str(&without_mute).unwrap();
        assert!(!decoded.mute);
    }
}
