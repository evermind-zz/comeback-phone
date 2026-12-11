//! Audio device enumeration and selection helpers.

use cpal::traits::{DeviceTrait, HostTrait};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    pub is_input: bool,
}

fn collect_devices(devices: impl Iterator<Item = cpal::Device>, is_input: bool) -> Vec<DeviceInfo> {
    devices
        .filter_map(|d| {
            d.description().ok().map(|desc| DeviceInfo {
                name: desc.name().to_string(),
                is_input,
            })
        })
        .collect()
}

pub fn input_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|it| collect_devices(it, true))
        .unwrap_or_default()
}

pub fn output_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    host.output_devices()
        .map(|it| collect_devices(it, false))
        .unwrap_or_default()
}

const PREFERRED_DEVICE_PATTERNS: [&str; 3] = ["pipewire", "pulse", "default"];

fn device_label(d: &cpal::Device) -> Option<String> {
    d.description().ok().map(|desc| desc.name().to_string())
}

/// Enumerate input or output devices as a vector, for matching and fallback.
fn host_devices(host: &cpal::Host, input: bool) -> Option<Vec<cpal::Device>> {
    if input {
        host.input_devices().ok().map(Iterator::collect)
    } else {
        host.output_devices().ok().map(Iterator::collect)
    }
}

/// Exact match first, then a case-insensitive substring match.
fn find_device(devices: Vec<cpal::Device>, name: &str) -> Option<cpal::Device> {
    if let Some(d) = devices
        .iter()
        .find(|d| device_label(d).as_deref() == Some(name))
    {
        return Some(d.clone());
    }
    let needle = name.to_lowercase();
    devices.into_iter().find(|d| {
        device_label(d)
            .map(|n| n.to_lowercase().contains(&needle))
            .unwrap_or(false)
    })
}

fn find_host_device(host: &cpal::Host, input: bool, name: &str) -> Option<cpal::Device> {
    find_device(host_devices(host, input)?, name)
}

pub fn find_input(name: &str) -> Option<cpal::Device> {
    find_host_device(&cpal::default_host(), true, name)
}

pub fn find_output(name: &str) -> Option<cpal::Device> {
    find_host_device(&cpal::default_host(), false, name)
}

fn pick_reasonable(host: &cpal::Host, input: bool) -> Option<cpal::Device> {
    for pref in PREFERRED_DEVICE_PATTERNS {
        if let Some(d) = find_host_device(host, input, pref) {
            return Some(d);
        }
    }
    let default = if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    };
    default.or_else(|| host_devices(host, input).and_then(|v| v.into_iter().next()))
}

/// Pick a reasonable input device: prefer PulseAudio/PipeWire/default over raw hardware.
pub fn pick_reasonable_input() -> Option<cpal::Device> {
    pick_reasonable(&cpal::default_host(), true)
}

/// Pick a reasonable output device: prefer PulseAudio/PipeWire/default over raw hardware/HDMI.
pub fn pick_reasonable_output() -> Option<cpal::Device> {
    pick_reasonable(&cpal::default_host(), false)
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
