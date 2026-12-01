//! Persistent configuration (non-sensitive). Password stored in OS keyring.

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct AppConfig {
    pub server_host: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub mic_device: Option<String>,
    pub spk_device: Option<String>,
    pub ui_dark: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server_host: "127.0.0.1".into(),
            tcp_port: 4444,
            udp_port: 5000,
            mic_device: None,
            spk_device: None,
            ui_dark: true,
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

pub fn store_password(password: &str) -> Result<(), keyring::Error> {
    let entry = keyring::Entry::new("comeback-phone", "server_password")?;
    entry.set_password(password)
}

pub fn load_password() -> Result<String, keyring::Error> {
    let entry = keyring::Entry::new("comeback-phone", "server_password")?;
    entry.get_password()
}

pub fn delete_password() {
    if let Ok(entry) = keyring::Entry::new("comeback-phone", "server_password") {
        let _ = entry.delete_credential();
    }
}
