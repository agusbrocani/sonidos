//! Lists the audio devices of Windows and recognizes the virtual cable among
//! them.

use super::AudioEngine;
use crate::models::{AudioDevice, AudioDevices};
use anyhow::Result;
use cpal::traits::{DeviceTrait, HostTrait};

impl AudioEngine {
    pub fn list_devices() -> Result<AudioDevices> {
        let host = cpal::default_host();
        let default_input = host
            .default_input_device()
            .and_then(|device| device.id().ok())
            .map(|id| id.to_string());
        let default_output = host
            .default_output_device()
            .and_then(|device| device.id().ok())
            .map(|id| id.to_string());
        let inputs = host
            .input_devices()?
            .filter_map(|device| describe_device(device, default_input.as_deref()))
            .collect::<Vec<_>>();
        let outputs = host
            .output_devices()?
            .filter_map(|device| describe_device(device, default_output.as_deref()))
            .collect::<Vec<_>>();
        let virtual_available = outputs.iter().any(|device| device.is_virtual);
        let recommended_virtual_output = recommended_virtual_output(&outputs);
        let recommended_chat_input = recommended_chat_input(&inputs);
        Ok(AudioDevices {
            inputs,
            outputs,
            virtual_available,
            recommended_virtual_output,
            recommended_chat_input,
        })
    }
}

fn describe_device(device: cpal::Device, default_id: Option<&str>) -> Option<AudioDevice> {
    let id = device.id().ok()?.to_string();
    let name = device.description().ok()?.name().to_owned();
    Some(AudioDevice {
        is_default: default_id == Some(id.as_str()),
        is_virtual: is_virtual_name(&name),
        id,
        name,
    })
}

pub(super) fn is_virtual_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    [
        "cable input",
        "cable output",
        "vb-audio",
        "voicemeeter",
        "virtual audio cable",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub(super) fn recommended_virtual_output(outputs: &[AudioDevice]) -> Option<String> {
    let mut virtual_outputs = outputs.iter().filter(|device| device.is_virtual);
    let first = virtual_outputs.next()?;
    if virtual_outputs.next().is_none() {
        return Some(first.id.clone());
    }

    let mut standard = outputs.iter().filter(|device| {
        if !device.is_virtual {
            return false;
        }
        endpoint_base_label(&device.name).eq_ignore_ascii_case("CABLE Input")
    });
    let candidate = standard.next()?;
    standard.next().is_none().then(|| candidate.id.clone())
}

pub(super) fn recommended_chat_input(inputs: &[AudioDevice]) -> Option<String> {
    let mut standard = inputs.iter().filter(|device| {
        device.is_virtual && endpoint_base_label(&device.name).eq_ignore_ascii_case("CABLE Output")
    });
    let candidate = standard.next()?;
    standard.next().is_none().then(|| candidate.id.clone())
}

fn endpoint_base_label(name: &str) -> &str {
    let label = name.split(" (").next().unwrap_or_default().trim();
    label
        .split_once("- ")
        .filter(|(prefix, _)| prefix.chars().all(|character| character.is_ascii_digit()))
        .map_or(label, |(_, suffix)| suffix)
}

pub(super) fn is_virtual_device(device: &cpal::Device) -> bool {
    device
        .description()
        .is_ok_and(|description| is_virtual_name(description.name()))
}

pub(super) fn physical_device(
    host: &cpal::Host,
    id: Option<&str>,
    input: bool,
) -> Option<cpal::Device> {
    if let Some(id) = id {
        return resolve_device(host, Some(id), input).filter(|device| !is_virtual_device(device));
    }
    // Pin the current physical default. WASAPI streams opened on the default
    // wrapper could later reroute to the cable when the system default changes.
    let default = resolve_device(host, None, input).and_then(|device| device.id().ok());
    if let Some(device) = default
        .and_then(|id| host.device_by_id(&id))
        .filter(|device| !is_virtual_device(device))
    {
        return Some(device);
    }
    // Windows can promote a newly installed cable to the default device.
    if input {
        host.input_devices()
            .ok()?
            .find(|device| !is_virtual_device(device))
    } else {
        host.output_devices()
            .ok()?
            .find(|device| !is_virtual_device(device))
    }
}

pub(super) fn resolve_device(
    host: &cpal::Host,
    id: Option<&str>,
    input: bool,
) -> Option<cpal::Device> {
    if let Some(id) = id {
        return id
            .parse()
            .ok()
            .and_then(|device_id| host.device_by_id(&device_id));
    }
    if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
}
