//! Pure-Rust Speech Transcription & Voice Activity Detection Engine for SeaVoice.
//! Directly mirrors Hex's native `transcribe.cpp` architecture (zero Python!):
//! - 21 pinned GGUF models with exact repo, commit revision, byte size & SHA-256 checksum
//! - Silero VAD v6.2 GGUF (`silero-vad-v6.2-F32.gguf`) speech-density gate
//! - Bounded GGUF v2/v3 header validator (checks tensor types & bounds without loading weights)
//! - Read-only HuggingFace Hub & Hex cache scanner ("Found on this computer")
//! - Custom GGUF model importer (`custom-<16 hex>` with manifest & SHA-256 receipt)
//! - Resumable `.gguf.partial` downloader with mirror fallback, live SSE progress & atomic promotion
//! - Hex's trailing subtitle-credit & silence-phrase hallucination filter

pub mod catalog;
pub mod download;
pub mod engine;
pub mod found_and_custom;
pub mod gguf_header;
pub mod subtitle_credits;

pub use catalog::{
    check_single_catalog_model_status, choices_for_language, find_catalog_model, language_name,
    resolve_model_path, resolve_silero_vad_path, CatalogModel, ModelRecommendation,
    ModelStatusReport, RecommendationKind, CATALOG_MODELS, LANGUAGES, SILERO_VAD_ARTIFACT,
};
pub use download::{download_catalog_model, download_silero_vad, DownloadEvent, DownloadStage};
pub use engine::{
    available_devices, is_vulkan_compiled, is_vulkan_runtime_available, BackendPreference,
    EngineStatus, SileroVadEngine, TranscribeEngine, TranscribeOutput,
};
pub use found_and_custom::{
    delete_custom_model, import_custom_model_file, list_custom_models, scan_found_models,
    CustomModelManifest, FoundModel,
};
pub use gguf_header::{GgufHeader, TensorTypes};
