use crate::language_detection::LanguageStatus;
use crate::managers::model::ModelManager;
use crate::managers::transcription::TranscriptionManager;
use crate::settings::{get_settings, write_settings, ModelUnloadTimeout, TranscriptionProvider};
use serde::Serialize;
use specta::Type;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Serialize, Type)]
pub struct ModelLoadStatus {
    is_loaded: bool,
    current_model: Option<String>,
}

#[tauri::command]
#[specta::specta]
pub fn set_model_unload_timeout(app: AppHandle, timeout: ModelUnloadTimeout) {
    let mut settings = get_settings(&app);
    settings.model_unload_timeout = timeout;
    write_settings(&app, settings);
}

/// The language transcription on `model_id` will use, for the picker.
#[tauri::command]
#[specta::specta]
pub fn get_language_status(
    app: AppHandle,
    model_manager: State<Arc<ModelManager>>,
    model_id: String,
) -> LanguageStatus {
    let settings = get_settings(&app);
    let model = model_manager.get_model_info(&model_id);
    // The cloud provider card passes its provider rather than a model: cloud
    // providers detect the language themselves and take any code.
    if model.is_none() && crate::transcription_provider::is_cloud_provider(&settings) {
        return match settings.selected_language.as_str() {
            "" | "auto" => LanguageStatus::Auto,
            language => LanguageStatus::Selected {
                language: language.to_string(),
            },
        };
    }
    crate::language_detection::status_for(
        &settings,
        model.as_ref(),
        model_manager.language_detector_path().is_some(),
    )
}

#[tauri::command]
#[specta::specta]
pub fn get_model_load_status(
    transcription_manager: State<Arc<TranscriptionManager>>,
) -> Result<ModelLoadStatus, String> {
    Ok(ModelLoadStatus {
        is_loaded: transcription_manager.is_model_loaded(),
        current_model: transcription_manager.get_current_model(),
    })
}

#[tauri::command]
#[specta::specta]
pub fn unload_model_manually(
    transcription_manager: State<Arc<TranscriptionManager>>,
) -> Result<(), String> {
    transcription_manager.ensure_model_unlocked()?;
    transcription_manager.request_unload();
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn set_transcription_provider(
    app: AppHandle,
    provider: TranscriptionProvider,
) -> Result<(), String> {
    let mut settings = get_settings(&app);
    if provider == TranscriptionProvider::Openrouter {
        if settings.transcription_api_key(provider).is_none() {
            return Err("OpenRouter API key is required".to_string());
        }
        if settings.openrouter_model.trim().is_empty() {
            return Err("Select an OpenRouter transcription model first".to_string());
        }
    }
    // Codex ASR authentication is optional.
    if provider == TranscriptionProvider::ElevenlabsScribe
        && settings.transcription_api_key(provider).is_none()
    {
        return Err("ElevenLabs API key is required".to_string());
    }
    if provider == TranscriptionProvider::SuperwhisperScribe {
        settings.superwhisper_credentials()?;
    }
    settings.selected_transcription_provider = provider;
    write_settings(&app, settings.clone());

    let manager = app.state::<Arc<TranscriptionManager>>();
    match provider {
        TranscriptionProvider::Local => {
            if !settings.selected_model.is_empty() {
                manager.initiate_model_load(false);
            }
        }
        TranscriptionProvider::CodexAsr
        | TranscriptionProvider::Openrouter
        | TranscriptionProvider::ElevenlabsScribe
        | TranscriptionProvider::SuperwhisperScribe => {
            manager
                .unload_model()
                .map_err(|err| format!("Failed to unload local model: {}", err))?;
        }
    }

    let _ = app.emit("transcription-provider-changed", provider);
    crate::tray::update_tray_menu(&app);
    Ok(())
}

fn normalize_codex_base_url(base_url: &str) -> Result<String, String> {
    let normalized = base_url.trim().trim_end_matches('/').to_string();
    if normalized.is_empty() {
        return Err("Codex ASR base URL cannot be empty".to_string());
    }
    let parsed =
        reqwest::Url::parse(&normalized).map_err(|_| "Invalid Codex ASR URL".to_string())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("Codex ASR URL must use http or https".to_string());
    }
    // A base path is fine -- the server may sit behind a reverse proxy. A query
    // or fragment is not: the transcription path is appended to this value, so
    // either one would produce a malformed endpoint. Credentials belong in the
    // API key setting, where they are stored redacted.
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Codex ASR URL must not embed credentials; use the API key field".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Codex ASR URL must not contain a query or fragment".to_string());
    }
    Ok(normalized)
}

#[tauri::command]
#[specta::specta]
pub fn change_codex_asr_base_url(app: AppHandle, base_url: String) -> Result<(), String> {
    let normalized = normalize_codex_base_url(&base_url)?;
    let mut settings = get_settings(&app);
    settings.codex_asr_base_url = normalized;
    write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_transcription_api_key(
    app: AppHandle,
    provider: TranscriptionProvider,
    api_key: String,
) -> Result<(), String> {
    let provider_id = provider
        .api_key_id()
        .ok_or_else(|| "This transcription provider does not use an API key".to_string())?;
    let mut settings = get_settings(&app);
    settings
        .transcription_api_keys
        .insert(provider_id.to_string(), api_key.trim().to_string());
    let reset_provider = provider == TranscriptionProvider::Openrouter
        && api_key.trim().is_empty()
        && settings.selected_transcription_provider == provider;
    if reset_provider {
        settings.selected_transcription_provider = TranscriptionProvider::Local;
    }
    write_settings(&app, settings);
    if reset_provider {
        crate::transcription_provider::prepare_local_model(&app, &get_settings(&app), false);
        let _ = app.emit(
            "transcription-provider-changed",
            TranscriptionProvider::Local,
        );
    }
    crate::tray::update_tray_menu(&app);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_superwhisper_credentials(
    app: AppHandle,
    x_id: String,
    x_license: String,
    x_signature: String,
) -> Result<(), String> {
    let mut settings = get_settings(&app);
    let previous_provider = settings.selected_transcription_provider;
    settings.set_superwhisper_credentials(&x_id, &x_license, &x_signature)?;
    let provider = settings.selected_transcription_provider;
    write_settings(&app, settings);
    if previous_provider != provider {
        crate::transcription_provider::prepare_local_model(&app, &get_settings(&app), false);
        let _ = app.emit("transcription-provider-changed", provider);
    }
    crate::tray::update_tray_menu(&app);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_superwhisper_audio_events(app: AppHandle, enabled: Option<bool>) {
    let mut settings = get_settings(&app);
    settings.superwhisper_audio_events = enabled;
    write_settings(&app, settings);
}

#[tauri::command]
#[specta::specta]
pub fn change_superwhisper_model(app: AppHandle, model: crate::settings::SuperwhisperModel) {
    let mut settings = get_settings(&app);
    settings.superwhisper_model = model;
    write_settings(&app, settings);
}

/// Import only when requested, without launching Superwhisper or sending traffic.
#[tauri::command]
#[specta::specta]
pub async fn import_superwhisper_credentials(
    app: AppHandle,
) -> Result<(), crate::superwhisper_import::SuperwhisperImportError> {
    use crate::superwhisper_import::SuperwhisperImportError;
    #[cfg(target_os = "macos")]
    {
        let path = app
            .path()
            .home_dir()
            .map_err(|_| SuperwhisperImportError::CacheUnavailable)?
            .join("Library/Caches/com.superduper.superwhisper/Cache.db");
        let credentials = tauri::async_runtime::spawn_blocking(move || {
            crate::superwhisper_import::read_credentials(&path)
        })
        .await
        .map_err(|_| SuperwhisperImportError::CacheUnavailable)??;
        change_superwhisper_credentials(
            app,
            credentials.x_id,
            credentials.x_license,
            credentials.x_signature,
        )
        .map_err(|_| SuperwhisperImportError::NoCredentials)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err(SuperwhisperImportError::UnsupportedPlatform)
    }
}

#[tauri::command]
#[specta::specta]
pub async fn fetch_openrouter_models(
    app: AppHandle,
) -> Result<Vec<crate::transcription_provider::openrouter::OpenrouterModel>, String> {
    let settings = get_settings(&app);
    let key = settings
        .transcription_api_key(TranscriptionProvider::Openrouter)
        .ok_or_else(|| "OpenRouter API key is required".to_string())?;
    crate::transcription_provider::openrouter::fetch_models(key)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
#[specta::specta]
pub fn change_openrouter_model(app: AppHandle, model: String) -> Result<(), String> {
    if model.trim().is_empty() {
        return Err("Select an OpenRouter transcription model".to_string());
    }
    let mut settings = get_settings(&app);
    settings.openrouter_model = model.trim().to_string();
    write_settings(&app, settings);
    crate::tray::update_tray_menu(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::normalize_codex_base_url;

    #[test]
    fn validates_and_normalizes_codex_urls() {
        assert_eq!(
            normalize_codex_base_url(" http://127.0.0.1:8788/ ").unwrap(),
            "http://127.0.0.1:8788"
        );
        // A reverse-proxied server under a base path is a supported setup.
        assert_eq!(
            normalize_codex_base_url("https://asr.example.com/codex/").unwrap(),
            "https://asr.example.com/codex"
        );
        assert!(normalize_codex_base_url("").is_err());
        assert!(normalize_codex_base_url("file:///tmp/codex").is_err());
        assert!(normalize_codex_base_url("http://user:secret@localhost:8788").is_err());
        assert!(normalize_codex_base_url("http://localhost:8788/path?token=secret").is_err());
    }
}
