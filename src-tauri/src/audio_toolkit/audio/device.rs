use rodio::cpal::{
    self,
    traits::{DeviceTrait, HostTrait},
};

#[cfg(target_os = "linux")]
use super::pulse::{self, PulseSink};

/// An output device sounds can be played on.
#[derive(Clone)]
pub enum OutputDevice {
    Cpal(cpal::Device),
    /// A sink played to through the PulseAudio/PipeWire sound server.
    #[cfg(target_os = "linux")]
    Pulse(PulseSink),
}

/// An output device for feedback sounds. Microphones are listed by
/// `handy_recorder::list_input_devices`.
pub struct OutputDeviceInfo {
    pub index: String,
    pub name: String,
    pub is_default: bool,
    pub device: OutputDevice,
}

/// The name feedback sounds match `selected_output_device` against.
pub fn output_device_name(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_owned())
}

/// Lists selectable output devices. On Linux with a sound server these are its
/// sinks, since opening a card through cpal's ALSA host would take it away from
/// the server. A failed listing is then an error rather than a fallback to ALSA
/// cards, so a slow server cannot make a selected sink look unplugged.
pub fn list_output_devices() -> Result<Vec<OutputDeviceInfo>, Box<dyn std::error::Error>> {
    #[cfg(target_os = "linux")]
    if pulse::server_expected() {
        return Ok(pulse::list_sinks()?
            .into_iter()
            .enumerate()
            .map(|(index, sink)| OutputDeviceInfo {
                index: index.to_string(),
                name: sink.description.clone(),
                is_default: sink.is_default,
                device: OutputDevice::Pulse(sink),
            })
            .collect());
    }

    let host = crate::audio_toolkit::get_cpal_host();
    let default_name = host
        .default_output_device()
        .and_then(|d| output_device_name(&d));

    let mut out = Vec::<OutputDeviceInfo>::new();

    for (index, device) in host.output_devices()?.enumerate() {
        let name = output_device_name(&device).unwrap_or_else(|| "Unknown".into());

        let is_default = Some(name.clone()) == default_name;

        out.push(OutputDeviceInfo {
            index: index.to_string(),
            name,
            is_default,
            device: OutputDevice::Cpal(device),
        });
    }

    Ok(out)
}
