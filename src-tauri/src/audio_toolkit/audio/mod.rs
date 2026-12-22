// Re-export all audio components
mod decode;
mod device;
#[cfg(target_os = "linux")]
pub mod pulse;
mod sink;
mod utils;
mod visualizer;

pub use decode::decode_audio_file;
pub use device::{list_output_devices, output_device_name, OutputDevice, OutputDeviceInfo};
pub use sink::{
    AudioFrameCallback, CaptureSink, CaptureVad, CapturedAudio, LevelCallback, VadPolicy,
    CAPTURE_CHUNK_SAMPLES,
};
pub use utils::{encode_wav_bytes, read_wav_samples, save_wav_file, verify_wav_file};
pub use visualizer::AudioVisualiser;
