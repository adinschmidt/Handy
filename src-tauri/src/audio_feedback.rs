#[cfg(target_os = "linux")]
use crate::audio_toolkit::audio::pulse::{self, PulsePlayback, PulseSink};
use crate::audio_toolkit::{list_output_devices, OutputDevice};
use crate::settings::SoundTheme;
use crate::settings::{self, AppSettings};
use log::{debug, error, warn};
use rodio::buffer::SamplesBuffer;
use rodio::cpal;
use rodio::mixer::Mixer;
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Source};
use std::fs::File;
use std::io::BufReader;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// Time a feedback sound may take beyond its own length before the wait for
/// it gives up.
const FEEDBACK_SLACK: Duration = Duration::from_secs(2);
/// The start sound holds up recording, so notice its end promptly.
const FEEDBACK_POLL_INTERVAL: Duration = Duration::from_millis(5);
/// Samples up to this level (-60 dBFS) count as silence before a sound.
const SILENCE_LEVEL: f32 = 0.001;

/// An open output that sounds are mixed into.
pub(crate) enum OutputStream {
    Rodio {
        stream: MixerDeviceSink,
        /// Set when the stream stops for good, such as when its device goes.
        failed: Arc<AtomicBool>,
    },
    /// A rodio mixer drained into a sound server playback stream.
    #[cfg(target_os = "linux")]
    Pulse {
        mixer: Mixer,
        _playback: PulsePlayback,
    },
}

impl OutputStream {
    pub(crate) fn mixer(&self) -> &Mixer {
        match self {
            OutputStream::Rodio { stream, .. } => stream.mixer(),
            #[cfg(target_os = "linux")]
            OutputStream::Pulse { mixer, .. } => mixer,
        }
    }

    fn failed(&self) -> bool {
        match self {
            OutputStream::Rodio { failed, .. } => failed.load(Ordering::Acquire),
            #[cfg(target_os = "linux")]
            OutputStream::Pulse { .. } => false,
        }
    }
}

pub enum SoundType {
    Start,
    Stop,
}

fn resolve_sound_path(
    app: &AppHandle,
    settings: &AppSettings,
    sound_type: SoundType,
) -> Option<PathBuf> {
    let sound_file = get_sound_path(settings, sound_type);
    let base_dir = get_sound_base_dir(settings);
    match base_dir {
        tauri::path::BaseDirectory::AppData => {
            crate::portable::resolve_app_data(app, &sound_file).ok()
        }
        _ => app.path().resolve(&sound_file, base_dir).ok(),
    }
}

fn get_sound_path(settings: &AppSettings, sound_type: SoundType) -> String {
    match (settings.sound_theme, sound_type) {
        (SoundTheme::Custom, SoundType::Start) => "custom_start.wav".to_string(),
        (SoundTheme::Custom, SoundType::Stop) => "custom_stop.wav".to_string(),
        (_, SoundType::Start) => settings.sound_theme.to_start_path(),
        (_, SoundType::Stop) => settings.sound_theme.to_stop_path(),
    }
}

fn get_sound_base_dir(settings: &AppSettings) -> tauri::path::BaseDirectory {
    match settings.sound_theme {
        SoundTheme::Custom => tauri::path::BaseDirectory::AppData,
        _ => tauri::path::BaseDirectory::Resource,
    }
}

pub fn play_feedback_sound(app: &AppHandle, sound_type: SoundType) {
    let settings = settings::get_settings(app);
    if !settings.audio_feedback {
        return;
    }
    if let Some(path) = resolve_sound_path(app, &settings, sound_type) {
        play_sound_async(app, path);
    }
}

/// A feedback sound whose output is already opening, so playing it doesn't
/// wait for sleeping speakers. Dropping it closes the output without a sound.
pub struct PreparedSound {
    play: mpsc::Sender<()>,
    /// Disconnects when the sound has ended or couldn't play.
    finished: mpsc::Receiver<()>,
}

impl PreparedSound {
    /// Plays the sound and waits for it to end.
    pub fn play_blocking(self) {
        if self.play.send(()).is_ok() {
            let _ = self.finished.recv();
        }
    }
}

/// Starts opening the output for a feedback sound. `None` if feedback is off.
pub fn prepare_feedback_sound(app: &AppHandle, sound_type: SoundType) -> Option<PreparedSound> {
    let settings = settings::get_settings(app);
    if !settings.audio_feedback {
        return None;
    }
    let path = resolve_sound_path(app, &settings, sound_type)?;
    let (play, play_requested) = mpsc::channel();
    let (finished_tx, finished) = mpsc::channel();
    thread::spawn(move || {
        let _finished = finished_tx;
        if let Err(e) = play_when_requested(
            &path,
            settings.selected_output_device,
            settings.audio_feedback_volume,
            &play_requested,
        ) {
            error!("Failed to play sound '{}': {}", path.display(), e);
        }
    });
    Some(PreparedSound { play, finished })
}

fn play_when_requested(
    path: &Path,
    selected_device: Option<String>,
    volume: f32,
    play_requested: &mpsc::Receiver<()>,
) -> Result<(), Box<dyn std::error::Error>> {
    let early_output = open_output_stream(selected_device.clone());
    let sound = load_sound(path)?;
    if play_requested.recv().is_err() {
        return Ok(());
    }
    // Opening the microphone can switch a Bluetooth headset to its call
    // profile, which can break an output opened meanwhile.
    let output = match early_output {
        Ok(output) if !output.failed() => output,
        _ => {
            debug!("The output opened ahead of the feedback sound failed; opening it again");
            open_output_stream(selected_device)?
        }
    };
    play_to_end(&output, sound, volume);
    Ok(())
}

pub fn play_test_sound(app: &AppHandle, sound_type: SoundType) {
    let settings = settings::get_settings(app);
    if let Some(path) = resolve_sound_path(app, &settings, sound_type) {
        play_sound_blocking(app, &path);
    }
}

fn play_sound_async(app: &AppHandle, path: PathBuf) {
    let app_handle = app.clone();
    thread::spawn(move || {
        if let Err(e) = play_sound_at_path(&app_handle, path.as_path()) {
            error!("Failed to play sound '{}': {}", path.display(), e);
        }
    });
}

fn play_sound_blocking(app: &AppHandle, path: &Path) {
    if let Err(e) = play_sound_at_path(app, path) {
        error!("Failed to play sound '{}': {}", path.display(), e);
    }
}

fn play_sound_at_path(app: &AppHandle, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let settings = settings::get_settings(app);
    let volume = settings.audio_feedback_volume;
    let selected_device = settings.selected_output_device.clone();
    play_audio_file(path, selected_device, volume)
}

fn play_audio_file(
    path: &std::path::Path,
    selected_device: Option<String>,
    volume: f32,
) -> Result<(), Box<dyn std::error::Error>> {
    let output = open_output_stream(selected_device)?;
    play_to_end(&output, load_sound(path)?, volume);
    Ok(())
}

/// Decodes a sound, leaving out the silence it begins with (up to 21 ms in the
/// bundled ones) so that it is heard as soon as it plays.
fn load_sound(path: &Path) -> Result<SamplesBuffer, Box<dyn std::error::Error>> {
    let source = rodio::Decoder::new(BufReader::new(File::open(path)?))?;
    let (channels, sample_rate) = (source.channels(), source.sample_rate());
    let mut samples: Vec<f32> = source.collect();
    samples.drain(..leading_silence(&samples, usize::from(channels.get())));
    Ok(SamplesBuffer::new(channels, sample_rate, samples))
}

/// Interleaved samples before the first frame that isn't silent. 0 if every
/// frame is.
fn leading_silence(samples: &[f32], channels: usize) -> usize {
    samples
        .iter()
        .position(|sample| sample.abs() > SILENCE_LEVEL)
        .map_or(0, |first| first - first % channels)
}

fn play_to_end(output: &OutputStream, sound: SamplesBuffer, volume: f32) {
    // A wedged device or stalled sound server never finishes the sound, and
    // the start sound holds up recording, so bound the wait by its length.
    let limit = sound.total_duration().unwrap_or_default() + FEEDBACK_SLACK;

    let player = rodio::Player::connect_new(output.mixer());
    player.set_volume(volume);
    player.append(sound);
    let started = Instant::now();
    while !player.empty() {
        if started.elapsed() > limit {
            warn!("Feedback sound did not finish within {limit:?}; closing the output");
            break;
        }
        thread::sleep(FEEDBACK_POLL_INTERVAL);
    }
}

pub(crate) fn open_output_stream(
    selected_device: Option<String>,
) -> Result<OutputStream, Box<dyn std::error::Error>> {
    let device = match selected_device.filter(|name| name != "Default") {
        Some(device_name) => {
            let device = list_output_devices()?
                .into_iter()
                .find(|device| device.name == device_name)
                .map(|device| device.device);
            if device.is_none() {
                warn!("Device '{}' not found, using default device", device_name);
            }
            device
        }
        None => None,
    };

    let sink_builder = match device {
        Some(OutputDevice::Cpal(device)) => DeviceSinkBuilder::from_device(device)?,
        #[cfg(target_os = "linux")]
        Some(OutputDevice::Pulse(sink)) => return open_pulse_output(&sink),
        None => {
            debug!("Using default device");
            DeviceSinkBuilder::from_default_device()?
        }
    };

    // rodio defaults to a fixed 2048-frame buffer, which some Bluetooth
    // outputs reject (#2524).
    let failed = Arc::new(AtomicBool::new(false));
    let stream = sink_builder
        .with_buffer_size(cpal::BufferSize::Default)
        .with_error_callback({
            let failed = Arc::clone(&failed);
            move |error: cpal::Error| {
                if stream_survives(error.kind()) {
                    debug!("Audio output: {error}");
                } else {
                    warn!("Audio output failed: {error}");
                    failed.store(true, Ordering::Release);
                }
            }
        })
        .open_stream()?;
    Ok(OutputStream::Rodio { stream, failed })
}

/// Whether an output keeps playing after reporting this kind of error.
fn stream_survives(error: cpal::ErrorKind) -> bool {
    matches!(
        error,
        cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::Xrun
    )
}

/// Mixes sounds the way rodio's own output does, but drains the mixer into a
/// sound server stream instead of opening the card through ALSA.
#[cfg(target_os = "linux")]
fn open_pulse_output(sink: &PulseSink) -> Result<OutputStream, Box<dyn std::error::Error>> {
    let format = pulse::playback_format(&sink.name)?;
    let channels = NonZero::new(u16::try_from(format.channels)?)
        .ok_or("sound server sink reports no channels")?;
    let sample_rate =
        NonZero::new(format.sample_rate).ok_or("sound server sink reports no sample rate")?;
    let (mixer, mut source) = rodio::mixer::mixer(channels, sample_rate);
    let playback = pulse::open_playback(&format, move |out| {
        out.fill_with(|| source.next().unwrap_or(0.0));
    })?;
    debug!("Using sound server sink {:?}", sink.description);

    Ok(OutputStream::Pulse {
        mixer,
        _playback: playback,
    })
}

#[cfg(test)]
mod tests {
    use super::{leading_silence, load_sound, play_audio_file};
    use crate::audio_toolkit::{list_output_devices, save_wav_file};
    use std::time::{Duration, Instant};

    #[test]
    fn leading_silence_ends_on_a_whole_frame() {
        // The right channel of the third stereo frame is the first to sound.
        let samples = [0.0, 0.0, 0.0005, -0.0005, 0.0, -0.5, 0.0, 0.0];
        assert_eq!(leading_silence(&samples, 2), 4);
        assert_eq!(leading_silence(&[0.5, 0.0], 2), 0);
    }

    #[test]
    fn an_all_silent_sound_is_left_whole() {
        assert_eq!(leading_silence(&[0.0; 8], 2), 0);
        assert_eq!(leading_silence(&[], 2), 0);
    }

    #[test]
    fn bundled_sounds_start_without_silence() {
        for name in ["marimba_start", "marimba_stop", "pop_start", "pop_stop"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("resources/{name}.wav"));
            let samples: Vec<f32> = load_sound(&path).unwrap().collect();
            assert!(!samples.is_empty(), "{name} should still have a sound");
            assert_eq!(leading_silence(&samples, 1), 0, "{name}");
        }
    }

    /// Plays a quiet 0.3 s tone through the feedback path on the output whose
    /// name contains `HANDY_TEST_OUTPUT`.
    #[test]
    #[ignore = "plays a sound on a live output device"]
    fn live_feedback_playback() {
        let wanted = std::env::var("HANDY_TEST_OUTPUT").expect("set HANDY_TEST_OUTPUT");
        let name = list_output_devices()
            .unwrap()
            .into_iter()
            .map(|device| device.name)
            .find(|name| name.contains(wanted.as_str()))
            .expect("requested output should exist");

        let tone: Vec<f32> = (0..4_800)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 16_000.0).sin() * 0.1)
            .collect();
        let path = std::env::temp_dir().join("handy-live-feedback-test.wav");
        save_wav_file(&path, &tone).unwrap();

        let started = Instant::now();
        play_audio_file(&path, Some(name.clone()), 0.2).unwrap();
        let elapsed = started.elapsed();
        let _ = std::fs::remove_file(&path);

        println!("played on {name:?} in {elapsed:?}");
        assert!(
            elapsed >= Duration::from_millis(300),
            "returned before the tone ended"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "playback or drain stalled"
        );
    }
}
