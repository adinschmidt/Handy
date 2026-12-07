//! Playback through the PulseAudio protocol, which PipeWire also serves
//! (pipewire-pulse). Microphone capture goes through handy-recorder, which
//! already uses the sound server.
//!
//! cpal's ALSA host exposes each sound card as `plughw:N`. Selecting one opens
//! the hardware directly: PipeWire loses the device while Handy holds it, the
//! card disappears from the list whenever PipeWire is using it, and the device
//! is reclocked to whatever rate Handy asks for. Streaming to a named server
//! sink instead shares the device with every other application and leaves the
//! system defaults untouched.

use std::ffi::{CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::executor::block_on;
use pulseaudio::{protocol, AsPlaybackSource, Client, ClientError, PlaybackStream};

/// `Client::from_env` performs a blocking handshake with no socket timeout.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
/// Playback buffer: short enough that a feedback sound starts promptly.
const PLAYBACK_BUFFER_MS: u64 = 50;
/// How long closing a playback stream waits for buffered audio to play out.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);
const BYTES_PER_SAMPLE: usize = 4;

/// One connection shared by enumeration and playback, re-established after the
/// server goes away.
static CLIENT: Mutex<Option<Client>> = Mutex::new(None);

/// A playback sink published by the sound server.
#[derive(Clone, Debug)]
pub struct PulseSink {
    /// Server-side name used to route the stream.
    pub name: String,
    /// Human-readable name shown in the output device list.
    pub description: String,
    pub is_default: bool,
}

/// A sink's current native layout, looked up at open time so the
/// server only converts the sample format.
pub struct StreamFormat {
    pub channels: usize,
    pub sample_rate: u32,
    index: u32,
    channel_map: protocol::ChannelMap,
}

impl StreamFormat {
    fn sample_spec(&self) -> protocol::SampleSpec {
        protocol::SampleSpec {
            format: protocol::SampleFormat::Float32Le,
            channels: u8::try_from(self.channels).unwrap_or(u8::MAX),
            sample_rate: self.sample_rate,
        }
    }

    /// Size in bytes of `ms` milliseconds of f32 audio in this layout.
    fn bytes_for(&self, ms: u64) -> u32 {
        let frames = u64::from(self.sample_rate) * ms / 1000;
        u32::try_from(frames * (self.channels * BYTES_PER_SAMPLE) as u64).unwrap_or(u32::MAX)
    }
}

/// Keeps a playback stream alive. Dropping it lets the server play out what it
/// has buffered before the stream is deleted, so sounds are not cut short.
pub struct PulsePlayback {
    stream: PlaybackStream,
    finished: Arc<AtomicBool>,
}

enum CallError {
    Timeout,
    Client(ClientError),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Timeout => f.write_str("sound server did not respond"),
            CallError::Client(e) => write!(f, "sound server error: {e}"),
        }
    }
}

/// Whether a sound server socket exists. Socket activation creates it before
/// the server starts, so its presence means playback belongs to the server.
pub fn server_expected() -> bool {
    pulseaudio::socket_path_from_env().is_some()
}

pub fn list_sinks() -> Result<Vec<PulseSink>, String> {
    let (default_name, sinks) = request(|client| {
        let server = block_on(client.server_info())?;
        let sinks = block_on(client.list_sinks())?;
        Ok((server.default_sink_name, sinks))
    })?;

    Ok(sinks
        .into_iter()
        .map(|sink| {
            let (name, description) = names(&sink.name, sink.description.as_deref());
            PulseSink {
                description,
                is_default: default_name.as_ref() == Some(&sink.name),
                name,
            }
        })
        .collect())
}

fn names(name: &CStr, description: Option<&CStr>) -> (String, String) {
    let name = name.to_string_lossy().into_owned();
    let description = description
        .map(|description| description.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.clone());
    (name, description)
}

pub fn playback_format(sink_name: &str) -> Result<StreamFormat, String> {
    let name = CString::new(sink_name).map_err(|e| format!("Invalid sink name: {e}"))?;
    let info = request(move |client| block_on(client.sink_info_by_name(name.clone())))?;
    Ok(StreamFormat {
        channels: usize::from(info.sample_spec.channels),
        sample_rate: info.sample_spec.sample_rate,
        index: info.index,
        channel_map: info.channel_map,
    })
}

/// Starts playing interleaved f32 frames to the sink. `fill` runs on the
/// client's I/O thread whenever the server wants more audio and must fill the
/// whole buffer, using silence when it has nothing to play.
pub fn open_playback(
    format: &StreamFormat,
    mut fill: impl FnMut(&mut [f32]) + Send + 'static,
) -> Result<PulsePlayback, String> {
    let mut props = protocol::Props::new();
    props.set(protocol::Prop::MediaName, c"Playback");

    let params = protocol::PlaybackStreamParams {
        sample_spec: format.sample_spec(),
        channel_map: format.channel_map,
        sink_index: Some(format.index),
        buffer_attr: protocol::stream::BufferAttr {
            target_length: format.bytes_for(PLAYBACK_BUFFER_MS),
            ..Default::default()
        },
        flags: protocol::stream::StreamFlags {
            adjust_latency: true,
            ..Default::default()
        },
        props,
        ..Default::default()
    };

    let finished = Arc::new(AtomicBool::new(false));
    let callback_finished = Arc::clone(&finished);
    let mut samples = Vec::new();
    // The server requests whole frames. Returning 0 ends the stream, which
    // lets a drain complete once the stream is closing.
    let callback = move |buf: &mut [u8]| {
        if callback_finished.load(Ordering::Acquire) {
            return 0;
        }
        let (chunks, _) = buf.as_chunks_mut::<BYTES_PER_SAMPLE>();
        samples.resize(chunks.len(), 0.0);
        fill(&mut samples);
        for (chunk, sample) in chunks.iter_mut().zip(&samples) {
            *chunk = sample.to_le_bytes();
        }
        chunks.len() * BYTES_PER_SAMPLE
    };

    let client = client()?.0;
    let stream = call(client, move |client| {
        block_on(client.create_playback_stream(params, callback.as_playback_source()))
    })
    .map_err(|e| {
        forget_client();
        format!("Failed to open sound server playback: {e}")
    })?;

    Ok(PulsePlayback { stream, finished })
}

impl Drop for PulsePlayback {
    fn drop(&mut self) {
        // Bounded so a stalled server cannot hold up the caller.
        self.finished.store(true, Ordering::Release);
        let stream = self.stream.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(block_on(stream.play_all()));
        });
        let _ = rx.recv_timeout(DRAIN_TIMEOUT);
    }
}

/// Returns the shared client and whether it was connected by this call.
fn client() -> Result<(Client, bool), String> {
    let mut guard = CLIENT.lock().unwrap();
    if let Some(client) = guard.as_ref() {
        return Ok((client.clone(), false));
    }

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(Client::from_env(c"Handy"));
    });
    let client = match rx.recv_timeout(CONNECT_TIMEOUT) {
        Ok(Ok(client)) => client,
        Ok(Err(e)) => return Err(format!("Sound server unavailable: {e}")),
        Err(_) => return Err("Sound server unavailable: connection timed out".to_string()),
    };
    *guard = Some(client.clone());
    Ok((client, true))
}

fn forget_client() {
    *CLIENT.lock().unwrap() = None;
}

/// Runs `op` against the shared client, reconnecting once if a cached
/// connection turns out to be dead (the server restarted since it was used).
fn request<T, F>(op: F) -> Result<T, String>
where
    T: Send + 'static,
    F: Fn(&Client) -> pulseaudio::Result<T> + Clone + Send + 'static,
{
    loop {
        let (client, fresh) = client()?;
        match call(client, op.clone()) {
            Ok(value) => return Ok(value),
            Err(error) => {
                forget_client();
                if fresh || matches!(error, CallError::Timeout) {
                    return Err(error.to_string());
                }
            }
        }
    }
}

/// Bounds a server round trip; a hung server would otherwise block forever.
fn call<T, F>(client: Client, op: F) -> Result<T, CallError>
where
    T: Send + 'static,
    F: FnOnce(&Client) -> pulseaudio::Result<T> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(op(&client));
    });
    match rx.recv_timeout(REQUEST_TIMEOUT) {
        Ok(result) => result.map_err(CallError::Client),
        Err(_) => Err(CallError::Timeout),
    }
}
