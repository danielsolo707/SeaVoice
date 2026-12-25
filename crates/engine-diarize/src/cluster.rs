//! Per-Session Online Multi-Prototype Speaker Clusterer.
//! - Zero global state: every live session gets a fresh `SessionClusterer` scoped to `session_id`.
//! - Hysteresis thresholds prevent snowball drift and cluster explosion on anime/movie audio.
//! - Short utterances (< 1.5s speech) never create clusters or pollute existing prototypes.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_SPEAKERS_PER_SESSION: usize = 16;
pub const MAX_PROTOTYPES_PER_SPEAKER: usize = 5;
pub const MIN_UPDATE_SPEECH_SEC: f32 = 1.5;
pub const MIN_NEW_CLUSTER_SPEECH_SEC: f32 = 1.8;
pub const SHORT_CONTINUITY_GAP_SEC: f64 = 1.2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ClusterSensitivity {
    Low,
    #[default]
    Balanced,
    High,
}

impl ClusterSensitivity {
    pub fn from_mode_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Self::Low,
            "high" => Self::High,
            _ => Self::Balanced,
        }
    }

    /// Returns `(match_threshold, strong_update_threshold)`.
    pub fn thresholds(self) -> (f32, f32) {
        match self {
            Self::Low => (0.48, 0.66),
            Self::Balanced => (0.56, 0.72),
            Self::High => (0.64, 0.78),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SpeakerPrototype {
    pub embedding: Vec<f32>,
    pub duration_sec: f32,
    pub quality_score: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClusterDecision {
    pub speaker_id: Option<i64>,
    pub similarity: f32,
    pub created_new: bool,
    pub updated_prototype: bool,
    pub mixed_overlap: bool,
}

pub fn l2_normalize(v: &mut [f32]) -> bool {
    let norm_sq: f32 = v.iter().map(|x| x * x).sum();
    if !norm_sq.is_finite() || norm_sq <= 1e-12 {
        return false;
    }
    let inv = 1.0 / norm_sq.sqrt();
    for x in v.iter_mut() {
        *x *= inv;
    }
    true
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (&x, &y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na <= 1e-12 || nb <= 1e-12 {
        return 0.0;
    }
    (dot / (na.sqrt() * nb.sqrt())).clamp(-1.0, 1.0)
}

#[derive(Debug, Default)]
pub struct SessionClusterer {
    session_id: Option<i64>,
    sensitivity: ClusterSensitivity,
    clusters: BTreeMap<i64, Vec<SpeakerPrototype>>,
    next_speaker_id: i64,
    last_speaker_id: Option<i64>,
    last_ts: f64,
    /// When true (after Clear Voice Data on an active session), speaker IDs stay
    /// distinct in memory while callers skip persisting new prototypes to SQLite
    /// until the next session starts.
    persist_suppressed: bool,
}

impl SessionClusterer {
    pub fn new(session_id: Option<i64>, sensitivity: ClusterSensitivity) -> Self {
        Self {
            session_id,
            sensitivity,
            clusters: BTreeMap::new(),
            next_speaker_id: 1,
            last_speaker_id: None,
            last_ts: 0.0,
            persist_suppressed: false,
        }
    }

    pub fn session_id(&self) -> Option<i64> {
        self.session_id
    }

    pub fn persist_suppressed(&self) -> bool {
        self.persist_suppressed
    }

    /// Clear in-memory prototype vectors for the active session without resetting
    /// `next_speaker_id` (prevents speaker-ID collisions) and suppress re-persisting
    /// new prototypes until `reset(...)` starts a fresh session.
    pub fn clear_prototypes_keep_ids(&mut self) {
        self.clusters.clear();
        self.last_speaker_id = None;
        self.last_ts = 0.0;
        self.persist_suppressed = true;
    }

    pub fn set_sensitivity(&mut self, sensitivity: ClusterSensitivity) {
        self.sensitivity = sensitivity;
    }

    pub fn speaker_count(&self) -> usize {
        self.clusters.len()
    }

    pub fn reset(&mut self, session_id: Option<i64>) {
        self.session_id = session_id;
        self.clusters.clear();
        self.next_speaker_id = 1;
        self.last_speaker_id = None;
        self.last_ts = 0.0;
        self.persist_suppressed = false;
    }

    /// Restore clusters belonging strictly to `session_id` (never across sessions).
    pub fn restore_prototypes(
        &mut self,
        session_id: i64,
        rows: impl IntoIterator<Item = (i64, Vec<f32>, f32, f32)>,
    ) {
        self.reset(Some(session_id));
        let mut max_id = 0i64;
        for (sid, mut emb, dur, qual) in rows {
            if sid <= 0 || !l2_normalize(&mut emb) {
                continue;
            }
            max_id = max_id.max(sid);
            let list = self.clusters.entry(sid).or_default();
            list.push(SpeakerPrototype {
                embedding: emb,
                duration_sec: dur,
                quality_score: qual,
            });
            Self::trim_prototypes(list);
        }
        self.next_speaker_id = max_id + 1;
    }

    fn trim_prototypes(list: &mut Vec<SpeakerPrototype>) {
        if list.len() > MAX_PROTOTYPES_PER_SPEAKER {
            list.sort_by(|a, b| {
                b.quality_score
                    .total_cmp(&a.quality_score)
                    .then_with(|| b.duration_sec.total_cmp(&a.duration_sec))
            });
            list.truncate(MAX_PROTOTYPES_PER_SPEAKER);
        }
    }

    /// Multi-prototype similarity: blends max (robust to shouting/whispering shifts) with top-2 mean.
    fn cluster_similarity(protos: &[SpeakerPrototype], emb: &[f32]) -> f32 {
        if protos.is_empty() {
            return 0.0;
        }
        let mut best = f32::NEG_INFINITY;
        let mut second = f32::NEG_INFINITY;
        for p in protos {
            let s = cosine_similarity(&p.embedding, emb);
            if s > best {
                second = best;
                best = s;
            } else if s > second {
                second = s;
            }
        }
        if second.is_finite() {
            0.65 * best + 0.35 * ((best + second) * 0.5)
        } else {
            best
        }
    }

    /// Assign an utterance embedding inside this session only.
    pub fn assign(
        &mut self,
        embedding: Option<&[f32]>,
        speech_sec: f32,
        ts: f64,
        mixed_overlap: bool,
    ) -> ClusterDecision {
        // Short utterance gate: never spawn clusters or pollute centroids.
        let Some(raw_emb) = embedding.filter(|e| !e.is_empty()) else {
            return self.assign_short(ts, speech_sec, mixed_overlap);
        };
        if speech_sec < MIN_UPDATE_SPEECH_SEC {
            return self.assign_short(ts, speech_sec, mixed_overlap);
        }

        let mut emb = raw_emb.to_vec();
        if !l2_normalize(&mut emb) {
            return self.assign_short(ts, speech_sec, mixed_overlap);
        }

        let (match_th, strong_th) = self.sensitivity.thresholds();
        let best = self
            .clusters
            .iter()
            .map(|(&id, protos)| (id, Self::cluster_similarity(protos, &emb)))
            .max_by(|a, b| a.1.total_cmp(&b.1));

        match best {
            None => {
                if mixed_overlap || speech_sec < MIN_NEW_CLUSTER_SPEECH_SEC {
                    return self.assign_short(ts, speech_sec, mixed_overlap);
                }
                let id = self.next_speaker_id;
                self.next_speaker_id += 1;
                let quality = Self::quality_of(speech_sec, 1.0);
                self.clusters.insert(
                    id,
                    vec![SpeakerPrototype {
                        embedding: emb,
                        duration_sec: speech_sec,
                        quality_score: quality,
                    }],
                );
                self.last_speaker_id = Some(id);
                self.last_ts = ts;
                ClusterDecision {
                    speaker_id: Some(id),
                    similarity: 1.0,
                    created_new: true,
                    updated_prototype: true,
                    mixed_overlap: false,
                }
            }
            Some((best_id, sim)) if sim >= strong_th => {
                let mut updated = false;
                if !mixed_overlap {
                    let quality = Self::quality_of(speech_sec, sim);
                    if let Some(list) = self.clusters.get_mut(&best_id) {
                        let min_existing = list
                            .iter()
                            .map(|p| p.quality_score)
                            .fold(f32::INFINITY, f32::min);
                        if list.len() < MAX_PROTOTYPES_PER_SPEAKER || quality > min_existing {
                            list.push(SpeakerPrototype {
                                embedding: emb,
                                duration_sec: speech_sec,
                                quality_score: quality,
                            });
                            Self::trim_prototypes(list);
                            updated = true;
                        }
                    }
                }
                self.last_speaker_id = Some(best_id);
                self.last_ts = ts;
                ClusterDecision {
                    speaker_id: Some(best_id),
                    similarity: sim,
                    created_new: false,
                    updated_prototype: updated,
                    mixed_overlap,
                }
            }
            Some((best_id, sim)) if sim >= match_th => {
                // Borderline match: assign WITHOUT updating prototype (prevents snowball drift).
                self.last_speaker_id = Some(best_id);
                self.last_ts = ts;
                ClusterDecision {
                    speaker_id: Some(best_id),
                    similarity: sim,
                    created_new: false,
                    updated_prototype: false,
                    mixed_overlap,
                }
            }
            Some((_best_id, sim)) => {
                // Distinct speaker candidate.
                if !mixed_overlap
                    && speech_sec >= MIN_NEW_CLUSTER_SPEECH_SEC
                    && self.clusters.len() < MAX_SPEAKERS_PER_SESSION
                {
                    let id = self.next_speaker_id;
                    self.next_speaker_id += 1;
                    let quality = Self::quality_of(speech_sec, 1.0);
                    self.clusters.insert(
                        id,
                        vec![SpeakerPrototype {
                            embedding: emb,
                            duration_sec: speech_sec,
                            quality_score: quality,
                        }],
                    );
                    self.last_speaker_id = Some(id);
                    self.last_ts = ts;
                    ClusterDecision {
                        speaker_id: Some(id),
                        similarity: sim,
                        created_new: true,
                        updated_prototype: true,
                        mixed_overlap: false,
                    }
                } else {
                    // Below match threshold and unable to create a new cluster (overlap,
                    // short segment, or max speaker cap reached): report explicit unknown
                    // instead of force-assigning to an unrelated known speaker.
                    ClusterDecision {
                        speaker_id: None,
                        similarity: sim,
                        created_new: false,
                        updated_prototype: false,
                        mixed_overlap,
                    }
                }
            }
        }
    }

    fn assign_short(&mut self, ts: f64, speech_sec: f32, mixed_overlap: bool) -> ClusterDecision {
        // Measure gap from previous segment END (`self.last_ts`) to current segment START
        // (`ts - speech_sec`), so natural continuous short utterances inherit the speaker
        // instead of failing because the utterance itself lasted >1.2s.
        let seg_start = ts - speech_sec.max(0.0) as f64;
        let gap = seg_start - self.last_ts;
        let inherit = if !mixed_overlap
            && self.last_speaker_id.is_some()
            && self.last_ts > 0.0
            && gap >= -(speech_sec.max(0.0) as f64 + 0.5)
            && gap <= SHORT_CONTINUITY_GAP_SEC
        {
            self.last_speaker_id
        } else {
            None
        };
        if inherit.is_some() {
            self.last_ts = ts.max(self.last_ts);
        }
        ClusterDecision {
            speaker_id: inherit,
            similarity: 0.0,
            created_new: false,
            updated_prototype: false,
            mixed_overlap,
        }
    }

    fn quality_of(speech_sec: f32, sim: f32) -> f32 {
        let dur_bonus = (speech_sec.clamp(1.0, 6.0) / 6.0) * 0.6;
        let sim_bonus = sim.clamp(0.0, 1.0) * 0.4;
        dur_bonus + sim_bonus
    }

    pub fn merge_speakers(&mut self, from_id: i64, into_id: i64) {
        if from_id == into_id {
            return;
        }
        let Some(moved) = self.clusters.remove(&from_id) else {
            return;
        };
        let target = self.clusters.entry(into_id).or_default();
        target.extend(moved);
        Self::trim_prototypes(target);
        if self.last_speaker_id == Some(from_id) {
            self.last_speaker_id = Some(into_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolates_sessions_prevents_drift_and_merges_cleanly() {
        let mut c = SessionClusterer::new(Some(10), ClusterSensitivity::Balanced);
        let spk_a = vec![1.0, 0.0, 0.0, 0.0];
        let spk_b = vec![0.0, 1.0, 0.0, 0.0];

        // Short utterance does not create a speaker.
        let short = c.assign(Some(&spk_a), 0.9, 100.0, false);
        assert_eq!(short.speaker_id, None);
        assert_eq!(c.speaker_count(), 0);

        // First clean utterance -> Speaker 1.
        let d1 = c.assign(Some(&spk_a), 2.5, 102.0, false);
        assert_eq!(d1.speaker_id, Some(1));
        assert!(d1.created_new);

        // Second orthogonal speaker -> Speaker 2.
        let d2 = c.assign(Some(&spk_b), 2.5, 105.0, false);
        assert_eq!(d2.speaker_id, Some(2));
        assert!(d2.created_new);

        // Borderline vector (~0.62 sim to A) assigns to 1 WITHOUT updating prototypes.
        let borderline = vec![0.62, 0.25, 0.74, 0.0];
        let d3 = c.assign(Some(&borderline), 2.2, 108.0, false);
        assert_eq!(d3.speaker_id, Some(1));
        assert!(!d3.updated_prototype);

        // Short continuation within 1.2s inherits Speaker 1.
        let d4 = c.assign(None, 0.7, 108.8, false);
        assert_eq!(d4.speaker_id, Some(1));

        // Merge 2 -> 1 combines speakers and keeps cap.
        c.merge_speakers(2, 1);
        assert_eq!(c.speaker_count(), 1);

        // New session resets completely back to Speaker 1.
        c.reset(Some(11));
        assert_eq!(c.speaker_count(), 0);
        let d5 = c.assign(Some(&spk_b), 2.5, 200.0, false);
        assert_eq!(d5.speaker_id, Some(1));
    }

    #[test]
    fn labeled_two_speaker_unknown_continuity_and_clear_voice_guard() {
        // Synthetic labeled 2-speaker evaluation fixture (no model files needed in CI).
        let mut c = SessionClusterer::new(Some(42), ClusterSensitivity::Balanced);
        let alice = vec![0.98, 0.10, 0.05, 0.0];
        let bob = vec![0.05, 0.99, 0.05, 0.0];
        let carol = vec![0.0, 0.05, 0.99, 0.05];

        let mut labeled = vec![
            (10.0, 2.2, Some(alice.clone()), false, Some(1)), // Alice starts
            (11.6, 1.0, None, false, Some(1)), // 1.0s short continuation (gap 0.6s) inherits Alice
            (14.5, 2.4, Some(bob.clone()), false, Some(2)),   // Bob starts
            (16.2, 1.6, Some(carol.clone()), false, None),    // <1.8s unknown speaker stays None!
            (20.0, 2.3, Some(carol.clone()), true, None),     // mixed overlap unknown stays None!
            (26.0, 0.8, None, false, None),                   // long gap (>1.2s) returns None!
        ];
        for (ts, dur, emb, mixed, expected) in labeled.drain(..) {
            let dec = c.assign(emb.as_deref(), dur, ts, mixed);
            assert_eq!(dec.speaker_id, expected, "mismatch at ts={ts}");
        }

        // Clear Voice Data suppresses re-persistence while keeping next speaker ID monotonic.
        c.clear_prototypes_keep_ids();
        assert!(c.persist_suppressed());
        let after_clear = c.assign(Some(&alice), 2.5, 30.0, false);
        assert_eq!(after_clear.speaker_id, Some(3));
        c.reset(Some(43));
        assert!(!c.persist_suppressed());
    }
}
