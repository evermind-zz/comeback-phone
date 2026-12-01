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
    host.input_devices().ok()?.find(|d| d.description().ok().map(|desc| desc.name().to_string()).as_deref() == Some(name))
}

pub fn find_output(name: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    host.output_devices().ok()?.find(|d| d.description().ok().map(|desc| desc.name().to_string()).as_deref() == Some(name))
}

pub fn default_input_name() -> Option<String> {
    cpal::default_host().default_input_device()?.description().ok().map(|d| d.name().to_string())
}

pub fn default_output_name() -> Option<String> {
    cpal::default_host().default_output_device()?.description().ok().map(|d| d.name().to_string())
}
