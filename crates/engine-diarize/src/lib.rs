//! Bundled Pure-Rust + ONNX Per-Session Speaker Diarization Engine for SeaVoice.
//! Uses `WeSpeaker ResNet34-LM` (`voxceleb_resnet34_LM.onnx`, 256-d embeddings)
//! loaded dynamically via `ort` from `<exe_dir>/runtime/diarize/` (zero Python!).

pub mod cluster;
pub mod embedder;
pub mod fbank;

pub use cluster::{
    cosine_similarity, l2_normalize, ClusterDecision, ClusterSensitivity, SessionClusterer,
    SpeakerPrototype, MAX_PROTOTYPES_PER_SPEAKER, MAX_SPEAKERS_PER_SESSION,
    MIN_NEW_CLUSTER_SPEECH_SEC, MIN_UPDATE_SPEECH_SEC,
};
pub use embedder::{
    resolve_diarizer_assets, should_prefer_gpu, DiarizerAssets, DiarizerStatus, EmbedResult,
    SpeakerEmbedder,
};
pub use fbank::{compute_kaldi_fbank_cmn, trim_silence_for_embedding, NUM_MELS, SAMPLE_RATE};
