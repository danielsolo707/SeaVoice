//! SQLite WAL + FTS5 BM25 storage engine for SeaVoice.
//! Powers: Transcript History, Dual-Channel Meetings, Auto-Chapters, Dubbing Projects, and MCP Search.

use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: i64,
    pub title: String,
    pub mode: String,
    pub started: f64,
    pub ended: Option<f64>,
    pub entry_count: i64,
    #[serde(default)]
    pub speaker_count: i64,
    #[serde(default)]
    pub voice_data_bytes: i64,
    #[serde(default)]
    pub duration_sec: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub id: i64,
    pub session_id: i64,
    pub ts: f64,
    pub dur: f64,
    pub speaker: String,
    #[serde(default)]
    pub speaker_id: Option<i64>,
    pub lang: String,
    pub original: String,
    pub translation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSpeaker {
    pub session_id: i64,
    pub speaker_id: i64,
    pub color_idx: i64,
    pub gender_hint: String, // "auto" | "female" | "male"
    pub utterance_count: i64,
    pub total_speech_sec: f64,
    pub first_seen: f64,
    pub last_seen: f64,
    pub merged_into: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeakerPrototypeRow {
    pub id: i64,
    pub session_id: i64,
    pub speaker_id: i64,
    pub dim: usize,
    pub embedding: Vec<f32>,
    pub duration_sec: f64,
    pub quality_score: f64,
    pub created_at: f64,
}

pub fn parse_speaker_id(speaker: &str) -> Option<i64> {
    speaker
        .trim()
        .strip_prefix("spk:")
        .and_then(|n| n.parse::<i64>().ok())
        .filter(|&id| id > 0)
}

fn f32_slice_to_le_bytes(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

fn le_bytes_to_f32_vec(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub entry: TranscriptEntry,
    pub rank: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaginatedSessions {
    pub total: usize,
    pub items: Vec<SessionSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaginatedEntries {
    pub total: usize,
    pub items: Vec<TranscriptEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilteredSearchResults {
    pub total_returned: usize,
    pub has_more: bool,
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeetingChapter {
    pub id: i64,
    pub session_id: i64,
    pub start_ts: f64,
    pub title: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageEventRow {
    pub id: i64,
    pub session_id: Option<i64>,
    pub ts: f64,
    pub task: String,
    pub provider_id: String,
    pub account_id: Option<String>,
    pub model_id: String,
    pub variant: Option<String>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub audio_seconds: f64,
    pub cost_usd: f64,
    pub latency_ms: i64,
    pub ttft_ms: i64,
    pub status: String,
    pub error_kind: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderUsageBucket {
    pub provider_id: String,
    pub requests: i64,
    pub cost_usd: f64,
    pub total_tokens: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageSummary {
    pub requests: i64,
    pub errors: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
    pub cache_read_tokens: i64,
    pub audio_seconds: f64,
    pub cost_usd: f64,
    pub avg_latency_ms: f64,
    pub by_provider: Vec<ProviderUsageBucket>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPrefRow {
    pub model_key: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub last_used_at: f64,
    #[serde(default)]
    pub default_live_variant: Option<String>,
    #[serde(default)]
    pub default_quality_variant: Option<String>,
}

/// Normalize text for multilingual full-text search:
/// - Unifies Arabic/Persian Yeh & Kaf variants (`ي/ى -> ی`, `ك -> ک`, `ۀ -> ه`)
/// - Strips Arabic diacritics, tatweel, zero-width non-joiner (ZWNJ), ZWSP, BiDi marks & BOM
///   so `"نمیخواهم"` matches `"نمی‌خواهم"` seamlessly
/// - Lowercases Latin/Unicode letters
pub fn normalize_search_text(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\u{064b}'..='\u{065f}'
            | '\u{0670}'
            | '\u{0640}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}' => None,
            'ي' | 'ى' => Some('ی'),
            'ك' => Some('ک'),
            'ۀ' => Some('ه'),
            _ => Some(c),
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn contains_cjk(text: &str) -> bool {
    text.chars().any(|ch| {
        let o = ch as u32;
        matches!(
            o,
            0x2E80..=0x2FDF
                | 0x3040..=0x30FF
                | 0x31F0..=0x31FF
                | 0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xAC00..=0xD7AF
                | 0xF900..=0xFAFF
        )
    })
}

pub struct SeaVoiceStore {
    conn: Connection,
}

impl SeaVoiceStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        if let Some(parent) = path.as_ref().parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        let _ = conn.execute_batch(
            "PRAGMA busy_timeout = 3000;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -16000;",
        );
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    /// Strictly read-only SQLite connection (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`).
    /// Never runs DDL migrations, never creates files, and sets `busy_timeout` so concurrent
    /// desktop writes in WAL mode never cause spurious `SQLITE_BUSY` failures.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch(
            "PRAGMA query_only = ON;
             PRAGMA busy_timeout = 3000;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -8000;",
        )?;
        Ok(Self { conn })
    }

    /// Open `path` strictly read-only if it exists on disk; returns `Ok(None)` when absent.
    pub fn open_read_only_if_exists(path: impl AsRef<Path>) -> Result<Option<Self>, StorageError> {
        if !path.as_ref().is_file() {
            return Ok(None);
        }
        Self::open_read_only(path).map(Some)
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        let _ = conn.execute_batch("PRAGMA busy_timeout = 3000; PRAGMA temp_store = MEMORY;");
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<(), StorageError> {
        self.conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS sessions (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 title TEXT NOT NULL DEFAULT '',
                 mode TEXT NOT NULL DEFAULT 'live',
                 started REAL NOT NULL,
                 ended REAL,
                 notes TEXT NOT NULL DEFAULT ''
             );
             CREATE TABLE IF NOT EXISTS entries (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 ts REAL NOT NULL,
                 dur REAL NOT NULL DEFAULT 2.0,
                 speaker TEXT NOT NULL DEFAULT 'them',
                 lang TEXT NOT NULL DEFAULT '',
                 original TEXT NOT NULL,
                 translation TEXT NOT NULL DEFAULT '',
                 original_norm TEXT NOT NULL DEFAULT '',
                 translation_norm TEXT NOT NULL DEFAULT ''
             );
             CREATE INDEX IF NOT EXISTS idx_entries_session ON entries(session_id, ts);
             CREATE INDEX IF NOT EXISTS idx_sessions_mode_started ON sessions(mode, started DESC);
             CREATE TABLE IF NOT EXISTS chapters (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 start_ts REAL NOT NULL,
                 title TEXT NOT NULL,
                 summary TEXT NOT NULL DEFAULT ''
             );
             CREATE TABLE IF NOT EXISTS dub_projects (
                 project_id TEXT PRIMARY KEY,
                 title TEXT NOT NULL,
                 updated_at REAL NOT NULL,
                 payload_json TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS usage_events (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id INTEGER,
                 ts REAL NOT NULL,
                 task TEXT NOT NULL,
                 provider_id TEXT NOT NULL,
                 account_id TEXT,
                 model_id TEXT NOT NULL,
                 variant TEXT,
                 input_tokens INTEGER NOT NULL DEFAULT 0,
                 output_tokens INTEGER NOT NULL DEFAULT 0,
                 reasoning_tokens INTEGER NOT NULL DEFAULT 0,
                 cache_read_tokens INTEGER NOT NULL DEFAULT 0,
                 cache_write_tokens INTEGER NOT NULL DEFAULT 0,
                 audio_seconds REAL NOT NULL DEFAULT 0.0,
                 cost_usd REAL NOT NULL DEFAULT 0.0,
                 latency_ms INTEGER NOT NULL DEFAULT 0,
                 ttft_ms INTEGER NOT NULL DEFAULT 0,
                 status TEXT NOT NULL DEFAULT 'ok',
                 error_kind TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_usage_ts ON usage_events(ts);
             CREATE INDEX IF NOT EXISTS idx_usage_session ON usage_events(session_id);
             CREATE TABLE IF NOT EXISTS model_prefs (
                 model_key TEXT PRIMARY KEY,
                 favorite INTEGER NOT NULL DEFAULT 0,
                 hidden INTEGER NOT NULL DEFAULT 0,
                 last_used_at REAL NOT NULL DEFAULT 0.0,
                 default_live_variant TEXT,
                 default_quality_variant TEXT
             );
             CREATE TABLE IF NOT EXISTS session_speakers (
                 session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 speaker_id INTEGER NOT NULL,
                 color_idx INTEGER NOT NULL DEFAULT 0,
                 gender_hint TEXT NOT NULL DEFAULT 'auto',
                 utterance_count INTEGER NOT NULL DEFAULT 0,
                 total_speech_sec REAL NOT NULL DEFAULT 0.0,
                 first_seen REAL NOT NULL,
                 last_seen REAL NOT NULL,
                 merged_into INTEGER,
                 PRIMARY KEY (session_id, speaker_id)
             );
             CREATE TABLE IF NOT EXISTS session_speaker_prototypes (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 speaker_id INTEGER NOT NULL,
                 dim INTEGER NOT NULL,
                 embedding BLOB NOT NULL,
                 duration_sec REAL NOT NULL DEFAULT 0.0,
                 quality_score REAL NOT NULL DEFAULT 0.0,
                 created_at REAL NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_speaker_proto_session
                 ON session_speaker_prototypes(session_id, speaker_id);",
        )?;

        // Upgrade legacy DBs that predate normalized columns or speaker_id.
        let mut has_norm = false;
        let mut has_speaker_id = false;
        {
            let mut stmt = self.conn.prepare("PRAGMA table_info(entries)")?;
            let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
            for c in cols.flatten() {
                if c == "original_norm" {
                    has_norm = true;
                }
                if c == "speaker_id" {
                    has_speaker_id = true;
                }
            }
        }
        if !has_speaker_id {
            self.conn
                .execute_batch("ALTER TABLE entries ADD COLUMN speaker_id INTEGER;")?;
        }
        let _ = self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_entries_session_speaker ON entries(session_id, speaker_id, ts);",
        );
        let mut upgraded_fts = false;
        if !has_norm {
            self.conn.execute_batch(
                "ALTER TABLE entries ADD COLUMN original_norm TEXT NOT NULL DEFAULT '';
                 ALTER TABLE entries ADD COLUMN translation_norm TEXT NOT NULL DEFAULT '';",
            )?;
            upgraded_fts = true;
        }
        // Check whether existing FTS5 table still indexes un-normalized columns or lacks trigram table.
        let has_trigram: bool = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='entries_fts_trigram'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            > 0;
        let fts_sql: String = self
            .conn
            .query_row(
                "SELECT COALESCE(sql, '') FROM sqlite_master WHERE type='table' AND name='entries_fts'",
                [],
                |r| r.get(0),
            )
            .unwrap_or_default();
        let has_update_trigger: bool = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name='entries_au'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            > 0;
        let fts_needs_rebuild =
            upgraded_fts || !has_trigram || !fts_sql.contains("original_norm");

        if fts_needs_rebuild {
            // Backfill normalized columns for any existing rows.
            let rows: Vec<(i64, String, String)> = {
                let mut stmt = self
                    .conn
                    .prepare("SELECT id, original, translation FROM entries WHERE original_norm = '' AND (original != '' OR translation != '')")?;
                let iter = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                iter.collect::<Result<Vec<_>, _>>()?
            };
            for (id, orig, tr) in rows {
                self.conn.execute(
                    "UPDATE entries SET original_norm = ?1, translation_norm = ?2 WHERE id = ?3",
                    params![normalize_search_text(&orig), normalize_search_text(&tr), id],
                )?;
            }
            self.conn.execute_batch(
                "DROP TRIGGER IF EXISTS entries_ai;
                 DROP TRIGGER IF EXISTS entries_ad;
                 DROP TRIGGER IF EXISTS entries_au;
                 DROP TABLE IF EXISTS entries_fts;
                 DROP TABLE IF EXISTS entries_fts_trigram;
                 CREATE VIRTUAL TABLE entries_fts USING fts5(
                     original_norm,
                     translation_norm,
                     content='entries',
                     content_rowid='id',
                     tokenize='unicode61'
                 );
                 CREATE VIRTUAL TABLE entries_fts_trigram USING fts5(
                     original_norm,
                     translation_norm,
                     content='entries',
                     content_rowid='id',
                     tokenize='trigram'
                 );
                 CREATE TRIGGER entries_ai AFTER INSERT ON entries BEGIN
                     INSERT INTO entries_fts(rowid, original_norm, translation_norm)
                     VALUES (new.id, new.original_norm, new.translation_norm);
                     INSERT INTO entries_fts_trigram(rowid, original_norm, translation_norm)
                     VALUES (new.id, new.original_norm, new.translation_norm);
                 END;
                 CREATE TRIGGER entries_ad AFTER DELETE ON entries BEGIN
                     INSERT INTO entries_fts(entries_fts, rowid, original_norm, translation_norm)
                     VALUES ('delete', old.id, old.original_norm, old.translation_norm);
                     INSERT INTO entries_fts_trigram(entries_fts_trigram, rowid, original_norm, translation_norm)
                     VALUES ('delete', old.id, old.original_norm, old.translation_norm);
                 END;
                 CREATE TRIGGER entries_au AFTER UPDATE OF original_norm, translation_norm ON entries BEGIN
                     INSERT INTO entries_fts(entries_fts, rowid, original_norm, translation_norm)
                     VALUES ('delete', old.id, old.original_norm, old.translation_norm);
                     INSERT INTO entries_fts_trigram(entries_fts_trigram, rowid, original_norm, translation_norm)
                     VALUES ('delete', old.id, old.original_norm, old.translation_norm);
                     INSERT INTO entries_fts(rowid, original_norm, translation_norm)
                     VALUES (new.id, new.original_norm, new.translation_norm);
                     INSERT INTO entries_fts_trigram(rowid, original_norm, translation_norm)
                     VALUES (new.id, new.original_norm, new.translation_norm);
                 END;
                 INSERT INTO entries_fts(entries_fts) VALUES('rebuild');
                 INSERT INTO entries_fts_trigram(entries_fts_trigram) VALUES('rebuild');",
            )?;
        } else if !has_update_trigger {
            self.conn.execute_batch(
                "CREATE TRIGGER entries_au AFTER UPDATE OF original_norm, translation_norm ON entries BEGIN
                     INSERT INTO entries_fts(entries_fts, rowid, original_norm, translation_norm)
                     VALUES ('delete', old.id, old.original_norm, old.translation_norm);
                     INSERT INTO entries_fts_trigram(entries_fts_trigram, rowid, original_norm, translation_norm)
                     VALUES ('delete', old.id, old.original_norm, old.translation_norm);
                     INSERT INTO entries_fts(rowid, original_norm, translation_norm)
                     VALUES (new.id, new.original_norm, new.translation_norm);
                     INSERT INTO entries_fts_trigram(rowid, original_norm, translation_norm)
                     VALUES (new.id, new.original_norm, new.translation_norm);
                 END;",
            )?;
        }
        Ok(())
    }

    pub fn new_session(&self, title: &str, mode: &str, started: f64) -> Result<i64, StorageError> {
        self.conn.execute(
            "INSERT INTO sessions(title, mode, started) VALUES (?1, ?2, ?3)",
            params![title, mode, started],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn end_session(&self, session_id: i64, ended: f64) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE sessions SET ended = ?1 WHERE id = ?2",
            params![ended, session_id],
        )?;
        Ok(())
    }

    pub fn set_session_notes(&self, session_id: i64, title: &str, notes: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE sessions SET title = ?1, notes = ?2 WHERE id = ?3",
            params![title, notes, session_id],
        )?;
        Ok(())
    }

    pub fn rename_session(&self, session_id: i64, title: &str) -> Result<bool, StorageError> {
        let clean = title.trim();
        let changed = self.conn.execute(
            "UPDATE sessions SET title = ?1 WHERE id = ?2",
            params![clean, session_id],
        )?;
        Ok(changed > 0)
    }

    pub fn delete_session(&self, session_id: i64) -> Result<bool, StorageError> {
        let changed = self
            .conn
            .execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
        Ok(changed > 0)
    }

    pub fn clear_session_voice_data(&self, session_id: i64) -> Result<usize, StorageError> {
        let changed = self.conn.execute(
            "DELETE FROM session_speaker_prototypes WHERE session_id = ?1",
            params![session_id],
        )?;
        Ok(changed)
    }

    /// Prune empty or old sessions (or only voice embeddings when `voice_only=true`).
    /// Never touches `exclude_session_id` (the active live session).
    /// Returns `(sessions_deleted, prototypes_deleted)`.
    pub fn prune_sessions(
        &self,
        empty_only: bool,
        older_than_ts: Option<f64>,
        voice_only: bool,
        exclude_session_id: Option<i64>,
    ) -> Result<(usize, usize), StorageError> {
        let excl = exclude_session_id.unwrap_or(-1);
        if voice_only {
            let deleted = if let Some(cutoff) = older_than_ts {
                self.conn.execute(
                    "DELETE FROM session_speaker_prototypes
                     WHERE session_id != ?1
                       AND session_id IN (SELECT id FROM sessions WHERE COALESCE(ended, started) < ?2)",
                    params![excl, cutoff],
                )?
            } else {
                self.conn.execute(
                    "DELETE FROM session_speaker_prototypes WHERE session_id != ?1",
                    params![excl],
                )?
            };
            return Ok((0, deleted));
        }

        let mut deleted_sessions = 0usize;
        if empty_only {
            deleted_sessions += self.conn.execute(
                "DELETE FROM sessions
                 WHERE id != ?1
                   AND id NOT IN (SELECT DISTINCT session_id FROM entries)",
                params![excl],
            )?;
        }
        if let Some(cutoff) = older_than_ts {
            deleted_sessions += self.conn.execute(
                "DELETE FROM sessions
                 WHERE id != ?1
                   AND COALESCE(ended, started) < ?2",
                params![excl, cutoff],
            )?;
        }
        Ok((deleted_sessions, 0))
    }

    pub fn get_session_title(&self, session_id: i64) -> Result<Option<String>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT title FROM sessions WHERE id = ?1")?;
        let mut rows = stmt.query(params![session_id])?;
        if let Some(r) = rows.next()? {
            Ok(Some(r.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn upsert_session_speaker(
        &self,
        session_id: i64,
        speaker_id: i64,
        speech_sec: f64,
        ts: f64,
    ) -> Result<(), StorageError> {
        let color_idx = (speaker_id.max(1) - 1) % 8;
        self.conn.execute(
            "INSERT INTO session_speakers(session_id, speaker_id, color_idx, gender_hint, utterance_count, total_speech_sec, first_seen, last_seen, merged_into)
             VALUES (?1, ?2, ?3, 'auto', 1, ?4, ?5, ?5, NULL)
             ON CONFLICT(session_id, speaker_id) DO UPDATE SET
               utterance_count = utterance_count + 1,
               total_speech_sec = total_speech_sec + excluded.total_speech_sec,
               last_seen = MAX(last_seen, excluded.last_seen)",
            params![session_id, speaker_id, color_idx, speech_sec.max(0.0), ts],
        )?;
        Ok(())
    }

    pub fn list_session_speakers(
        &self,
        session_id: i64,
    ) -> Result<Vec<SessionSpeaker>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT session_id, speaker_id, color_idx, gender_hint, utterance_count,
                    total_speech_sec, first_seen, last_seen, merged_into
             FROM session_speakers
             WHERE session_id = ?1 AND merged_into IS NULL
             ORDER BY speaker_id ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| {
            Ok(SessionSpeaker {
                session_id: r.get(0)?,
                speaker_id: r.get(1)?,
                color_idx: r.get(2)?,
                gender_hint: r.get(3)?,
                utterance_count: r.get(4)?,
                total_speech_sec: r.get(5)?,
                first_seen: r.get(6)?,
                last_seen: r.get(7)?,
                merged_into: r.get(8)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn update_session_speaker(
        &self,
        session_id: i64,
        speaker_id: i64,
        gender_hint: Option<&str>,
        color_idx: Option<i64>,
    ) -> Result<bool, StorageError> {
        let mut changed = 0usize;
        if let Some(g) = gender_hint {
            let norm = match g.trim().to_ascii_lowercase().as_str() {
                "female" | "f" => "female",
                "male" | "m" => "male",
                _ => "auto",
            };
            changed += self.conn.execute(
                "UPDATE session_speakers SET gender_hint = ?1 WHERE session_id = ?2 AND speaker_id = ?3",
                params![norm, session_id, speaker_id],
            )?;
        }
        if let Some(c) = color_idx {
            let idx = c.rem_euclid(8);
            changed += self.conn.execute(
                "UPDATE session_speakers SET color_idx = ?1 WHERE session_id = ?2 AND speaker_id = ?3",
                params![idx, session_id, speaker_id],
            )?;
        }
        Ok(changed > 0)
    }

    pub fn merge_session_speakers(
        &self,
        session_id: i64,
        from_id: i64,
        into_id: i64,
        max_prototypes: usize,
    ) -> Result<usize, StorageError> {
        if from_id == into_id || from_id <= 0 || into_id <= 0 {
            return Ok(0);
        }
        let target_label = format!("spk:{into_id}");
        let tx = self.conn.unchecked_transaction()?;
        let moved_entries = tx.execute(
            "UPDATE entries SET speaker_id = ?1, speaker = ?2
             WHERE session_id = ?3 AND (speaker_id = ?4 OR speaker = ?5)",
            params![into_id, target_label, session_id, from_id, format!("spk:{from_id}")],
        )?;
        let from_stats: Option<(i64, f64, f64, f64)> = tx
            .query_row(
                "SELECT utterance_count, total_speech_sec, first_seen, last_seen
                 FROM session_speakers WHERE session_id = ?1 AND speaker_id = ?2",
                params![session_id, from_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok();
        if let Some((cnt, sec, first_s, last_s)) = from_stats {
            let color_idx = (into_id - 1) % 8;
            tx.execute(
                "INSERT INTO session_speakers(session_id, speaker_id, color_idx, gender_hint, utterance_count, total_speech_sec, first_seen, last_seen, merged_into)
                 VALUES (?1, ?2, ?3, 'auto', ?4, ?5, ?6, ?7, NULL)
                 ON CONFLICT(session_id, speaker_id) DO UPDATE SET
                   utterance_count = utterance_count + excluded.utterance_count,
                   total_speech_sec = total_speech_sec + excluded.total_speech_sec,
                   first_seen = MIN(first_seen, excluded.first_seen),
                   last_seen = MAX(last_seen, excluded.last_seen),
                   merged_into = NULL",
                params![session_id, into_id, color_idx, cnt, sec, first_s, last_s],
            )?;
            tx.execute(
                "UPDATE session_speakers SET merged_into = ?1 WHERE session_id = ?2 AND speaker_id = ?3",
                params![into_id, session_id, from_id],
            )?;
        }
        // Reassign prototypes from `from_id` -> `into_id`, then retain only top `max_prototypes` by quality_score.
        tx.execute(
            "UPDATE session_speaker_prototypes SET speaker_id = ?1 WHERE session_id = ?2 AND speaker_id = ?3",
            params![into_id, session_id, from_id],
        )?;
        let cap = max_prototypes.max(1) as i64;
        tx.execute(
            "DELETE FROM session_speaker_prototypes
             WHERE session_id = ?1 AND speaker_id = ?2
               AND id NOT IN (
                   SELECT id FROM session_speaker_prototypes
                   WHERE session_id = ?1 AND speaker_id = ?2
                   ORDER BY quality_score DESC, duration_sec DESC, id DESC
                   LIMIT ?3
               )",
            params![session_id, into_id, cap],
        )?;
        tx.commit()?;
        Ok(moved_entries)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_speaker_prototype(
        &self,
        session_id: i64,
        speaker_id: i64,
        embedding: &[f32],
        duration_sec: f64,
        quality_score: f64,
        created_at: f64,
        max_per_speaker: usize,
    ) -> Result<(), StorageError> {
        let blob = f32_slice_to_le_bytes(embedding);
        let dim = embedding.len() as i64;
        self.conn.execute(
            "INSERT INTO session_speaker_prototypes(session_id, speaker_id, dim, embedding, duration_sec, quality_score, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![session_id, speaker_id, dim, blob, duration_sec, quality_score, created_at],
        )?;
        let cap = max_per_speaker.max(1) as i64;
        self.conn.execute(
            "DELETE FROM session_speaker_prototypes
             WHERE session_id = ?1 AND speaker_id = ?2
               AND id NOT IN (
                   SELECT id FROM session_speaker_prototypes
                   WHERE session_id = ?1 AND speaker_id = ?2
                   ORDER BY quality_score DESC, duration_sec DESC, id DESC
                   LIMIT ?3
               )",
            params![session_id, speaker_id, cap],
        )?;
        Ok(())
    }

    pub fn load_session_prototypes(
        &self,
        session_id: i64,
    ) -> Result<Vec<SpeakerPrototypeRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, speaker_id, dim, embedding, duration_sec, quality_score, created_at
             FROM session_speaker_prototypes
             WHERE session_id = ?1
             ORDER BY speaker_id ASC, quality_score DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| {
            let blob: Vec<u8> = r.get(4)?;
            let dim: i64 = r.get(3)?;
            Ok(SpeakerPrototypeRow {
                id: r.get(0)?,
                session_id: r.get(1)?,
                speaker_id: r.get(2)?,
                dim: dim.max(0) as usize,
                embedding: le_bytes_to_f32_vec(&blob),
                duration_sec: r.get(5)?,
                quality_score: r.get(6)?,
                created_at: r.get(7)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn add_entry(
        &self,
        session_id: i64,
        ts: f64,
        dur: f64,
        speaker: &str,
        lang: &str,
        original: &str,
        translation: &str,
    ) -> Result<i64, StorageError> {
        self.add_entry_with_speaker_id(
            session_id,
            ts,
            dur,
            speaker,
            parse_speaker_id(speaker),
            lang,
            original,
            translation,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_entry_with_speaker_id(
        &self,
        session_id: i64,
        ts: f64,
        dur: f64,
        speaker: &str,
        speaker_id: Option<i64>,
        lang: &str,
        original: &str,
        translation: &str,
    ) -> Result<i64, StorageError> {
        let orig_norm = normalize_search_text(original);
        let tr_norm = normalize_search_text(translation);
        self.conn.execute(
            "INSERT INTO entries(session_id, ts, dur, speaker, speaker_id, lang, original, translation, original_norm, translation_norm)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![session_id, ts, dur, speaker, speaker_id, lang, original, translation, orig_norm, tr_norm],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_entry_translation(
        &self,
        entry_id: i64,
        translation: &str,
    ) -> Result<bool, StorageError> {
        let tr_norm = normalize_search_text(translation);
        let changed = self.conn.execute(
            "UPDATE entries SET translation = ?1, translation_norm = ?2 WHERE id = ?3",
            params![translation, tr_norm, entry_id],
        )?;
        Ok(changed > 0)
    }

    /// Update the most recent matching cue inside `session_id` only, preventing cross-session
    /// overwrites when in-memory utterance IDs overlap with older SQLite row IDs.
    pub fn update_entry_translation_in_session(
        &self,
        session_id: i64,
        original: &str,
        translation: &str,
    ) -> Result<bool, StorageError> {
        let tr_norm = normalize_search_text(translation);
        let changed = self.conn.execute(
            "UPDATE entries SET translation = ?1, translation_norm = ?2
             WHERE id = (
                 SELECT id FROM entries
                 WHERE session_id = ?3 AND original = ?4
                 ORDER BY id DESC LIMIT 1
             )",
            params![translation, tr_norm, session_id, original],
        )?;
        Ok(changed > 0)
    }

    pub fn add_chapter(
        &self,
        session_id: i64,
        start_ts: f64,
        title: &str,
        summary: &str,
    ) -> Result<i64, StorageError> {
        self.conn.execute(
            "INSERT INTO chapters(session_id, start_ts, title, summary) VALUES (?1, ?2, ?3, ?4)",
            params![session_id, start_ts, title, summary],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn list_sessions(&self, limit: usize) -> Result<Vec<SessionSummary>, StorageError> {
        Ok(self.list_sessions_paginated(limit, 0, None)?.items)
    }

    pub fn list_sessions_paginated(
        &self,
        limit: usize,
        offset: usize,
        mode_filter: Option<&str>,
    ) -> Result<PaginatedSessions, StorageError> {
        let mode_clean = mode_filter.map(str::trim).filter(|s| !s.is_empty());
        let total: i64 = if let Some(mode) = mode_clean {
            self.conn.query_row(
                "SELECT COUNT(*) FROM sessions WHERE mode = ?1",
                params![mode],
                |r| r.get(0),
            )?
        } else {
            self.conn
                .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))?
        };
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<SessionSummary> {
            let dur: f64 = r.get(8)?;
            Ok(SessionSummary {
                id: r.get(0)?,
                title: r.get(1)?,
                mode: r.get(2)?,
                started: r.get(3)?,
                ended: r.get(4)?,
                entry_count: r.get(5)?,
                speaker_count: r.get(6)?,
                voice_data_bytes: r.get(7)?,
                duration_sec: dur.max(0.0),
            })
        };
        let items = if let Some(mode) = mode_clean {
            let mut stmt = self.conn.prepare(
                "SELECT s.id, s.title, s.mode, s.started, s.ended,
                        COUNT(e.id) AS cnt,
                        (SELECT COUNT(*) FROM session_speakers sp WHERE sp.session_id = s.id AND sp.merged_into IS NULL) AS spk_cnt,
                        (SELECT COALESCE(SUM(LENGTH(p.embedding)), 0) FROM session_speaker_prototypes p WHERE p.session_id = s.id) AS voice_bytes,
                        COALESCE(MAX(e.ts + e.dur) - MIN(e.ts), COALESCE(s.ended - s.started, 0.0)) AS dur_sec
                 FROM sessions s
                 LEFT JOIN entries e ON e.session_id = s.id
                 WHERE s.mode = ?1
                 GROUP BY s.id
                 ORDER BY s.started DESC
                 LIMIT ?2 OFFSET ?3",
            )?;
            stmt.query_map(params![mode, limit as i64, offset as i64], map_row)?
                .collect::<Result<Vec<_>, _>>()?
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT s.id, s.title, s.mode, s.started, s.ended,
                        COUNT(e.id) AS cnt,
                        (SELECT COUNT(*) FROM session_speakers sp WHERE sp.session_id = s.id AND sp.merged_into IS NULL) AS spk_cnt,
                        (SELECT COALESCE(SUM(LENGTH(p.embedding)), 0) FROM session_speaker_prototypes p WHERE p.session_id = s.id) AS voice_bytes,
                        COALESCE(MAX(e.ts + e.dur) - MIN(e.ts), COALESCE(s.ended - s.started, 0.0)) AS dur_sec
                 FROM sessions s
                 LEFT JOIN entries e ON e.session_id = s.id
                 GROUP BY s.id
                 ORDER BY s.started DESC
                 LIMIT ?1 OFFSET ?2",
            )?;
            stmt.query_map(params![limit as i64, offset as i64], map_row)?
                .collect::<Result<Vec<_>, _>>()?
        };
        Ok(PaginatedSessions {
            total: total.max(0) as usize,
            items,
        })
    }

    pub fn get_session_summary(
        &self,
        session_id: i64,
    ) -> Result<Option<SessionSummary>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.title, s.mode, s.started, s.ended,
                    COUNT(e.id) AS cnt,
                    (SELECT COUNT(*) FROM session_speakers sp WHERE sp.session_id = s.id AND sp.merged_into IS NULL) AS spk_cnt,
                    (SELECT COALESCE(SUM(LENGTH(p.embedding)), 0) FROM session_speaker_prototypes p WHERE p.session_id = s.id) AS voice_bytes,
                    COALESCE(MAX(e.ts + e.dur) - MIN(e.ts), COALESCE(s.ended - s.started, 0.0)) AS dur_sec
             FROM sessions s
             LEFT JOIN entries e ON e.session_id = s.id
             WHERE s.id = ?1
             GROUP BY s.id",
        )?;
        let mut rows = stmt.query_map(params![session_id], |r| {
            let dur: f64 = r.get(8)?;
            Ok(SessionSummary {
                id: r.get(0)?,
                title: r.get(1)?,
                mode: r.get(2)?,
                started: r.get(3)?,
                ended: r.get(4)?,
                entry_count: r.get(5)?,
                speaker_count: r.get(6)?,
                voice_data_bytes: r.get(7)?,
                duration_sec: dur.max(0.0),
            })
        })?;
        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    }

    pub fn get_entries_paginated(
        &self,
        session_id: i64,
        offset: usize,
        limit: usize,
        speaker_id: Option<i64>,
        lang: Option<&str>,
    ) -> Result<PaginatedEntries, StorageError> {
        let lang_clean = lang
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let spk_label = speaker_id.map(|id| format!("spk:{id}"));
        let total: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM entries
             WHERE session_id = ?1
               AND (?2 IS NULL OR speaker_id = ?2 OR speaker = ?3)
               AND (?4 IS NULL OR LOWER(lang) = ?4)",
            params![session_id, speaker_id, spk_label, lang_clean],
            |r| r.get(0),
        )?;
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, ts, dur, speaker, speaker_id, lang, original, translation
             FROM entries
             WHERE session_id = ?1
               AND (?2 IS NULL OR speaker_id = ?2 OR speaker = ?3)
               AND (?4 IS NULL OR LOWER(lang) = ?4)
             ORDER BY ts ASC, id ASC
             LIMIT ?5 OFFSET ?6",
        )?;
        let items = stmt
            .query_map(
                params![
                    session_id,
                    speaker_id,
                    spk_label,
                    lang_clean,
                    limit as i64,
                    offset as i64
                ],
                |r| {
                    Ok(TranscriptEntry {
                        id: r.get(0)?,
                        session_id: r.get(1)?,
                        ts: r.get(2)?,
                        dur: r.get(3)?,
                        speaker: r.get(4)?,
                        speaker_id: r.get(5)?,
                        lang: r.get(6)?,
                        original: r.get(7)?,
                        translation: r.get(8)?,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(PaginatedEntries {
            total: total.max(0) as usize,
            items,
        })
    }

    pub fn get_entries(&self, session_id: i64) -> Result<Vec<TranscriptEntry>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, ts, dur, speaker, speaker_id, lang, original, translation
             FROM entries WHERE session_id = ?1 ORDER BY ts ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| {
            Ok(TranscriptEntry {
                id: r.get(0)?,
                session_id: r.get(1)?,
                ts: r.get(2)?,
                dur: r.get(3)?,
                speaker: r.get(4)?,
                speaker_id: r.get(5)?,
                lang: r.get(6)?,
                original: r.get(7)?,
                translation: r.get(8)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn get_entry_by_id(&self, entry_id: i64) -> Result<Option<TranscriptEntry>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, ts, dur, speaker, speaker_id, lang, original, translation
             FROM entries WHERE id = ?1 LIMIT 1",
        )?;
        let mut rows = stmt.query_map(params![entry_id], |r| {
            Ok(TranscriptEntry {
                id: r.get(0)?,
                session_id: r.get(1)?,
                ts: r.get(2)?,
                dur: r.get(3)?,
                speaker: r.get(4)?,
                speaker_id: r.get(5)?,
                lang: r.get(6)?,
                original: r.get(7)?,
                translation: r.get(8)?,
            })
        })?;
        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    }

    pub fn get_chapters(&self, session_id: i64) -> Result<Vec<MeetingChapter>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, start_ts, title, summary
             FROM chapters WHERE session_id = ?1 ORDER BY start_ts ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| {
            Ok(MeetingChapter {
                id: r.get(0)?,
                session_id: r.get(1)?,
                start_ts: r.get(2)?,
                title: r.get(3)?,
                summary: r.get(4)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// BM25-ranked full-text search across original & translated transcripts:
    /// - Persian/Arabic ZWNJ, Yeh/Kaf & diacritic normalization
    /// - CJK substring search via FTS5 `trigram` (3+ chars) and `LIKE` fallback (1–2 chars)
    /// - Safe phrase quoting so special punctuation never breaks FTS5 syntax
    pub fn search_bm25(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, StorageError> {
        let norm = normalize_search_text(query);
        let trimmed = norm.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let safe_q = trimmed
            .split_whitespace()
            .map(|w| format!("\"{}\"", w.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" ");

        let run_fts = |table: &str| -> Result<Vec<SearchHit>, StorageError> {
            let sql = format!(
                "SELECT e.id, e.session_id, e.ts, e.dur, e.speaker, e.speaker_id, e.lang, e.original, e.translation,
                        bm25({table}) AS rank
                 FROM {table}
                 JOIN entries e ON e.id = {table}.rowid
                 WHERE {table} MATCH ?1
                 ORDER BY rank ASC, e.ts DESC
                 LIMIT ?2"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params![safe_q, limit as i64], |r| {
                Ok(SearchHit {
                    entry: TranscriptEntry {
                        id: r.get(0)?,
                        session_id: r.get(1)?,
                        ts: r.get(2)?,
                        dur: r.get(3)?,
                        speaker: r.get(4)?,
                        speaker_id: r.get(5)?,
                        lang: r.get(6)?,
                        original: r.get(7)?,
                        translation: r.get(8)?,
                    },
                    rank: r.get(9)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        };

        let is_cjk = contains_cjk(trimmed);
        let char_len = trimmed.chars().count();
        if is_cjk {
            if char_len >= 3 {
                let hits = run_fts("entries_fts_trigram")?;
                if !hits.is_empty() {
                    return Ok(hits);
                }
            }
            let escaped = trimmed
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let pattern = format!("%{escaped}%");
            let mut stmt = self.conn.prepare(
                "SELECT id, session_id, ts, dur, speaker, speaker_id, lang, original, translation
                 FROM entries
                 WHERE original_norm LIKE ?1 ESCAPE '\\' OR translation_norm LIKE ?1 ESCAPE '\\'
                 ORDER BY ts DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![pattern, limit as i64], |r| {
                Ok(SearchHit {
                    entry: TranscriptEntry {
                        id: r.get(0)?,
                        session_id: r.get(1)?,
                        ts: r.get(2)?,
                        dur: r.get(3)?,
                        speaker: r.get(4)?,
                        speaker_id: r.get(5)?,
                        lang: r.get(6)?,
                        original: r.get(7)?,
                        translation: r.get(8)?,
                    },
                    rank: 0.0,
                })
            })?;
            return rows.collect::<Result<Vec<_>, _>>().map_err(Into::into);
        }

        let hits = run_fts("entries_fts")?;
        if !hits.is_empty() || char_len < 3 {
            return Ok(hits);
        }
        run_fts("entries_fts_trigram")
    }

    /// Scalable paginated & filtered full-text search (supports `session_id`, `speaker_id`, `lang`).
    /// Queries `limit + 1` rows to compute `has_more` without a second full-index count scan.
    pub fn search_bm25_filtered(
        &self,
        query: &str,
        limit: usize,
        offset: usize,
        session_id: Option<i64>,
        speaker_id: Option<i64>,
        lang: Option<&str>,
    ) -> Result<FilteredSearchResults, StorageError> {
        let norm = normalize_search_text(query);
        let trimmed = norm.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(FilteredSearchResults {
                total_returned: 0,
                has_more: false,
                hits: Vec::new(),
            });
        }
        let safe_q = trimmed
            .split_whitespace()
            .map(|w| format!("\"{}\"", w.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" ");
        let lang_clean = lang
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let spk_label = speaker_id.map(|id| format!("spk:{id}"));
        let fetch_limit = (limit.saturating_add(1)) as i64;
        let offset_i64 = offset as i64;

        let run_fts = |table: &str| -> Result<Vec<SearchHit>, StorageError> {
            let sql = format!(
                "SELECT e.id, e.session_id, e.ts, e.dur, e.speaker, e.speaker_id, e.lang, e.original, e.translation,
                        bm25({table}) AS rank
                 FROM {table}
                 JOIN entries e ON e.id = {table}.rowid
                 WHERE {table} MATCH ?1
                   AND (?2 IS NULL OR e.session_id = ?2)
                   AND (?3 IS NULL OR e.speaker_id = ?3 OR e.speaker = ?4)
                   AND (?5 IS NULL OR LOWER(e.lang) = ?5)
                 ORDER BY rank ASC, e.ts DESC
                 LIMIT ?6 OFFSET ?7"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(
                params![
                    safe_q,
                    session_id,
                    speaker_id,
                    spk_label,
                    lang_clean,
                    fetch_limit,
                    offset_i64
                ],
                |r| {
                    Ok(SearchHit {
                        entry: TranscriptEntry {
                            id: r.get(0)?,
                            session_id: r.get(1)?,
                            ts: r.get(2)?,
                            dur: r.get(3)?,
                            speaker: r.get(4)?,
                            speaker_id: r.get(5)?,
                            lang: r.get(6)?,
                            original: r.get(7)?,
                            translation: r.get(8)?,
                        },
                        rank: r.get(9)?,
                    })
                },
            )?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        };

        let finish = |mut hits: Vec<SearchHit>| -> FilteredSearchResults {
            let has_more = hits.len() > limit;
            if has_more {
                hits.truncate(limit);
            }
            let total_returned = hits.len();
            FilteredSearchResults {
                total_returned,
                has_more,
                hits,
            }
        };

        let is_cjk = contains_cjk(trimmed);
        let char_len = trimmed.chars().count();
        if is_cjk {
            if char_len >= 3 {
                let hits = run_fts("entries_fts_trigram")?;
                if !hits.is_empty() {
                    return Ok(finish(hits));
                }
            }
            let escaped = trimmed
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let pattern = format!("%{escaped}%");
            let mut stmt = self.conn.prepare(
                "SELECT id, session_id, ts, dur, speaker, speaker_id, lang, original, translation
                 FROM entries
                 WHERE (original_norm LIKE ?1 ESCAPE '\\' OR translation_norm LIKE ?1 ESCAPE '\\')
                   AND (?2 IS NULL OR session_id = ?2)
                   AND (?3 IS NULL OR speaker_id = ?3 OR speaker = ?4)
                   AND (?5 IS NULL OR LOWER(lang) = ?5)
                 ORDER BY ts DESC
                 LIMIT ?6 OFFSET ?7",
            )?;
            let hits = stmt
                .query_map(
                    params![
                        pattern,
                        session_id,
                        speaker_id,
                        spk_label,
                        lang_clean,
                        fetch_limit,
                        offset_i64
                    ],
                    |r| {
                        Ok(SearchHit {
                            entry: TranscriptEntry {
                                id: r.get(0)?,
                                session_id: r.get(1)?,
                                ts: r.get(2)?,
                                dur: r.get(3)?,
                                speaker: r.get(4)?,
                                speaker_id: r.get(5)?,
                                lang: r.get(6)?,
                                original: r.get(7)?,
                                translation: r.get(8)?,
                            },
                            rank: 0.0,
                        })
                    },
                )?
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(finish(hits));
        }

        let hits = run_fts("entries_fts")?;
        if !hits.is_empty() || char_len < 3 {
            return Ok(finish(hits));
        }
        Ok(finish(run_fts("entries_fts_trigram")?))
    }

    pub fn save_dub_project(&self, project_id: &str, title: &str, updated_at: f64, payload_json: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO dub_projects(project_id, title, updated_at, payload_json)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(project_id) DO UPDATE SET
               title = excluded.title,
               updated_at = excluded.updated_at,
               payload_json = excluded.payload_json",
            params![project_id, title, updated_at, payload_json],
        )?;
        Ok(())
    }

    pub fn load_dub_project(&self, project_id: &str) -> Result<Option<String>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload_json FROM dub_projects WHERE project_id = ?1")?;
        let mut rows = stmt.query(params![project_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }

    pub fn add_usage_event(&self, ev: &UsageEventRow) -> Result<i64, StorageError> {
        self.conn.execute(
            "INSERT INTO usage_events(
                session_id, ts, task, provider_id, account_id, model_id, variant,
                input_tokens, output_tokens, reasoning_tokens, cache_read_tokens, cache_write_tokens,
                audio_seconds, cost_usd, latency_ms, ttft_ms, status, error_kind
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
            params![
                ev.session_id,
                ev.ts,
                ev.task,
                ev.provider_id,
                ev.account_id,
                ev.model_id,
                ev.variant,
                ev.input_tokens,
                ev.output_tokens,
                ev.reasoning_tokens,
                ev.cache_read_tokens,
                ev.cache_write_tokens,
                ev.audio_seconds,
                ev.cost_usd,
                ev.latency_ms,
                ev.ttft_ms,
                ev.status,
                ev.error_kind,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn usage_total_cost(&self, since_ts: f64, session_id: Option<i64>) -> Result<f64, StorageError> {
        let cost: f64 = match session_id {
            Some(sid) => self.conn.query_row(
                "SELECT COALESCE(SUM(cost_usd), 0.0) FROM usage_events WHERE ts >= ?1 AND session_id = ?2",
                params![since_ts, sid],
                |r| r.get(0),
            )?,
            None => self.conn.query_row(
                "SELECT COALESCE(SUM(cost_usd), 0.0) FROM usage_events WHERE ts >= ?1",
                params![since_ts],
                |r| r.get(0),
            )?,
        };
        Ok(cost)
    }

    pub fn usage_summary(&self, since_ts: f64, session_id: Option<i64>) -> Result<UsageSummary, StorageError> {
        let (requests, errors, in_tok, out_tok, r_tok, cr_tok, aud_sec, cost_usd, avg_lat): (i64, i64, i64, i64, i64, i64, f64, f64, f64) = match session_id {
            Some(sid) => self.conn.query_row(
                "SELECT COUNT(*), SUM(CASE WHEN status != 'ok' THEN 1 ELSE 0 END),
                        COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0),
                        COALESCE(SUM(reasoning_tokens),0), COALESCE(SUM(cache_read_tokens),0),
                        COALESCE(SUM(audio_seconds),0.0), COALESCE(SUM(cost_usd),0.0),
                        COALESCE(AVG(NULLIF(latency_ms, 0)), 0.0)
                 FROM usage_events WHERE ts >= ?1 AND session_id = ?2",
                params![since_ts, sid],
                |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0), r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
            )?,
            None => self.conn.query_row(
                "SELECT COUNT(*), SUM(CASE WHEN status != 'ok' THEN 1 ELSE 0 END),
                        COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0),
                        COALESCE(SUM(reasoning_tokens),0), COALESCE(SUM(cache_read_tokens),0),
                        COALESCE(SUM(audio_seconds),0.0), COALESCE(SUM(cost_usd),0.0),
                        COALESCE(AVG(NULLIF(latency_ms, 0)), 0.0)
                 FROM usage_events WHERE ts >= ?1",
                params![since_ts],
                |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0), r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
            )?,
        };
        let mut by_provider = Vec::new();
        let sql = if session_id.is_some() {
            "SELECT provider_id, COUNT(*), COALESCE(SUM(cost_usd),0.0), COALESCE(SUM(input_tokens + output_tokens),0)
             FROM usage_events WHERE ts >= ?1 AND session_id = ?2 GROUP BY provider_id ORDER BY 3 DESC, 2 DESC"
        } else {
            "SELECT provider_id, COUNT(*), COALESCE(SUM(cost_usd),0.0), COALESCE(SUM(input_tokens + output_tokens),0)
             FROM usage_events WHERE ts >= ?1 GROUP BY provider_id ORDER BY 3 DESC, 2 DESC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let map_row = |r: &rusqlite::Row<'_>| Ok(ProviderUsageBucket {
            provider_id: r.get(0)?,
            requests: r.get(1)?,
            cost_usd: r.get(2)?,
            total_tokens: r.get(3)?,
        });
        let rows = if let Some(sid) = session_id {
            stmt.query_map(params![since_ts, sid], map_row)?.collect::<Result<Vec<_>, _>>()?
        } else {
            stmt.query_map(params![since_ts], map_row)?.collect::<Result<Vec<_>, _>>()?
        };
        by_provider.extend(rows);
        Ok(UsageSummary {
            requests,
            errors,
            input_tokens: in_tok,
            output_tokens: out_tok,
            reasoning_tokens: r_tok,
            cache_read_tokens: cr_tok,
            audio_seconds: aud_sec,
            cost_usd,
            avg_latency_ms: avg_lat,
            by_provider,
        })
    }

    pub fn list_usage_events(&self, session_id: Option<i64>, limit: usize) -> Result<Vec<UsageEventRow>, StorageError> {
        let map_row = |r: &rusqlite::Row<'_>| Ok(UsageEventRow {
            id: r.get(0)?,
            session_id: r.get(1)?,
            ts: r.get(2)?,
            task: r.get(3)?,
            provider_id: r.get(4)?,
            account_id: r.get(5)?,
            model_id: r.get(6)?,
            variant: r.get(7)?,
            input_tokens: r.get(8)?,
            output_tokens: r.get(9)?,
            reasoning_tokens: r.get(10)?,
            cache_read_tokens: r.get(11)?,
            cache_write_tokens: r.get(12)?,
            audio_seconds: r.get(13)?,
            cost_usd: r.get(14)?,
            latency_ms: r.get(15)?,
            ttft_ms: r.get(16)?,
            status: r.get(17)?,
            error_kind: r.get(18)?,
        });
        let sql = if session_id.is_some() {
            "SELECT id,session_id,ts,task,provider_id,account_id,model_id,variant,input_tokens,output_tokens,reasoning_tokens,cache_read_tokens,cache_write_tokens,audio_seconds,cost_usd,latency_ms,ttft_ms,status,error_kind FROM usage_events WHERE session_id = ?1 ORDER BY id DESC LIMIT ?2"
        } else {
            "SELECT id,session_id,ts,task,provider_id,account_id,model_id,variant,input_tokens,output_tokens,reasoning_tokens,cache_read_tokens,cache_write_tokens,audio_seconds,cost_usd,latency_ms,ttft_ms,status,error_kind FROM usage_events ORDER BY id DESC LIMIT ?1"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let out = if let Some(sid) = session_id {
            stmt.query_map(params![sid, limit as i64], map_row)?.collect::<Result<Vec<_>, _>>()?
        } else {
            stmt.query_map(params![limit as i64], map_row)?.collect::<Result<Vec<_>, _>>()?
        };
        Ok(out)
    }

    pub fn list_model_prefs(&self) -> Result<Vec<ModelPrefRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT model_key, favorite, hidden, last_used_at, default_live_variant, default_quality_variant FROM model_prefs",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ModelPrefRow {
                model_key: r.get(0)?,
                favorite: r.get::<_, i64>(1)? != 0,
                hidden: r.get::<_, i64>(2)? != 0,
                last_used_at: r.get(3)?,
                default_live_variant: r.get(4)?,
                default_quality_variant: r.get(5)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn upsert_model_pref(&self, pref: &ModelPrefRow) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO model_prefs(model_key, favorite, hidden, last_used_at, default_live_variant, default_quality_variant)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(model_key) DO UPDATE SET
               favorite = excluded.favorite,
               hidden = excluded.hidden,
               last_used_at = excluded.last_used_at,
               default_live_variant = excluded.default_live_variant,
               default_quality_variant = excluded.default_quality_variant",
            params![
                pref.model_key,
                i64::from(pref.favorite),
                i64::from(pref.hidden),
                pref.last_used_at,
                pref.default_live_variant,
                pref.default_quality_variant,
            ],
        )?;
        Ok(())
    }
}

fn format_srt_ts(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let h = ms / 3_600_000;
    let m = (ms % 3_600_000) / 60_000;
    let s = (ms % 60_000) / 1_000;
    let rem = ms % 1_000;
    format!("{h:02}:{m:02}:{s:02},{rem:03}")
}

fn speaker_display_prefix(e: &TranscriptEntry) -> Option<String> {
    if e.speaker == "you" {
        return Some("[You] ".into());
    }
    if let Some(id) = e.speaker_id.or_else(|| parse_speaker_id(&e.speaker)) {
        return Some(format!("[Speaker {id}] "));
    }
    None
}

pub fn render_srt(entries: &[TranscriptEntry]) -> String {
    render_srt_opts(entries, false)
}

pub fn render_srt_opts(entries: &[TranscriptEntry], include_speakers: bool) -> String {
    let Some(first) = entries.first() else {
        return String::new();
    };
    let origin = first.ts;
    let mut out = String::new();
    for (i, e) in entries.iter().enumerate() {
        let start = (e.ts - origin).max(0.0);
        let mut end = start + e.dur.max(1.2);
        // Prevent overlapping cues when dialogue cadence is faster than `dur`.
        if let Some(next) = entries.get(i + 1) {
            let next_start = (next.ts - origin).max(start);
            if next_start > start + 0.35 && end > next_start - 0.05 {
                end = next_start - 0.05;
            }
        }
        let prefix = if include_speakers {
            speaker_display_prefix(e).unwrap_or_default()
        } else {
            String::new()
        };
        out.push_str(&format!("{}\n{} --> {}\n", i + 1, format_srt_ts(start), format_srt_ts(end)));
        if !e.translation.is_empty() {
            out.push_str(&prefix);
            out.push_str(&e.translation);
            out.push('\n');
        }
        if !e.original.is_empty() {
            if e.translation.is_empty() {
                out.push_str(&prefix);
            }
            out.push_str(&e.original);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

fn format_ass_ts(seconds: f64) -> String {
    let cs = (seconds.max(0.0) * 100.0).round() as u64;
    let h = cs / 360_000;
    let m = (cs % 360_000) / 6_000;
    let s = (cs % 6_000) / 100;
    let rem = cs % 100;
    format!("{h}:{m:02}:{s:02}.{rem:02}")
}

fn contains_rtl(text: &str) -> bool {
    text.chars().any(|c| {
        let o = c as u32;
        matches!(o, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
    })
}

fn escape_ass_text(text: &str) -> String {
    let clean = text
        .replace('\r', "")
        .replace('\n', "\\N")
        .replace('{', "(")
        .replace('}', ")");
    if contains_rtl(&clean) {
        // Wrap RTL Persian/Arabic lines in RLE..PDF so punctuation stays on the left end in libass/VLC/mpv.
        format!("\u{202B}{clean}\u{202C}")
    } else {
        clean
    }
}

/// Export dual-line styled ASS (SubStation Alpha v4+) subtitles with independent
/// Original/Translation styles, non-overlapping centisecond timestamps, and RTL BiDi wrapping.
pub fn render_ass(title: &str, entries: &[TranscriptEntry]) -> String {
    render_ass_opts(title, entries, false)
}

pub fn render_ass_opts(
    title: &str,
    entries: &[TranscriptEntry],
    include_speakers: bool,
) -> String {
    let safe_title = if title.trim().is_empty() {
        "SeaVoice Subtitles"
    } else {
        title.trim()
    };
    let mut out = format!(
        "[Script Info]\n\
         Title: {safe_title}\n\
         ScriptType: v4.00+\n\
         PlayResX: 1920\n\
         PlayResY: 1080\n\
         WrapStyle: 0\n\
         ScaledBorderAndShadow: yes\n\n\
         [V4+ Styles]\n\
         Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
         Style: Translation,Vazirmatn,54,&H00F2F8D7,&H000000FF,&H00121517,&H80000000,-1,0,0,0,100,100,0,0,1,2.6,1.2,2,80,80,58,1\n\
         Style: Original,Vazirmatn,36,&H00E0EAE2,&H000000FF,&H00121517,&H80000000,0,0,0,0,100,100,0,0,1,1.8,0.8,2,80,80,126,1\n\n\
         [Events]\n\
         Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
    );
    let Some(first) = entries.first() else {
        return out;
    };
    let origin = first.ts;
    for (i, e) in entries.iter().enumerate() {
        let start = (e.ts - origin).max(0.0);
        let mut end = start + e.dur.max(1.2);
        if let Some(next) = entries.get(i + 1) {
            let next_start = (next.ts - origin).max(start);
            if next_start > start + 0.35 && end > next_start - 0.05 {
                end = next_start - 0.05;
            }
        }
        let s_ts = format_ass_ts(start);
        let e_ts = format_ass_ts(end);
        let prefix = if include_speakers {
            speaker_display_prefix(e).unwrap_or_default()
        } else {
            String::new()
        };
        if !e.original.trim().is_empty() {
            let orig_text = if e.translation.trim().is_empty() {
                format!("{prefix}{}", e.original)
            } else {
                e.original.clone()
            };
            out.push_str(&format!(
                "Dialogue: 0,{s_ts},{e_ts},Original,{},0,0,0,,{}\n",
                e.speaker,
                escape_ass_text(&orig_text)
            ));
        }
        if !e.translation.trim().is_empty() {
            let tr_text = format!("{prefix}{}", e.translation);
            out.push_str(&format!(
                "Dialogue: 1,{s_ts},{e_ts},Translation,{},0,0,0,,{}\n",
                e.speaker,
                escape_ass_text(&tr_text)
            ));
        }
    }
    out
}

fn format_vtt_ts(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let h = ms / 3_600_000;
    let m = (ms % 3_600_000) / 60_000;
    let s = (ms % 60_000) / 1_000;
    let rem = ms % 1_000;
    format!("{h:02}:{m:02}:{s:02}.{rem:03}")
}

pub fn render_vtt_opts(entries: &[TranscriptEntry], include_speakers: bool) -> String {
    let mut out = String::from("WEBVTT\n\n");
    let Some(first) = entries.first() else {
        return out;
    };
    let origin = first.ts;
    for (i, e) in entries.iter().enumerate() {
        let start = (e.ts - origin).max(0.0);
        let mut end = start + e.dur.max(1.2);
        if let Some(next) = entries.get(i + 1) {
            let next_start = (next.ts - origin).max(start);
            if next_start > start + 0.35 && end > next_start - 0.05 {
                end = next_start - 0.05;
            }
        }
        let prefix = if include_speakers {
            speaker_display_prefix(e).unwrap_or_default()
        } else {
            String::new()
        };
        out.push_str(&format!(
            "{} --> {}\n",
            format_vtt_ts(start),
            format_vtt_ts(end)
        ));
        if !e.translation.is_empty() {
            out.push_str(&prefix);
            out.push_str(&e.translation);
            out.push('\n');
        }
        if !e.original.is_empty() {
            if e.translation.is_empty() {
                out.push_str(&prefix);
            }
            out.push_str(&e.original);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

pub fn render_markdown(title: &str, entries: &[TranscriptEntry], chapters: &[MeetingChapter]) -> String {
    render_markdown_opts(title, entries, chapters, false)
}

pub fn render_markdown_opts(
    title: &str,
    entries: &[TranscriptEntry],
    chapters: &[MeetingChapter],
    include_timestamps: bool,
) -> String {
    let mut out = format!("# {}\n\n", if title.is_empty() { "SeaVoice Session" } else { title });
    if !chapters.is_empty() {
        out.push_str("## Chapters\n\n");
        for ch in chapters {
            out.push_str(&format!("- **{}**: {}\n", ch.title, ch.summary));
        }
        out.push('\n');
    }
    out.push_str("## Transcript\n\n");
    let origin = entries.first().map(|e| e.ts).unwrap_or(0.0);
    for e in entries {
        let who = if e.speaker == "you" {
            "You".to_string()
        } else if let Some(id) = e.speaker_id.or_else(|| parse_speaker_id(&e.speaker)) {
            format!("Speaker {id}")
        } else {
            "Them".to_string()
        };
        if include_timestamps {
            let rel = (e.ts - origin).max(0.0) as u64;
            let mins = rel / 60;
            let secs = rel % 60;
            out.push_str(&format!(
                "- `[{mins:02}:{secs:02}]` **{who}** (`{}`): {}\n",
                e.lang, e.original
            ));
        } else {
            out.push_str(&format!("- **{who}** (`{}`): {}\n", e.lang, e.original));
        }
        if !e.translation.is_empty() {
            out.push_str(&format!("  > {}\n", e.translation));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts5_bm25_search_and_exports_work_with_persian_and_english() {
        let store = SeaVoiceStore::open_in_memory().unwrap();
        let sid = store.new_session("Product Kickoff", "meetings", 1000.0).unwrap();
        store
            .add_entry(sid, 1001.0, 2.5, "them", "en", "Let us review the release schedule", "بیایید برنامه انتشار را مرور کنیم")
            .unwrap();
        store
            .add_entry(sid, 1005.0, 3.0, "you", "fa", "عالیه، لیپ‌سینک هم آماده است", "Great, lip-sync is ready too")
            .unwrap();
        store.add_chapter(sid, 1000.0, "Release Plan", "Reviewed Q4 dates").unwrap();

        let hits_en = store.search_bm25("schedule", 10).unwrap();
        assert_eq!(hits_en.len(), 1);
        assert_eq!(hits_en[0].entry.speaker, "them");

        let hits_fa = store.search_bm25("انتشار", 10).unwrap();
        assert_eq!(hits_fa.len(), 1);
        assert!(hits_fa[0].entry.translation.contains("انتشار"));

        let entries = store.get_entries(sid).unwrap();
        let srt = render_srt(&entries);
        assert!(srt.contains("00:00:00,000 -->"));
        assert!(srt.contains("بیایید برنامه انتشار را مرور کنیم"));

        let md = render_markdown("Product Kickoff", &entries, &store.get_chapters(sid).unwrap());
        assert!(md.contains("## Chapters"));
        assert!(md.contains("**You**"));

        // Non-overlapping SRT clamp when utterances are 1.0s apart with 2.5s dur
        let sid2 = store.new_session("Fast Dialogue", "live", 2000.0).unwrap();
        store.add_entry(sid2, 2000.0, 2.5, "them", "en", "First line", "خط اول").unwrap();
        store.add_entry(sid2, 2001.0, 2.5, "them", "en", "Second line", "خط دوم").unwrap();
        let srt2 = render_srt(&store.get_entries(sid2).unwrap());
        assert!(srt2.contains("00:00:00,000 --> 00:00:00,950"), "expected clamped end timestamp, got:\n{srt2}");

        // CJK 2-char and 4-char substring search + Persian ZWNJ / Arabic Yeh-Kaf normalization
        store.add_entry(sid2, 2010.0, 2.0, "them", "zh", "你好世界我们正在测试中文字幕", "من نمی‌خواهم بروم").unwrap();
        assert_eq!(store.search_bm25("测试", 10).unwrap().len(), 1);
        assert_eq!(store.search_bm25("中文字幕", 10).unwrap().len(), 1);
        assert_eq!(store.search_bm25("نمیخواهم", 10).unwrap().len(), 1);
        assert_eq!(store.search_bm25("نميخواهم", 10).unwrap().len(), 1);

        // ASS RTL export escapes override tags and wraps Persian lines in RLE..PDF.
        let sid3 = store.new_session("ASS Check", "live", 3000.0).unwrap();
        store.add_entry(sid3, 3000.0, 2.5, "them", "en", "Hello {\\pos(0,0)}", "سلام دنیا!").unwrap();
        store.add_entry(sid3, 3001.0, 2.5, "them", "en", "Second", "خط دوم").unwrap();
        let ass = render_ass("ASS Check", &store.get_entries(sid3).unwrap());
        assert!(ass.contains("[V4+ Styles]"));
        assert!(ass.contains("Style: Translation,"));
        assert!(ass.contains("Style: Original,"));
        assert!(!ass.contains("{\\pos(0,0)}"));
        assert!(ass.contains("\u{202B}سلام دنیا!\u{202C}"));
        assert!(ass.contains("0:00:00.00,0:00:00.95"));

        // Scoped re-translate update keeps FTS5 consistent and never touches other sessions.
        let updated = store
            .update_entry_translation_in_session(sid3, "Second", "ترجمه تازه شده")
            .unwrap();
        assert!(updated);
        assert_eq!(store.search_bm25("تازه", 10).unwrap().len(), 1);
        assert_eq!(store.search_bm25("خط دوم", 10).unwrap().len(), 1); // sid2 still intact
    }

    #[test]
    fn per_session_speakers_merge_prune_and_cascade_delete() {
        let store = SeaVoiceStore::open_in_memory().unwrap();
        let s1 = store.new_session("Ep 1", "live", 100.0).unwrap();
        let s2 = store.new_session("Empty", "live", 200.0).unwrap();

        store.upsert_session_speaker(s1, 1, 2.5, 101.0).unwrap();
        store.upsert_session_speaker(s1, 2, 3.0, 105.0).unwrap();
        store
            .save_speaker_prototype(s1, 1, &[1.0, 0.0, 0.0], 2.5, 0.9, 101.0, 5)
            .unwrap();
        store
            .save_speaker_prototype(s1, 2, &[0.0, 1.0, 0.0], 3.0, 0.85, 105.0, 5)
            .unwrap();
        store
            .add_entry_with_speaker_id(s1, 101.0, 2.5, "spk:1", Some(1), "en", "Hi", "سلام")
            .unwrap();
        store
            .add_entry_with_speaker_id(s1, 105.0, 3.0, "spk:2", Some(2), "en", "Bye", "خداحافظ")
            .unwrap();

        assert!(store.rename_session(s1, "Episode 01").unwrap());
        assert_eq!(store.get_session_title(s1).unwrap().as_deref(), Some("Episode 01"));

        let list = store.list_sessions(10).unwrap();
        let row1 = list.iter().find(|s| s.id == s1).unwrap();
        assert_eq!(row1.speaker_count, 2);
        assert_eq!(row1.voice_data_bytes, 24); // 2 * 3 * 4 bytes

        assert!(store
            .update_session_speaker(s1, 2, Some("female"), Some(3))
            .unwrap());
        let spks = store.list_session_speakers(s1).unwrap();
        assert_eq!(spks[1].gender_hint, "female");
        assert_eq!(spks[1].color_idx, 3);

        // Merge Speaker 2 -> Speaker 1
        let moved = store.merge_session_speakers(s1, 2, 1, 5).unwrap();
        assert_eq!(moved, 1);
        assert_eq!(store.list_session_speakers(s1).unwrap().len(), 1);
        assert_eq!(store.load_session_prototypes(s1).unwrap().len(), 2);
        assert!(store
            .get_entries(s1)
            .unwrap()
            .iter()
            .all(|e| e.speaker_id == Some(1) && e.speaker == "spk:1"));

        // Speaker-tagged SRT & Markdown
        let srt = render_srt_opts(&store.get_entries(s1).unwrap(), true);
        assert!(srt.contains("[Speaker 1] سلام"));
        let md = render_markdown("Ep", &store.get_entries(s1).unwrap(), &[]);
        assert!(md.contains("**Speaker 1**"));

        // Prune empty removes s2 but keeps s1 (excluded)
        let (pruned, _) = store.prune_sessions(true, None, false, Some(s1)).unwrap();
        assert_eq!(pruned, 1);
        assert_eq!(store.list_sessions(10).unwrap().len(), 1);

        // Clear voice data keeps entries intact
        assert_eq!(store.clear_session_voice_data(s1).unwrap(), 2);
        assert!(store.load_session_prototypes(s1).unwrap().is_empty());
        assert_eq!(store.get_entries(s1).unwrap().len(), 2);

        // Cascade delete wipes everything
        assert!(store.delete_session(s1).unwrap());
        assert!(store.list_session_speakers(s1).unwrap().is_empty());
        assert!(store.get_entries(s1).unwrap().is_empty());
        let _ = s2;
    }
}
