//! Audio device enumeration and selection helpers.

use cpal::traits::{DeviceTrait, HostTrait};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    pub is_input: bool,
}

pub fn input_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|it| {
            it.filter_map(|d| d.description().ok().map(|desc| DeviceInfo { name: desc.name().to_string(), is_input: true }))
                .collect()
        })
        .unwrap_or_default()
}

pub fn output_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    host.output_devices()
        .map(|it| {
            it.filter_map(|d| d.description().ok().map(|desc| DeviceInfo { name: desc.name().to_string(), is_input: false }))
                .collect()
        })
        .unwrap_or_default()
}

pub fn find_input(name: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    let devs: Vec<cpal::Device> = host.input_devices().ok()?.collect();
    // Exact match first, then case-insensitive substring match
    if let Some(d) = devs.iter().find(|d| {
        d.description().ok().map(|desc| desc.name().to_string()).as_deref() == Some(name)
    }) {
        return Some(d.clone());
    }
    let needle = name.to_lowercase();
    devs.into_iter().find(|d| {
        d.description()
            .ok()
            .map(|desc| desc.name().to_lowercase().contains(&needle))
            .unwrap_or(false)
    })
}

pub fn find_output(name: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    let devs: Vec<cpal::Device> = host.output_devices().ok()?.collect();
    if let Some(d) = devs.iter().find(|d| {
        d.description().ok().map(|desc| desc.name().to_string()).as_deref() == Some(name)
    }) {
        return Some(d.clone());
    }
    let needle = name.to_lowercase();
    devs.into_iter().find(|d| {
        d.description()
            .ok()
            .map(|desc| desc.name().to_lowercase().contains(&needle))
            .unwrap_or(false)
    })
}

/// Pick a reasonable input device: prefer PulseAudio/PipeWire/default over raw hardware.
pub fn pick_reasonable_input() -> Option<cpal::Device> {
    for pref in ["pipewire", "pulse", "default"] {
        if let Some(d) = find_input(pref) {
            return Some(d);
        }
    }
    let host = cpal::default_host();
    host.default_input_device()
        .or_else(|| host.input_devices().ok().and_then(|mut it| it.next()))
}

/// Pick a reasonable output device: prefer PulseAudio/PipeWire/default over raw hardware/HDMI.
pub fn pick_reasonable_output() -> Option<cpal::Device> {
    for pref in ["pipewire", "pulse", "default"] {
        if let Some(d) = find_output(pref) {
            return Some(d);
        }
    }
    let host = cpal::default_host();
    host.default_output_device()
        .or_else(|| host.output_devices().ok().and_then(|mut it| it.next()))
}

pub fn device_name(dev: &cpal::Device) -> String {
    dev.description()
        .ok()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|| "unknown".into())
}

pub fn default_input_name() -> Option<String> {
    pick_reasonable_input().map(|d| device_name(&d))
}

pub fn default_output_name() -> Option<String> {
    pick_reasonable_output().map(|d| device_name(&d))
}
