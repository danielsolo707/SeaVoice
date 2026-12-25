//! Hex's exact pinned 21-model GGUF catalog, Silero VAD v6.2 artifact, language tables,
//! benchmark provenance, and SHA-256 verification receipt helpers.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub const AUTO_LANGUAGE: &str = "auto";

pub const PARAKEET_V3_LANGUAGES: &[&str] = &[
    "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv", "lt",
    "mt", "pl", "pt", "ro", "ru", "sk", "sl", "es", "sv", "uk",
];
pub const QWEN_LANGUAGES: &[&str] = &[
    "zh", "en", "yue", "ar", "de", "fr", "es", "pt", "id", "it", "ko", "ru", "th", "vi", "ja",
    "tr", "hi", "ms", "nl", "sv", "da", "fi", "pl", "cs", "fil", "fa", "el", "ro", "hu", "mk",
];
pub const COHERE_LANGUAGES: &[&str] = &[
    "en", "fr", "de", "es", "it", "pt", "nl", "pl", "el", "ar", "ja", "zh", "vi", "ko",
];
pub const GRANITE_SPEECH_5_LANGUAGES: &[&str] = &["en", "fr", "de", "es", "pt", "it", "ja"];
pub const NEMOTRON_3_5_LANGUAGES: &[&str] = &[
    "en", "es", "fr", "de", "it", "pt", "nl", "tr", "ru", "uk", "pl", "cs", "sk", "bg", "hr",
    "ro", "hu", "sv", "da", "fi", "et", "ar", "hi", "ja", "ko", "zh", "vi",
];
pub const NEMOTRON_3_5_LOCALES: &[(&str, &str)] = &[
    ("en", "en-US"),
    ("es", "es-ES"),
    ("fr", "fr-FR"),
    ("de", "de-DE"),
    ("it", "it-IT"),
    ("pt", "pt-BR"),
    ("nl", "nl-NL"),
    ("tr", "tr-TR"),
    ("ru", "ru-RU"),
    ("uk", "uk-UA"),
    ("pl", "pl-PL"),
    ("cs", "cs-CZ"),
    ("sk", "sk-SK"),
    ("bg", "bg-BG"),
    ("hr", "hr-HR"),
    ("ro", "ro-RO"),
    ("hu", "hu-HU"),
    ("sv", "sv-SE"),
    ("da", "da-DK"),
    ("fi", "fi-FI"),
    ("et", "et-EE"),
    ("ar", "ar-AR"),
    ("hi", "hi-IN"),
    ("ja", "ja-JP"),
    ("ko", "ko-KR"),
    ("zh", "zh-CN"),
    ("vi", "vi-VN"),
];

pub const LANGUAGES: &[(&str, &str)] = &[
    (AUTO_LANGUAGE, "Auto"),
    ("en", "English"),
    ("zh", "Mandarin Chinese"),
    ("yue", "Cantonese"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("fa", "Persian"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("pt", "Portuguese"),
    ("it", "Italian"),
    ("ar", "Arabic"),
    ("hi", "Hindi"),
    ("bn", "Bangla"),
    ("vi", "Vietnamese"),
    ("ru", "Russian"),
    ("uk", "Ukrainian"),
    ("nl", "Dutch"),
    ("pl", "Polish"),
    ("tr", "Turkish"),
    ("sv", "Swedish"),
    ("da", "Danish"),
    ("no", "Norwegian"),
    ("fi", "Finnish"),
    ("cs", "Czech"),
    ("el", "Greek"),
    ("ro", "Romanian"),
    ("hu", "Hungarian"),
    ("id", "Indonesian"),
    ("ms", "Malay"),
    ("th", "Thai"),
    ("he", "Hebrew"),
    ("bg", "Bulgarian"),
    ("hr", "Croatian"),
    ("et", "Estonian"),
    ("lv", "Latvian"),
    ("lt", "Lithuanian"),
    ("mt", "Maltese"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("mk", "Macedonian"),
    ("fil", "Filipino"),
    ("km", "Khmer"),
    ("az", "Azerbaijani"),
    ("ca", "Catalan"),
];

pub fn language_name(code: &str) -> &str {
    LANGUAGES
        .iter()
        .find_map(|(c, n)| (*c == code).then_some(*n))
        .unwrap_or(code)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VocabularyUse {
    Bias,
    Prompt,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecommendationKind {
    Recommended,
    Fastest,
    MostAccurate,
    Vocabulary,
}

#[derive(Debug, Clone)]
pub struct GgufArtifactRef {
    pub filename: &'static str,
    pub stored_as: Option<&'static str>,
    pub revision: &'static str,
    pub repository: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    pub architecture: &'static str,
    pub variant: &'static str,
}

impl GgufArtifactRef {
    pub fn local_name(&self) -> &str {
        self.stored_as.unwrap_or(self.filename)
    }

    pub fn download_url(&self, endpoint: &str) -> String {
        format!(
            "{}/{}/resolve/{}/{}",
            endpoint.trim_end_matches('/'),
            self.repository,
            self.revision,
            self.filename
        )
    }
}

/// Silero VAD v6.2 GGUF — exact same artifact Hex uses to keep silence/music away from ASR.
pub const SILERO_VAD_ARTIFACT: GgufArtifactRef = GgufArtifactRef {
    filename: "silero-vad-v6.2-F32.gguf",
    stored_as: None,
    revision: "a9b2d61c20ae4ddf3644edb34969e8185a485448",
    repository: "handy-computer/silero-vad-v6.2-gguf",
    bytes: 1_241_056,
    sha256: "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6",
    architecture: "silero_vad",
    variant: "v6.2",
};

#[derive(Debug, Clone)]
pub struct CatalogModel {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub realtime: &'static str,
    pub word_error_rate: Option<f64>,
    pub error_metric: &'static str, // "WER" | "CER"
    pub streams: bool,
    pub artifact: GgufArtifactRef,
    pub languages: &'static [&'static str],
    pub accepts_language_hint: bool,
    pub supports_language_detection: bool,
    pub vocabulary_use: VocabularyUse,
    pub license: &'static str,
}

impl CatalogModel {
    pub fn supports_language(&self, lang: &str) -> bool {
        if lang == AUTO_LANGUAGE || lang.is_empty() {
            self.supports_language_detection
        } else {
            self.languages.contains(&"*") || self.languages.contains(&lang)
        }
    }

    pub fn runtime_language_hint<'a>(&self, lang: &'a str) -> Option<&'a str> {
        if lang == AUTO_LANGUAGE || lang.is_empty() || !self.accepts_language_hint {
            return None;
        }
        // Hex fix: omit forced `language zh` on Qwen3-ASR so Mandarin-English code-switching stays intact!
        if lang == "zh" && self.artifact.architecture == "qwen3_asr" {
            return None;
        }
        if self.id == "whisper_large_v3_turbo" {
            return match lang {
                "fil" => Some("tl"),
                "nb" => Some("no"),
                other => Some(other),
            };
        }
        if self.id == "nemotron_3_5_asr" {
            return NEMOTRON_3_5_LOCALES
                .iter()
                .find_map(|(c, loc)| (*c == lang).then_some(*loc))
                .or(Some(lang));
        }
        Some(lang)
    }

    pub fn wrong_words_label(&self) -> String {
        match self.word_error_rate {
            Some(wer) if wer > 0.0 => {
                let one_in = (100.0 / wer).round() as u32;
                format!("1 in {one_in} ({wer:.2}% {})", self.error_metric)
            }
            _ => "—".into(),
        }
    }

    pub fn languages_label(&self) -> String {
        if self.languages == ["*"] {
            "99+ (incl. Persian)".into()
        } else if self.languages.len() == 1 {
            language_name(self.languages[0]).into()
        } else {
            format!("{} languages", self.languages.len())
        }
    }

    pub fn size_mb(&self) -> u64 {
        (self.artifact.bytes + 500_000) / 1_000_000
    }
}

/// All 21 pinned GGUF speech models from Hex 3.9.1 (`src/transcription/artifacts.rs` & `definitions.rs`).
pub const CATALOG_MODELS: &[CatalogModel] = &[
    CatalogModel {
        id: "parakeet_unified_en",
        name: "Parakeet Unified English",
        description: "Writes while you speak with instant latency and strong punctuation",
        realtime: "~163x",
        word_error_rate: Some(1.60),
        error_metric: "WER",
        streams: true,
        artifact: GgufArtifactRef {
            filename: "parakeet-unified-en-0.6b-Q8_0.gguf",
            stored_as: None,
            revision: "7e948f21b7bdbac698d3318db9d350f1096f3b6c",
            repository: "handy-computer/parakeet-unified-en-0.6b-gguf",
            bytes: 731_357_568,
            sha256: "4b50b6dd862bf6e346929aaf4f5eaacec003bfa3f56462d6c874b41ef2f38795",
            architecture: "parakeet",
            variant: "unified-en-0.6b",
        },
        languages: &["en"],
        accepts_language_hint: true,
        supports_language_detection: false,
        vocabulary_use: VocabularyUse::Bias,
        license: "CC-BY-4.0",
    },
    CatalogModel {
        id: "parakeet_v2",
        name: "Parakeet v2",
        description: "The proven English model before Parakeet Unified",
        realtime: "~55x",
        word_error_rate: Some(1.69),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "parakeet-tdt-0.6b-v2-Q8_0.gguf",
            stored_as: None,
            revision: "07cee0616125a08ef619729bb47f40ef747e4bc4",
            repository: "handy-computer/parakeet-tdt-0.6b-v2-gguf",
            bytes: 729_574_912,
            sha256: "f0d0e99cebb6d3b83f1f7069b82b5d3c2e39a54545b0da039cb4bafd9c4e5caa",
            architecture: "parakeet",
            variant: "tdt-0.6b-v2",
        },
        languages: &["en"],
        accepts_language_hint: true,
        supports_language_detection: false,
        vocabulary_use: VocabularyUse::Bias,
        license: "CC-BY-4.0",
    },
    CatalogModel {
        id: "parakeet_v3",
        name: "Parakeet v3",
        description: "25 European languages, and it hears which one is spoken",
        realtime: "~33x",
        word_error_rate: Some(1.94),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "parakeet-tdt-0.6b-v3-Q8_0.gguf",
            stored_as: None,
            revision: "85ac09ea12fc4b1112fa76810059364bc6adc9de",
            repository: "handy-computer/parakeet-tdt-0.6b-v3-gguf",
            bytes: 739_508_576,
            sha256: "5859f77944efcd8eafa23a6350731960b2b55b2203df51f319665c807d802cc7",
            architecture: "parakeet",
            variant: "tdt-0.6b-v3",
        },
        languages: PARAKEET_V3_LANGUAGES,
        accepts_language_hint: false,
        supports_language_detection: true,
        vocabulary_use: VocabularyUse::Bias,
        license: "CC-BY-4.0",
    },
    CatalogModel {
        id: "orukeet",
        name: "Orukeet",
        description: "A Parakeet v3 fine-tune, slightly more accurate in 20 of 25 languages",
        realtime: "~33x",
        word_error_rate: Some(1.86),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "orukeet-Q8_0.gguf",
            stored_as: None,
            revision: "c5511a3850fce1cbbfa5d94ef815966e1d99275f",
            repository: "handy-computer/orukeet-gguf",
            bytes: 739_508_704,
            sha256: "68cd64b2a6c3c747f0a9f109884ed75b277c266c0fb8e5888c5a9f4d824fb9f7",
            architecture: "parakeet",
            variant: "tdt-0.6b-orukeet",
        },
        languages: PARAKEET_V3_LANGUAGES,
        accepts_language_hint: false,
        supports_language_detection: true,
        vocabulary_use: VocabularyUse::Bias,
        license: "CC-BY-SA-4.0",
    },
    CatalogModel {
        id: "fluid_speech_pro",
        name: "Fluid Speech Pro",
        description: "A Parakeet v3 retrain with pre-Conformer block for fewer errors",
        realtime: "~33x",
        word_error_rate: None,
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "fluid-speech-pro-Q8_0.gguf",
            stored_as: None,
            revision: "d59dc79f7e04715c5b0ba07f01106f71ebea97dc",
            repository: "TalkMate/fluid-speech-pro-gguf",
            bytes: 741_819_456,
            sha256: "c3848e98e1c54add4ff425e183b1f8cdb2a54ba6d576d08b07a07855634d693c",
            architecture: "parakeet",
            variant: "tdt-0.6b-fluid-speech-pro",
        },
        languages: PARAKEET_V3_LANGUAGES,
        accepts_language_hint: false,
        supports_language_detection: true,
        vocabulary_use: VocabularyUse::Bias,
        license: "CC-BY-4.0",
    },
    CatalogModel {
        id: "whisper_large_v3_turbo",
        name: "Whisper large-v3-turbo",
        description: "Almost any language (incl. Persian), and reads your vocabulary",
        realtime: "~19x",
        word_error_rate: Some(2.01),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "whisper-large-v3-turbo-Q8_0.gguf",
            stored_as: None,
            revision: "d222c9f621c1128299248f2ded4d8a1820519780",
            repository: "handy-computer/whisper-large-v3-turbo-gguf",
            bytes: 886_381_824,
            sha256: "d5e65f2b0828802ae2c231673d31982cebe3a778c95d9494a9f3efee6bd17448",
            architecture: "whisper",
            variant: "whisper-large-v3-turbo",
        },
        languages: &["*"],
        accepts_language_hint: true,
        supports_language_detection: true,
        vocabulary_use: VocabularyUse::Prompt,
        license: "MIT",
    },
    CatalogModel {
        id: "qwen3_asr06_b",
        name: "Qwen3-ASR 0.6B",
        description: "Fast 30-language model (ZH/JA/EN/KO/FA) resilient to movie BGM",
        realtime: "~16x",
        word_error_rate: Some(7.57),
        error_metric: "CER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "Qwen3-ASR-0.6B-Q8_0.gguf",
            stored_as: None,
            revision: "e4e16599b900eb0cb36e524514756bb92eb092b7",
            repository: "handy-computer/Qwen3-ASR-0.6B-gguf",
            bytes: 850_423_456,
            sha256: "f081b2d5e23bd669d92cc331d722a8a0681943b8e6f34b48996fd5c319b5acd8",
            architecture: "qwen3_asr",
            variant: "qwen3-asr-0.6b",
        },
        languages: QWEN_LANGUAGES,
        accepts_language_hint: true,
        supports_language_detection: true,
        vocabulary_use: VocabularyUse::Prompt,
        license: "Apache-2.0",
    },
    CatalogModel {
        id: "qwen3_asr_1_7b",
        name: "Qwen3-ASR 1.7B",
        description: "Flagship Qwen3-ASR accuracy for Mandarin, Japanese, Korean & Persian",
        realtime: "~9x",
        word_error_rate: Some(7.14),
        error_metric: "CER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "Qwen3-ASR-1.7B-Q8_0.gguf",
            stored_as: None,
            revision: "0e0a596e3959c3f3f2ab7d443a5b6f0f4a4bba6f",
            repository: "handy-computer/Qwen3-ASR-1.7B-gguf",
            bytes: 2_185_030_624,
            sha256: "9a0d81792dfea2d5f278b8a63deb3ea6e02139ce42c2301f32ea19c4f77526b7",
            architecture: "qwen3_asr",
            variant: "qwen3-asr-1.7b",
        },
        languages: QWEN_LANGUAGES,
        accepts_language_hint: true,
        supports_language_detection: true,
        vocabulary_use: VocabularyUse::Prompt,
        license: "Apache-2.0",
    },
    CatalogModel {
        id: "qwencleo_asr_1_7b",
        name: "QwenCleo-ASR 1.7B",
        description: "Arabic & Arabic/English code-switching fine-tune of Qwen3-ASR 1.7B",
        realtime: "~9x",
        word_error_rate: Some(19.85),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "QwenCleo-ASR-1.7B-Q8_0.gguf",
            stored_as: None,
            revision: "08c66976a0496e1e3f1a88965eea123631e634fa",
            repository: "reomar15/QwenCleo-ASR-transcribe-cpp-GGUF",
            bytes: 2_185_030_816,
            sha256: "43bae9d5d7a26684b4a0faf1abc6e872b5825cc9147dbb7200da9ff4c5d12f87",
            architecture: "qwen3_asr",
            variant: "qwen3-asr-1.7b",
        },
        languages: &["ar"],
        accepts_language_hint: true,
        supports_language_detection: false,
        vocabulary_use: VocabularyUse::Prompt,
        license: "Apache-2.0",
    },
    CatalogModel {
        id: "ivrit_whisper_large_v3_turbo",
        name: "ivrit.ai Whisper large-v3-turbo",
        description: "Hebrew fine-tune of Whisper large-v3-turbo (38% fewer errors)",
        realtime: "~19x",
        word_error_rate: Some(18.45),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "ivrit-whisper-large-v3-turbo-Q8_0.gguf",
            stored_as: None,
            revision: "a12befaff80add995ac6a8fe10cbb7f38438c7b5",
            repository: "adolan/ivrit-whisper-large-v3-turbo-gguf",
            bytes: 886_381_536,
            sha256: "23756afa3d3c52cd3cb55e259c8373373eba6d19c3858a67531ba2772b7f272f",
            architecture: "whisper",
            variant: "ivrit-whisper-large-v3-turbo",
        },
        languages: &["he"],
        accepts_language_hint: true,
        supports_language_detection: false,
        vocabulary_use: VocabularyUse::Prompt,
        license: "Apache-2.0",
    },
    CatalogModel {
        id: "cohere_transcribe",
        name: "Cohere Transcribe",
        description: "First-gen high-accuracy 14-language Cohere ASR model",
        realtime: "73x",
        word_error_rate: Some(1.27),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "cohere-transcribe-03-2026-Q8_0.gguf",
            stored_as: None,
            revision: "dfa4adebb64f3076b7b6b90b721275cc069cb421",
            repository: "handy-computer/cohere-transcribe-03-2026-gguf",
            bytes: 2_410_655_232,
            sha256: "931916663432fd895423a4291a8400221802b288967ca2d435fc5e3141c9e71e",
            architecture: "cohere_asr",
            variant: "cohere-transcribe-03-2026",
        },
        languages: COHERE_LANGUAGES,
        accepts_language_hint: true,
        supports_language_detection: false,
        vocabulary_use: VocabularyUse::None,
        license: "Apache-2.0",
    },
    CatalogModel {
        id: "cohere_transcribe_2",
        name: "Cohere Transcribe 2",
        description: "Cohere 2.0 in 14 languages, with auto-detect and word timing",
        realtime: "~93x",
        word_error_rate: Some(1.37),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "cohere-transcribe-2.0-Q8_0.gguf",
            stored_as: None,
            revision: "c5ee570b152bafdede71a08da15a10526d889209",
            repository: "handy-computer/cohere-transcribe-2.0-gguf",
            bytes: 2_352_361_856,
            sha256: "5541edf296d1c2eac72aa299d653ad750dc1161c8986e1a3df560c3f1507d9ca",
            architecture: "cohere_v2",
            variant: "cohere-transcribe-2.0",
        },
        languages: COHERE_LANGUAGES,
        accepts_language_hint: true,
        supports_language_detection: true,
        vocabulary_use: VocabularyUse::None,
        license: "Apache-2.0",
    },
    CatalogModel {
        id: "cohere_transcribe_2_nano",
        name: "Cohere Transcribe 2 Nano",
        description: "Compact 0.45B Cohere 2.0 in 14 languages with fast auto-detect",
        realtime: "~110x",
        word_error_rate: Some(1.59),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "cohere-transcribe-2.0-nano-Q8_0.gguf",
            stored_as: None,
            revision: "e964315c3683c5c767418452ccce0819f455ac11",
            repository: "handy-computer/cohere-transcribe-2.0-nano-gguf",
            bytes: 527_797_280,
            sha256: "2afb16bce03e75f2c25aefc3dbc0eaba8734a98a6ddb3bba50147d6b6fcbcd89",
            architecture: "cohere_v2",
            variant: "cohere-transcribe-2.0-nano",
        },
        languages: COHERE_LANGUAGES,
        accepts_language_hint: true,
        supports_language_detection: true,
        vocabulary_use: VocabularyUse::None,
        license: "Apache-2.0",
    },
    CatalogModel {
        id: "underdog_bark_3_pro",
        name: "Underdog Bark 3.0 Pro",
        description: "English Parakeet fine-tune tuned for lowest word error rate",
        realtime: "~33x",
        word_error_rate: Some(1.38),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "underdog-bark-3.0-pro-Q8_0.gguf",
            stored_as: None,
            revision: "5c10586263806666c0a8b4905a3346a7c679803e",
            repository: "joshthomasdev/underdog-bark-3.0-pro-gguf",
            bytes: 739_508_480,
            sha256: "472d151cc1546bd30629c4c25df3a8e555e8990845843ddafe76800c640e9865",
            architecture: "parakeet",
            variant: "tdt-0.6b-bark-3.0-pro",
        },
        languages: &["en"],
        accepts_language_hint: false,
        supports_language_detection: false,
        vocabulary_use: VocabularyUse::Bias,
        license: "CC-BY-4.0",
    },
    CatalogModel {
        id: "underdog_bark_3_clean",
        name: "Underdog Bark 3.0 Clean",
        description: "English Parakeet fine-tune optimized for clean dialogue",
        realtime: "~33x",
        word_error_rate: Some(1.71),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "underdog-bark-3.0-clean-Q8_0.gguf",
            stored_as: None,
            revision: "868701fd53d62c59d759ed1d79e095118f3fa7b9",
            repository: "joshthomasdev/underdog-bark-3.0-clean-gguf",
            bytes: 739_508_480,
            sha256: "42ec2f70a3d14842e322391baf5186b2829f271cc7e396aed25580135ae46fae",
            architecture: "parakeet",
            variant: "tdt-0.6b-bark-3.0-clean",
        },
        languages: &["en"],
        accepts_language_hint: false,
        supports_language_detection: false,
        vocabulary_use: VocabularyUse::Bias,
        license: "CC-BY-4.0",
    },
    CatalogModel {
        id: "parakeet_ultra",
        name: "Parakeet Ultra",
        description: "Moondream post-trained Parakeet TDT 0.6B v3 (25 European langs)",
        realtime: "~33x",
        word_error_rate: Some(1.80),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "parakeet-ultra-Q8_0.gguf",
            stored_as: None,
            revision: "a1539be1b849ea7463b88343e5277b373d0c4ea9",
            repository: "handy-computer/parakeet-ultra-gguf",
            bytes: 740_363_168,
            sha256: "007a59761e9258779f189df396b50d12b83bb5b79e66df4b955c230d2f2a0a59",
            architecture: "parakeet",
            variant: "tdt-0.6b-ultra",
        },
        languages: PARAKEET_V3_LANGUAGES,
        accepts_language_hint: false,
        supports_language_detection: true,
        vocabulary_use: VocabularyUse::Bias,
        license: "CC-BY-4.0",
    },
    CatalogModel {
        id: "nemotron_3_5_asr",
        name: "Nemotron 3.5 ASR",
        description: "Cache-aware streaming 27-language FastConformer RNN-T",
        realtime: "~25x",
        word_error_rate: Some(3.05),
        error_metric: "WER",
        streams: true,
        artifact: GgufArtifactRef {
            filename: "nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf",
            stored_as: None,
            revision: "53ce288f69326b415aeef030cfcb02a08a8096dd",
            repository: "handy-computer/nemotron-3.5-asr-streaming-0.6b-gguf",
            bytes: 751_094_240,
            sha256: "b94545b313b3223fda7b2857a52681da813935c2127643d1e9ff0c23d988089c",
            architecture: "parakeet",
            variant: "nemotron-3.5-asr-streaming-0.6b",
        },
        languages: NEMOTRON_3_5_LANGUAGES,
        accepts_language_hint: true,
        supports_language_detection: true,
        vocabulary_use: VocabularyUse::Bias,
        license: "OpenMDW-1.1",
    },
    CatalogModel {
        id: "gigaam_v3",
        name: "GigaAM v3",
        description: "Fast Russian e2e RNN-T model with casing & punctuation",
        realtime: "~40x",
        word_error_rate: Some(5.37),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "gigaam-v3-e2e-rnnt-Q8_0.gguf",
            stored_as: None,
            revision: "3efd5b39882ceadca5570a8fb9fa1a2c801d6d6d",
            repository: "handy-computer/gigaam-v3-e2e-rnnt-gguf",
            bytes: 273_724_832,
            sha256: "78d63b47723b7f8d78c6113a6ef983b5a86e2a86f6c273e1f5cb6967b1c4467a",
            architecture: "gigaam",
            variant: "gigaam-v3-e2e-rnnt",
        },
        languages: &["ru"],
        accepts_language_hint: false,
        supports_language_detection: false,
        vocabulary_use: VocabularyUse::None,
        license: "MIT",
    },
    CatalogModel {
        id: "nb_whisper_medium",
        name: "NB-Whisper Medium",
        description: "National Library of Norway Whisper Medium Q5_0 fine-tune",
        realtime: "~17x",
        word_error_rate: Some(6.68),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "ggml-model-q5_0.bin",
            stored_as: Some("nb-whisper-medium-q5_0.bin"),
            revision: "0ed074d5985bd56ca4140159a9dbffbc3fb5117e",
            repository: "NbAiLab/nb-whisper-medium",
            bytes: 539_212_484,
            sha256: "18733de634af639a43b0f8c5f5a2ea0920de4c5b32a5570ec130981581c0e5e7",
            architecture: "whisper",
            variant: "whisper-medium",
        },
        languages: &["no"],
        accepts_language_hint: true,
        supports_language_detection: false,
        vocabulary_use: VocabularyUse::Prompt,
        license: "Apache-2.0",
    },
    CatalogModel {
        id: "kb_whisper_medium",
        name: "KB-Whisper Medium",
        description: "National Library of Sweden Whisper Medium Q5_0 fine-tune",
        realtime: "~17x",
        word_error_rate: Some(6.60),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "ggml-model-q5_0.bin",
            stored_as: Some("kb-whisper-medium-q5_0.bin"),
            revision: "0abe10b9d7f75d0902656e5c06c5c4d549604dc5",
            repository: "KBLab/kb-whisper-medium",
            bytes: 539_212_484,
            sha256: "7f8762e0ade9e0073674c0d5acae942a0b1ea98add9baa008ee89c94eaba43d0",
            architecture: "whisper",
            variant: "whisper-medium",
        },
        languages: &["sv"],
        accepts_language_hint: true,
        supports_language_detection: false,
        vocabulary_use: VocabularyUse::Prompt,
        license: "Apache-2.0",
    },
    CatalogModel {
        id: "granite_speech_5",
        name: "Granite Speech 5.0",
        description: "IBM TurboCTC 470M (EN/FR/DE/ES/PT/IT/JA) cased & punctuated",
        realtime: "~25x",
        word_error_rate: Some(4.77),
        error_metric: "WER",
        streams: false,
        artifact: GgufArtifactRef {
            filename: "granite-speech-5.0-470m-turboctc-multilingual-Q8_0.gguf",
            stored_as: None,
            revision: "62f64d9d5ad35989b06caf199cafe7155944a22b",
            repository: "17slever17/granite-speech-5.0-470m-turboctc-multilingual-GGUF",
            bytes: 505_663_136,
            sha256: "f3efdc05b85b3a764bb5bb7022e69f61cafcecc11605c881c6396a6ed07ec91b",
            architecture: "granite_speech5_ctc",
            variant: "granite-speech-5.0-470m-turboctc",
        },
        languages: GRANITE_SPEECH_5_LANGUAGES,
        accepts_language_hint: false,
        supports_language_detection: true,
        vocabulary_use: VocabularyUse::None,
        license: "Apache-2.0",
    },
];

pub fn find_catalog_model(id: &str) -> Option<&'static CatalogModel> {
    CATALOG_MODELS.iter().find(|m| m.id == id)
}

#[derive(Debug, Clone)]
pub struct ModelRecommendation {
    pub model: &'static CatalogModel,
    pub recommendation: RecommendationKind,
}

/// Exact Hex `choices_for_runtime(language)` ranking.
pub fn choices_for_language(language: &str) -> Vec<ModelRecommendation> {
    use RecommendationKind::{Fastest, MostAccurate, Recommended, Vocabulary};
    let picks: Vec<(&str, RecommendationKind)> = match language {
        AUTO_LANGUAGE | "" => vec![
            ("whisper_large_v3_turbo", Recommended),
            ("qwen3_asr06_b", Fastest),
            ("cohere_transcribe_2", MostAccurate),
        ],
        "en" => vec![
            ("parakeet_unified_en", Recommended),
            ("cohere_transcribe_2", MostAccurate),
            ("whisper_large_v3_turbo", Vocabulary),
        ],
        "zh" => vec![
            ("qwen3_asr06_b", Recommended),
            ("qwen3_asr_1_7b", MostAccurate),
            ("cohere_transcribe_2", Fastest),
        ],
        "yue" | "ko" => vec![
            ("qwen3_asr06_b", Recommended),
            ("whisper_large_v3_turbo", Vocabulary),
            ("cohere_transcribe_2", MostAccurate),
        ],
        "ja" => vec![
            ("whisper_large_v3_turbo", Recommended),
            ("qwen3_asr06_b", Fastest),
            ("granite_speech_5", MostAccurate),
        ],
        "el" => vec![
            ("cohere_transcribe_2", Recommended),
            ("whisper_large_v3_turbo", Vocabulary),
            ("parakeet_v3", Fastest),
        ],
        "fi" | "da" => vec![
            ("whisper_large_v3_turbo", Recommended),
            ("parakeet_v3", Fastest),
            ("qwen3_asr06_b", Vocabulary),
        ],
        "mt" => vec![("parakeet_v3", Recommended), ("whisper_large_v3_turbo", Vocabulary)],
        "ar" => vec![
            ("whisper_large_v3_turbo", Recommended),
            ("cohere_transcribe_2", MostAccurate),
            ("qwencleo_asr_1_7b", Fastest),
        ],
        "fa" | "tr" | "ms" | "fil" | "mk" => vec![
            ("whisper_large_v3_turbo", Recommended),
            ("qwen3_asr06_b", Fastest),
            ("qwen3_asr_1_7b", MostAccurate),
        ],
        "he" => vec![
            ("ivrit_whisper_large_v3_turbo", Recommended),
            ("whisper_large_v3_turbo", Vocabulary),
        ],
        "ru" => vec![
            ("gigaam_v3", Recommended),
            ("whisper_large_v3_turbo", Vocabulary),
            ("parakeet_v3", Fastest),
        ],
        "no" => vec![
            ("nb_whisper_medium", Recommended),
            ("whisper_large_v3_turbo", Vocabulary),
        ],
        "sv" => vec![
            ("kb_whisper_medium", Recommended),
            ("parakeet_v3", Fastest),
            ("whisper_large_v3_turbo", Vocabulary),
        ],
        "vi" => vec![
            ("qwen3_asr06_b", Recommended),
            ("cohere_transcribe_2", MostAccurate),
            ("whisper_large_v3_turbo", Vocabulary),
        ],
        l if PARAKEET_V3_LANGUAGES.contains(&l) => vec![
            ("parakeet_v3", Recommended),
            ("orukeet", MostAccurate),
            ("whisper_large_v3_turbo", Vocabulary),
        ],
        l if QWEN_LANGUAGES.contains(&l) => vec![
            ("qwen3_asr06_b", Recommended),
            ("whisper_large_v3_turbo", Vocabulary),
        ],
        _ => vec![
            ("whisper_large_v3_turbo", Recommended),
            ("qwen3_asr06_b", Fastest),
        ],
    };
    picks
        .into_iter()
        .filter_map(|(id, recommendation)| {
            find_catalog_model(id).map(|model| ModelRecommendation {
                model,
                recommendation,
            })
        })
        .collect()
}

// ── Hex-Compatible Verification Receipts & Read-Only Shared Cache Resolution ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationReceipt {
    pub bytes: u64,
    pub sha256: String,
    pub modified_ns: u64,
}

pub fn verification_receipt_path(model_path: &Path) -> PathBuf {
    let fname = model_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("model.gguf");
    model_path.with_file_name(format!("{fname}.verified.json"))
}

pub fn modified_ns(meta: &fs::Metadata) -> Option<u64> {
    meta.modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos()
        .try_into()
        .ok()
}

pub fn write_artifact_receipt(path: &Path, artifact: &GgufArtifactRef) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    let receipt = VerificationReceipt {
        bytes: artifact.bytes,
        sha256: artifact.sha256.to_string(),
        modified_ns: modified_ns(&meta).unwrap_or(0),
    };
    let rpath = verification_receipt_path(path);
    let tmp = rpath.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(&receipt).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    fs::rename(&tmp, &rpath).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn receipt_matches(path: &Path, expected_bytes: u64, expected_sha256: &str) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if meta.len() != expected_bytes {
        return false;
    }
    let rpath = verification_receipt_path(path);
    let Ok(raw) = fs::read_to_string(rpath) else {
        return false;
    };
    let Ok(rec) = serde_json::from_str::<VerificationReceipt>(&raw) else {
        return false;
    };
    rec.bytes == expected_bytes
        && rec.sha256.eq_ignore_ascii_case(expected_sha256)
        && (rec.modified_ns == 0 || modified_ns(&meta) == Some(rec.modified_ns))
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn models_root(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join("gguf")
}

/// Read-only external Hex model directory (`%LOCALAPPDATA%\hex\models`) so models already
/// verified by Hex work instantly in SeaVoice without re-downloading gigabytes!
pub fn hex_shared_models_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let p = PathBuf::from(base).join("hex").join("models");
    p.is_dir().then_some(p)
}

pub fn resolve_artifact_path(data_dir: &Path, artifact: &GgufArtifactRef) -> Option<(PathBuf, &'static str)> {
    let primary = models_root(data_dir).join(artifact.local_name());
    if primary.is_file() {
        if let Ok(m) = fs::metadata(&primary) {
            if m.len() == artifact.bytes {
                return Some((primary, "seavoice"));
            }
        }
    }
    // Check legacy filename too (for NB-Whisper before stored_as rename)
    let legacy = models_root(data_dir).join(artifact.filename);
    if legacy.is_file() {
        if let Ok(m) = fs::metadata(&legacy) {
            if m.len() == artifact.bytes && artifact.stored_as.is_none() {
                return Some((legacy, "seavoice"));
            }
        }
    }
    // Read-only reuse of verified files in %LOCALAPPDATA%\hex\models
    if let Some(hex_dir) = hex_shared_models_dir() {
        let hp = hex_dir.join(artifact.local_name());
        if hp.is_file() {
            if let Ok(m) = fs::metadata(&hp) {
                if m.len() == artifact.bytes {
                    return Some((hp, "hex_shared"));
                }
            }
        }
        let hp_alt = hex_dir.join(artifact.filename);
        if hp_alt.is_file() && receipt_matches(&hp_alt, artifact.bytes, artifact.sha256) {
            return Some((hp_alt, "hex_shared"));
        }
    }
    None
}

pub fn resolve_model_path(data_dir: &Path, model_id: &str) -> Option<(PathBuf, &'static str)> {
    let spec = find_catalog_model(model_id)?;
    resolve_artifact_path(data_dir, &spec.artifact)
}

pub fn resolve_silero_vad_path(data_dir: &Path) -> Option<PathBuf> {
    if let Some(bundled) = engine_local_models::resolve_bundled_file(&format!(
        "models/{}",
        SILERO_VAD_ARTIFACT.local_name()
    )) {
        if fs::metadata(&bundled)
            .map(|m| m.len() == SILERO_VAD_ARTIFACT.bytes)
            .unwrap_or(false)
        {
            return Some(bundled);
        }
    }
    resolve_artifact_path(data_dir, &SILERO_VAD_ARTIFACT).map(|(p, _)| p)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelStatusReport {
    pub id: String,
    pub name: String,
    pub description: String,
    pub architecture: String,
    pub hf_repo: String,
    pub revision: String,
    pub filename: String,
    pub wait_label: String,
    pub accuracy_label: String,
    pub word_error_rate: Option<f64>,
    pub languages_label: String,
    pub languages: Vec<String>,
    pub supports_language_detection: bool,
    pub accepts_language_hint: bool,
    pub supports_vocabulary: bool,
    pub streams: bool,
    pub expected_bytes: u64,
    pub size_bytes_on_disk: u64,
    pub vram_gb: f32,
    pub license: String,
    pub status: String, // "verified" | "incomplete" | "missing"
    pub source: String, // "seavoice" | "hex_shared" | "custom" | "none"
    pub local_path: Option<String>,
    pub is_custom: bool,
    pub recommended_for: Vec<String>,
    pub incomplete_files: Vec<String>,
    pub issues: Vec<String>,
}

fn recommended_langs_map() -> &'static std::collections::HashMap<&'static str, Vec<String>> {
    static MAP: std::sync::OnceLock<std::collections::HashMap<&'static str, Vec<String>>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        let mut map: std::collections::HashMap<&'static str, Vec<String>> =
            std::collections::HashMap::new();
        for &(code, _) in LANGUAGES {
            for rec in choices_for_language(code) {
                map.entry(rec.model.id).or_default().push(code.to_string());
            }
        }
        map
    })
}

/// Fast single-model status check (avoids scanning all 21 catalog models on `api_asr_load`).
pub fn check_single_catalog_model_status(
    data_dir: &Path,
    model_id: &str,
) -> Option<ModelStatusReport> {
    let m = find_catalog_model(model_id)?;
    let root = models_root(data_dir);
    let hex_dir = hex_shared_models_dir();
    Some(build_single_report(m, &root, hex_dir.as_deref(), recommended_langs_map()))
}

fn build_single_report(
    m: &CatalogModel,
    root: &Path,
    hex_dir: Option<&Path>,
    rec_map: &std::collections::HashMap<&'static str, Vec<String>>,
) -> ModelStatusReport {
    let mut status = "missing";
    let mut source = "none";
    let mut size_on_disk = 0u64;
    let mut local_path: Option<String> = None;
    let mut incomplete_files = Vec::new();
    let mut issues = Vec::new();

    let primary = root.join(m.artifact.local_name());
    if primary.is_file() && fs::metadata(&primary).map(|x| x.len()).ok() == Some(m.artifact.bytes) {
        status = "verified";
        source = "seavoice";
        size_on_disk = m.artifact.bytes;
        local_path = Some(primary.to_string_lossy().into_owned());
    } else if m.artifact.stored_as.is_none()
        && root.join(m.artifact.filename).is_file()
        && fs::metadata(root.join(m.artifact.filename)).map(|x| x.len()).ok() == Some(m.artifact.bytes)
    {
        status = "verified";
        source = "seavoice";
        size_on_disk = m.artifact.bytes;
        local_path = Some(root.join(m.artifact.filename).to_string_lossy().into_owned());
    } else if let Some(hd) = hex_dir {
        let hp = hd.join(m.artifact.local_name());
        if hp.is_file() && fs::metadata(&hp).map(|x| x.len()).ok() == Some(m.artifact.bytes) {
            status = "verified";
            source = "hex_shared";
            size_on_disk = m.artifact.bytes;
            local_path = Some(hp.to_string_lossy().into_owned());
        } else {
            let hp_alt = hd.join(m.artifact.filename);
            if hp_alt.is_file() && receipt_matches(&hp_alt, m.artifact.bytes, m.artifact.sha256) {
                status = "verified";
                source = "hex_shared";
                size_on_disk = m.artifact.bytes;
                local_path = Some(hp_alt.to_string_lossy().into_owned());
            }
        }
    }

    if status == "missing" {
        let part = root.join(format!("{}.partial", m.artifact.local_name()));
        if part.is_file() {
            let plen = fs::metadata(&part).map(|x| x.len()).unwrap_or(0);
            if plen > 0 {
                status = "incomplete";
                source = "seavoice";
                size_on_disk = plen;
                incomplete_files.push(format!(
                    "{}.partial ({:.1} MB)",
                    m.artifact.local_name(),
                    plen as f64 / (1024.0 * 1024.0)
                ));
                issues.push(format!(
                    "Partial download ({:.1} / {:.1} MB) ready to resume.",
                    plen as f64 / (1024.0 * 1024.0),
                    m.artifact.bytes as f64 / (1024.0 * 1024.0)
                ));
            }
        } else if let Some(hd) = hex_dir {
            let hpart = hd.join(format!("{}.partial", m.artifact.local_name()));
            if hpart.is_file() {
                let plen = fs::metadata(&hpart).map(|x| x.len()).unwrap_or(0);
                if plen > 0 {
                    issues.push(format!(
                        "Hex has a {:.1} MB partial file (SeaVoice downloads cleanly to its own folder).",
                        plen as f64 / (1024.0 * 1024.0)
                    ));
                }
            }
        }
    }

    ModelStatusReport {
        id: m.id.into(),
        name: m.name.into(),
        description: m.description.into(),
        architecture: m.artifact.architecture.into(),
        hf_repo: m.artifact.repository.into(),
        revision: m.artifact.revision.into(),
        filename: m.artifact.filename.into(),
        wait_label: m.realtime.into(),
        accuracy_label: m.wrong_words_label(),
        word_error_rate: m.word_error_rate,
        languages_label: m.languages_label(),
        languages: m.languages.iter().map(|s| s.to_string()).collect(),
        supports_language_detection: m.supports_language_detection,
        accepts_language_hint: m.accepts_language_hint,
        supports_vocabulary: m.vocabulary_use != VocabularyUse::None,
        streams: m.streams,
        expected_bytes: m.artifact.bytes,
        size_bytes_on_disk: size_on_disk,
        vram_gb: ((m.artifact.bytes as f64 / (1024.0 * 1024.0 * 1024.0)) * 10.0).round()
            as f32
            / 10.0,
        license: m.license.into(),
        status: status.into(),
        source: source.into(),
        local_path,
        is_custom: false,
        recommended_for: rec_map.get(m.id).cloned().unwrap_or_default(),
        incomplete_files,
        issues,
    }
}

pub fn build_catalog_status_reports(data_dir: &Path) -> Vec<ModelStatusReport> {
    let root = models_root(data_dir);
    let hex_dir = hex_shared_models_dir();
    let rec_map = recommended_langs_map();
    CATALOG_MODELS
        .iter()
        .map(|m| build_single_report(m, &root, hex_dir.as_deref(), rec_map))
        .collect()
}
