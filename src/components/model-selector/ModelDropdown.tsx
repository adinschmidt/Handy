import React from "react";
import { useTranslation } from "react-i18next";
import type { ModelInfo, TranscriptionProvider } from "@/bindings";
import {
  getTranslatedModelName,
  getTranslatedModelDescription,
} from "../../lib/utils/modelTranslation";

interface ModelDropdownProps {
  models: ModelInfo[];
  currentModelId: string;
  activeProvider: TranscriptionProvider;
  elevenLabsConfigured: boolean;
  openrouterConfigured: boolean;
  superwhisperConfigured: boolean;
  // A file is transcribing: show the models, but don't let them be picked.
  locked?: boolean;
  onModelSelect: (modelId: string) => void;
  onProviderSelect: (provider: Exclude<TranscriptionProvider, "local">) => void;
}

const ModelDropdown: React.FC<ModelDropdownProps> = ({
  models,
  currentModelId,
  activeProvider,
  elevenLabsConfigured,
  openrouterConfigured,
  superwhisperConfigured,
  locked = false,
  onModelSelect,
  onProviderSelect,
}) => {
  const { t } = useTranslation();
  const downloadedModels = models.filter((m) => m.is_downloaded);

  const handleModelClick = (modelId: string) => {
    if (locked) return;
    onModelSelect(modelId);
  };

  return (
    <div className="absolute bottom-full start-0 mb-2 w-64 max-h-[60vh] overflow-y-auto bg-background border border-line rounded-lg shadow-lg py-2 z-50">
      {locked && (
        <div className="px-3 pb-2 mb-1 text-xs text-ink-2 border-b border-line">
          {t("modelSelector.lockedWhileTranscribing")}
        </div>
      )}
      <div className="px-3 pb-1 text-[10px] font-semibold uppercase tracking-wide text-ink-3">
        {t("settings.models.local.title")}
      </div>
      {downloadedModels.length > 0 ? (
        <div>
          {downloadedModels.map((model) => {
            const isActive =
              activeProvider === "local" && currentModelId === model.id;
            return (
              <div
                key={model.id}
                onClick={() => handleModelClick(model.id)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    handleModelClick(model.id);
                  }
                }}
                tabIndex={locked ? -1 : 0}
                role="button"
                aria-disabled={locked}
                className={`w-full px-3 py-2 text-start transition-colors focus:outline-none ${
                  locked
                    ? "opacity-50 cursor-not-allowed"
                    : "hover:bg-wash cursor-pointer"
                } ${isActive ? "bg-logo-primary/10 text-logo-primary" : ""}`}
              >
                <div className="flex items-center justify-between">
                  <div>
                    <div className="text-sm text-text">
                      {getTranslatedModelName(model, t)}
                      {model.is_custom && (
                        <span className="ms-1.5 text-[10px] font-medium text-ink-3 uppercase">
                          {t("modelSelector.custom")}
                        </span>
                      )}
                      {model.supports_streaming && (
                        <span className="ms-1.5 text-[10px] font-medium text-logo-primary uppercase">
                          {t("modelSelector.streaming")}
                        </span>
                      )}
                    </div>
                    <div className="text-xs text-ink-3 italic pe-4">
                      {getTranslatedModelDescription(model, t)}
                    </div>
                  </div>
                  {isActive && (
                    <div className="text-xs text-logo-primary">
                      {t("modelSelector.active")}
                    </div>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      ) : (
        <div className="px-3 py-2 text-sm text-ink-2">
          {t("modelSelector.noModelsAvailable")}
        </div>
      )}

      <div className="my-1 border-t border-line" />
      <div className="px-3 pb-1 pt-1 text-[10px] font-semibold uppercase tracking-wide text-ink-3">
        {t("settings.models.cloud.title")}
      </div>
      <button
        type="button"
        onClick={() => onProviderSelect("codex_asr")}
        className={`w-full px-3 py-2 text-start hover:bg-wash transition-colors ${
          activeProvider === "codex_asr"
            ? "bg-logo-primary/10 text-logo-primary"
            : ""
        }`}
      >
        <div className="flex items-center justify-between">
          <div>
            <div className="text-sm text-text">
              {t("settings.models.cloud.codex.name")}
            </div>
            <div className="text-xs text-ink-3 italic pe-4">
              {t("settings.models.cloud.codex.shortDescription")}
            </div>
          </div>
          {activeProvider === "codex_asr" && (
            <div className="text-xs text-logo-primary">
              {t("modelSelector.active")}
            </div>
          )}
        </div>
      </button>
      <button
        type="button"
        onClick={() => onProviderSelect("elevenlabs_scribe")}
        disabled={!elevenLabsConfigured}
        title={
          elevenLabsConfigured
            ? undefined
            : t("settings.models.cloud.elevenlabs.keyRequired")
        }
        className={`w-full px-3 py-2 text-start hover:bg-wash transition-colors disabled:cursor-not-allowed disabled:opacity-50 ${
          activeProvider === "elevenlabs_scribe"
            ? "bg-logo-primary/10 text-logo-primary"
            : ""
        }`}
      >
        <div className="flex items-center justify-between">
          <div>
            <div className="text-sm text-text">
              {t("settings.models.cloud.elevenlabs.name")}
            </div>
            <div className="text-xs text-ink-3 italic pe-4">
              {t("settings.models.cloud.elevenlabs.shortDescription")}
            </div>
          </div>
          {activeProvider === "elevenlabs_scribe" && (
            <div className="text-xs text-logo-primary">
              {t("modelSelector.active")}
            </div>
          )}
        </div>
      </button>
      <button
        type="button"
        onClick={() => onProviderSelect("openrouter")}
        disabled={!openrouterConfigured}
        title={
          openrouterConfigured
            ? undefined
            : t("settings.models.cloud.openrouter.keyRequired")
        }
        className={`w-full px-3 py-2 text-start hover:bg-wash transition-colors disabled:cursor-not-allowed disabled:opacity-50 ${
          activeProvider === "openrouter"
            ? "bg-logo-primary/10 text-logo-primary"
            : ""
        }`}
      >
        <div className="flex items-center justify-between">
          <div>
            <div className="text-sm text-text">
              {t("settings.models.cloud.openrouter.name")}
            </div>
            <div className="text-xs text-ink-3 italic pe-4">
              {t("settings.models.cloud.openrouter.shortDescription")}
            </div>
          </div>
          {activeProvider === "openrouter" && (
            <div className="text-xs text-logo-primary">
              {t("modelSelector.active")}
            </div>
          )}
        </div>
      </button>
      <button
        type="button"
        onClick={() => onProviderSelect("superwhisper_scribe")}
        disabled={!superwhisperConfigured}
        title={
          superwhisperConfigured
            ? undefined
            : t("settings.models.cloud.superwhisper.credentialsRequired")
        }
        className={`w-full px-3 py-2 text-start hover:bg-wash transition-colors disabled:cursor-not-allowed disabled:opacity-50 ${
          activeProvider === "superwhisper_scribe"
            ? "bg-logo-primary/10 text-logo-primary"
            : ""
        }`}
      >
        <div className="flex items-center justify-between">
          <div>
            <div className="text-sm text-text">
              {t("settings.models.cloud.superwhisper.name")}
            </div>
            <div className="text-xs text-ink-3 italic pe-4">
              {t("settings.models.cloud.superwhisper.shortDescription")}
            </div>
          </div>
          {activeProvider === "superwhisper_scribe" && (
            <div className="text-xs text-logo-primary">
              {t("modelSelector.active")}
            </div>
          )}
        </div>
      </button>
    </div>
  );
};

export default ModelDropdown;
