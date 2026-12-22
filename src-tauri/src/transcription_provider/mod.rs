mod codex;
mod elevenlabs;
pub(crate) mod openrouter;
mod superwhisper;
mod superwhisper_s1;

use crate::audio_toolkit::OutputLanguageEvidence;
use crate::language_detection::{LanguageDecision, LanguageSource};
use crate::managers::model::ModelManager;
use crate::managers::transcription::{
    post_process_transcription_text, Transcription, TranscriptionManager,
};
use crate::settings::{AppSettings, TranscriptionProvider};
use anyhow::{anyhow, Context, Result};
use std::ops::Range;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Manager};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Deliberately generous: a multi-minute dictation uploaded over a slow link
/// can legitimately take minutes end to end. Past this a request is wedged
/// rather than slow, and an error serves the user better than waiting.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(310);

static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

/// Encode `range` of a recording as a cloud upload without blocking the async
/// executor. The recording is shared because the encoder runs on its own
/// thread, and a copy of a long one is tens of megabytes.
async fn opus_audio_part(
    samples: &Arc<Vec<f32>>,
    range: Range<usize>,
) -> Result<reqwest::multipart::Part> {
    let samples = Arc::clone(samples);
    let audio = tauri::async_runtime::spawn_blocking(move || {
        crate::audio_toolkit::encode_ogg_opus(&samples[range])
    })
    .await
    .context("Audio encoding task failed")?
    .context("Failed to encode recording as Ogg Opus")?;
    Ok(reqwest::multipart::Part::bytes(audio)
        .file_name("recording.ogg")
        .mime_str("audio/ogg")?)
}

/// One client shared by every provider and every dictation. The client owns the
/// connection pool and TLS session cache, so building a fresh one per request
/// pays a full handshake on each dictation.
pub(super) fn http_client() -> Result<&'static reqwest::Client> {
    if let Some(client) = HTTP_CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .context("Failed to create the transcription HTTP client")?;
    Ok(HTTP_CLIENT.get_or_init(|| client))
}

/// Private-use codepoints that bracket a protected span. Text cleanup only
/// rewrites words and punctuation, so it leaves these untouched.
fn protection_marker(index: usize) -> String {
    format!("\u{e000}{index}\u{e001}")
}

/// Raw text from a cloud provider, plus any substrings that must reach the user
/// verbatim. Providers hand this back instead of a finished `String` so that
/// post-processing runs in exactly one place for every cloud target.
#[derive(Debug)]
pub(crate) struct ProviderTranscript {
    text: String,
    protected: Vec<String>,
    appended: Vec<String>,
}

impl ProviderTranscript {
    /// Output with nothing to shield from text cleanup.
    pub(crate) fn plain(text: String) -> Self {
        Self {
            text,
            protected: Vec::new(),
            appended: Vec::new(),
        }
    }

    /// Swap the first occurrence of `span` for a marker that survives cleanup.
    /// A span the provider reported but that isn't present in the text verbatim
    /// can't be located, so it is appended after cleanup instead of dropped.
    pub(crate) fn protect(&mut self, span: String) {
        let marker = protection_marker(self.protected.len());
        if self.text.contains(&span) {
            self.text = self.text.replacen(&span, &marker, 1);
            self.protected.push(span);
        } else {
            self.appended.push(span);
        }
    }

    /// Run text cleanup over the protected text, then restore the spans.
    pub(crate) fn finish(self, settings: &AppSettings) -> String {
        let language_hint = match settings.selected_transcription_provider {
            TranscriptionProvider::CodexAsr | TranscriptionProvider::Openrouter => {
                codex::normalize_language(&settings.selected_language)
            }
            TranscriptionProvider::ElevenlabsScribe => {
                elevenlabs::normalize_language(&settings.selected_language)
            }
            TranscriptionProvider::SuperwhisperScribe => {
                superwhisper::normalize_language(&settings.selected_language)
            }
            TranscriptionProvider::Local => None,
        };
        let evidence = language_hint
            .map(|_| OutputLanguageEvidence::UserSelected(settings.selected_language.clone()))
            .unwrap_or(OutputLanguageEvidence::Unknown);
        let mut cleaned =
            post_process_transcription_text(self.text, settings, false, &evidence, &[]);
        for (index, span) in self.protected.into_iter().enumerate() {
            cleaned = cleaned.replace(&protection_marker(index), &span);
        }
        for span in self.appended {
            if !cleaned.is_empty() {
                cleaned.push(' ');
            }
            cleaned.push_str(&span);
        }
        cleaned
    }
}

pub fn is_cloud_provider(settings: &AppSettings) -> bool {
    settings.selected_transcription_provider != TranscriptionProvider::Local
}

pub fn supports_streaming(app: &AppHandle, settings: &AppSettings) -> bool {
    if is_cloud_provider(settings) {
        return false;
    }
    app.state::<Arc<ModelManager>>()
        .get_model_info(&settings.selected_model)
        .map(|model| model.supports_streaming)
        .unwrap_or(false)
}

/// Starts loading the selected local model when Local is the active provider,
/// and returns whether a load started. Only a dictation sets `raise_notice`.
pub fn prepare_local_model(app: &AppHandle, settings: &AppSettings, raise_notice: bool) -> bool {
    settings.selected_transcription_provider == TranscriptionProvider::Local
        && !settings.selected_model.is_empty()
        && app
            .state::<Arc<TranscriptionManager>>()
            .initiate_model_load(raise_notice)
}

/// The language a cloud transcription ran in: the one picked in settings, or
/// the provider's own detection under Auto.
fn cloud_language(settings: &AppSettings) -> LanguageDecision {
    match settings.selected_language.as_str() {
        "" | "auto" => LanguageDecision {
            language: None,
            source: LanguageSource::Model,
        },
        language => LanguageDecision {
            language: Some(language.to_string()),
            source: LanguageSource::Selected,
        },
    }
}

async fn transcribe_cloud(
    provider: TranscriptionProvider,
    settings: &AppSettings,
    samples: &Arc<Vec<f32>>,
) -> Result<ProviderTranscript> {
    match provider {
        TranscriptionProvider::CodexAsr => {
            let language = codex::normalize_language(&settings.selected_language);
            codex::transcribe(
                &settings.codex_asr_base_url,
                settings.transcription_api_key(provider),
                samples,
                language.as_deref(),
            )
            .await
        }
        TranscriptionProvider::Openrouter => {
            let language = codex::normalize_language(&settings.selected_language);
            openrouter::transcribe(
                settings.transcription_api_key(provider).unwrap_or_default(),
                &settings.openrouter_model,
                samples,
                language.as_deref(),
            )
            .await
        }
        TranscriptionProvider::ElevenlabsScribe => {
            let language = elevenlabs::normalize_language(&settings.selected_language);
            let api_key = settings.transcription_api_key(provider).unwrap_or_default();
            elevenlabs::transcribe(
                api_key,
                samples,
                language.as_deref(),
                settings.elevenlabs_audio_events,
            )
            .await
        }
        TranscriptionProvider::SuperwhisperScribe => {
            let credentials = settings
                .superwhisper_credentials()
                .map_err(|error| anyhow!(error))?;
            let language = superwhisper::normalize_language(&settings.selected_language);
            match settings.superwhisper_model {
                crate::settings::SuperwhisperModel::Scribe => {
                    superwhisper::transcribe(
                        credentials,
                        samples,
                        language.as_deref(),
                        &settings.custom_words,
                        settings.superwhisper_audio_events,
                    )
                    .await
                }
                crate::settings::SuperwhisperModel::S1Voice => {
                    superwhisper_s1::transcribe(
                        credentials,
                        samples,
                        language.as_deref(),
                        &settings.custom_words,
                    )
                    .await
                }
            }
        }
        TranscriptionProvider::Local => Err(anyhow!("Local is not a cloud transcription provider")),
    }
}

/// Transcribes a finished dictation with the active target: the local model's
/// live result or a batch run, or an upload to the selected cloud provider.
pub async fn transcribe_recording(
    app: &AppHandle,
    settings: AppSettings,
    samples: Arc<Vec<f32>>,
) -> Result<Transcription> {
    // The provider is resolved here, when the audio is complete, rather than
    // when recording started. Switching providers mid-dictation is therefore
    // honoured by the transcription that follows, at the cost of a plan
    // (VAD policy, overlay style) that was chosen for the previous provider.
    let manager = Arc::clone(&app.state::<Arc<TranscriptionManager>>());
    if !is_cloud_provider(&settings) {
        return tauri::async_runtime::spawn_blocking(move || {
            // Copies only if the history WAV is still being written from it.
            manager.transcribe_recording(Arc::unwrap_or_clone(samples))
        })
        .await
        .map_err(|err| anyhow!("Transcription task panicked: {}", err))?;
    }

    // Cloud targets never consume a live decode, but one may still be running:
    // the dictation can have started while Local was selected with a streaming
    // model. Tear it down so its worker doesn't leak and block the next
    // `start_stream`.
    manager.cancel_stream();
    transcribe_cloud_clip(&settings, &samples).await
}

/// Transcribes a whole clip with the selected cloud provider: a dictation, a
/// History entry transcribed again, or a file.
pub async fn transcribe_cloud_clip(
    settings: &AppSettings,
    samples: &Arc<Vec<f32>>,
) -> Result<Transcription> {
    let transcript =
        transcribe_cloud(settings.selected_transcription_provider, settings, samples).await?;
    Ok(Transcription {
        text: transcript.finish(settings),
        language: Some(cloud_language(settings)),
    })
}

#[cfg(test)]
mod tests {
    use super::{opus_audio_part, ProviderTranscript};
    use crate::settings::AppSettings;
    use std::sync::Arc;

    #[tokio::test]
    async fn uploads_only_the_given_range_without_keeping_the_recording() {
        let server = wiremock::MockServer::start().await;
        let samples: Arc<Vec<f32>> =
            Arc::new((0..16_000).map(|i| (i as f32 * 0.1).sin()).collect());
        let part = opus_audio_part(&samples, 4_000..12_000).await.unwrap();
        assert_eq!(Arc::strong_count(&samples), 1);

        let form = reqwest::multipart::Form::new().part("file", part);
        reqwest::Client::new()
            .post(server.uri())
            .multipart(form)
            .send()
            .await
            .unwrap();
        let body = &server.received_requests().await.unwrap()[0].body;
        let expected = crate::audio_toolkit::encode_ogg_opus(&samples[4_000..12_000]).unwrap();
        assert!(body
            .windows(expected.len())
            .any(|window| window == expected));
    }

    #[test]
    fn restores_protected_spans_after_cleanup() {
        let settings = AppSettings {
            selected_transcription_provider:
                crate::settings::TranscriptionProvider::ElevenlabsScribe,
            selected_language: "en".to_string(),
            custom_words: vec!["Handy".to_string()],
            ..AppSettings::default()
        };

        let mut transcript = ProviderTranscript::plain("handy um (applause)".to_string());
        transcript.protect("(applause)".to_string());

        assert_eq!(transcript.finish(&settings), "Handy (applause)");
    }

    #[test]
    fn appends_spans_that_are_absent_from_the_text() {
        let mut transcript =
            ProviderTranscript::plain("A complete sentence with punctuation.".to_string());
        transcript.protect("(applause)".to_string());

        assert_eq!(
            transcript.finish(&AppSettings::default()),
            "A complete sentence with punctuation. (applause)"
        );
    }

    #[test]
    fn plain_output_is_only_post_processed() {
        let settings = AppSettings {
            selected_transcription_provider:
                crate::settings::TranscriptionProvider::ElevenlabsScribe,
            selected_language: "en".to_string(),
            custom_words: vec!["Handy".to_string()],
            ..AppSettings::default()
        };

        let transcript = ProviderTranscript::plain("handy um".to_string());
        assert_eq!(transcript.finish(&settings), "Handy");
    }

    #[test]
    fn portuguese_cloud_output_preserves_real_words() {
        let settings = AppSettings {
            selected_transcription_provider:
                crate::settings::TranscriptionProvider::ElevenlabsScribe,
            selected_language: "pt".to_string(),
            ..AppSettings::default()
        };
        assert_eq!(
            ProviderTranscript::plain("eu vi um carro".to_string()).finish(&settings),
            "eu vi um carro"
        );
    }
}
