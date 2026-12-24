//! Smart retry policies and per-family timeouts.
//! Ported from opencode's `packages/core/src/model-retry.ts` and `provider.ts`.

use crate::classify::{ClassifiedError, ErrorKind};
use std::time::{Duration, Instant};

/// Cap provider-requested Retry-After delays so a buggy header never stalls forever.
pub const RETRY_AFTER_MAX_MS: u64 = 15 * 60 * 1_000;
/// Live subtitle aggressive Retry-After ceiling so a subtitle pipeline fails over quickly.
pub const LIVE_RETRY_AFTER_MAX_MS: u64 = 4_000;
/// Unreachable network (DNS/VPN/offline) budget for background / non-live calls.
pub const UNREACHABLE_WINDOW: Duration = Duration::from_secs(3_600);
pub const UNREACHABLE_GAP_MAX_MS: u64 = 30_000;
pub const MAX_TIMEOUT_RETRIES: u32 = 3;
pub const ONE_SHOT_RETRIES: u32 = 3;

pub const DEFAULT_HEADER_TIMEOUT_MS: u64 = 300_000;
pub const LONG_HEADER_TIMEOUT_MS: u64 = 600_000;
pub const DEFAULT_CHUNK_TIMEOUT_MS: u64 = 900_000;

#[derive(Debug, Clone)]
pub struct FamilyTimeouts {
    pub total: Duration,
    pub headers: Duration,
    pub chunk: Duration,
}

/// Choose appropriate timeouts based on mode (`live` vs `offline`) and model family
/// (matches OpenCode's longer header timeouts for Gemini & DeepSeek queues in offline mode).
pub fn timeouts_for_model(
    live: bool,
    family: Option<&str>,
    override_total_ms: Option<u64>,
    override_headers_ms: Option<u64>,
    override_chunk_ms: Option<u64>,
) -> FamilyTimeouts {
    if live {
        return FamilyTimeouts {
            total: Duration::from_millis(override_total_ms.unwrap_or(18_000).clamp(1_000, 120_000)),
            headers: Duration::from_millis(override_headers_ms.unwrap_or(10_000).clamp(500, 60_000)),
            chunk: Duration::from_millis(override_chunk_ms.unwrap_or(12_000).clamp(500, 60_000)),
        };
    }
    let long_fam = family.is_some_and(|f| {
        let low = f.to_ascii_lowercase();
        low.starts_with("gemini") || low.starts_with("deepseek")
    });
    let default_headers = if long_fam {
        LONG_HEADER_TIMEOUT_MS
    } else {
        DEFAULT_HEADER_TIMEOUT_MS
    };
    FamilyTimeouts {
        total: Duration::from_millis(override_total_ms.unwrap_or(120_000).clamp(1_000, 900_000)),
        headers: Duration::from_millis(override_headers_ms.unwrap_or(default_headers).clamp(1_000, 900_000)),
        chunk: Duration::from_millis(override_chunk_ms.unwrap_or(DEFAULT_CHUNK_TIMEOUT_MS).clamp(1_000, 1_800_000)),
    }
}

/// Deterministic lightweight jitter in [0.85, 1.15] without extra RNG dependency.
fn jitter_factor(attempt: u32) -> f64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let mixed = nanos.wrapping_mul(2_654_435_761).wrapping_add(attempt.wrapping_mul(31_337));
    let frac = (mixed % 1000) as f64 / 1000.0; // [0, 1)
    0.85 + frac * 0.30
}

#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub live: bool,
    pub max_retries: u32,
    pub max_unreachable_window: Duration,
    pub retry_after_cap_ms: u64,
    attempts: u32,
    timeouts: u32,
    started_at: Instant,
}

impl RetryPolicy {
    pub fn for_live() -> Self {
        Self {
            live: true,
            max_retries: 2,
            max_unreachable_window: Duration::from_secs(6),
            retry_after_cap_ms: LIVE_RETRY_AFTER_MAX_MS,
            attempts: 0,
            timeouts: 0,
            started_at: Instant::now(),
        }
    }

    pub fn for_background() -> Self {
        Self {
            live: false,
            max_retries: 10,
            max_unreachable_window: UNREACHABLE_WINDOW,
            retry_after_cap_ms: RETRY_AFTER_MAX_MS,
            attempts: 0,
            timeouts: 0,
            started_at: Instant::now(),
        }
    }

    pub fn for_one_shot() -> Self {
        Self {
            live: false,
            max_retries: ONE_SHOT_RETRIES,
            max_unreachable_window: Duration::from_secs(60),
            retry_after_cap_ms: RETRY_AFTER_MAX_MS,
            attempts: 0,
            timeouts: 0,
            started_at: Instant::now(),
        }
    }

    /// Decide whether to retry and how long to wait. Returns `None` when retries are exhausted
    /// or the failure is permanent (e.g. TLS cert error, auth error, quota, content filter).
    pub fn next_delay(&mut self, err: &ClassifiedError, one_shot: bool) -> Option<Duration> {
        if err.kind == ErrorKind::CertificateFailure || err.kind == ErrorKind::ContentFilter {
            return None;
        }
        let eligible = if one_shot {
            if let Some(hint) = err.should_retry_header {
                hint
            } else {
                matches!(
                    err.kind,
                    ErrorKind::RateLimit
                        | ErrorKind::NetworkUnreachable
                        | ErrorKind::ProviderInternal
                ) && err.status.is_none_or(|s| matches!(s, 429 | 503 | 529))
            }
        } else {
            err.is_retryable()
        };
        if !eligible {
            return None;
        }

        if err.kind == ErrorKind::Timeout {
            self.timeouts += 1;
            let limit = if self.live { 1 } else { MAX_TIMEOUT_RETRIES };
            if self.timeouts > limit {
                return None;
            }
        }

        let is_unreachable = err.kind == ErrorKind::NetworkUnreachable;
        if is_unreachable {
            if self.started_at.elapsed() >= self.max_unreachable_window {
                return None;
            }
            if self.live && self.attempts >= self.max_retries {
                return None;
            }
            self.attempts += 1;
            let base = (2_000u64.saturating_mul(1u64 << self.attempts.saturating_sub(1).min(4)))
                .min(UNREACHABLE_GAP_MAX_MS);
            let ms = ((base as f64) * jitter_factor(self.attempts)).round() as u64;
            return Some(Duration::from_millis(ms.min(UNREACHABLE_GAP_MAX_MS)));
        }

        if self.attempts >= self.max_retries {
            return None;
        }
        self.attempts += 1;

        let base_gap = if self.live {
            (250u64.saturating_mul(1u64 << self.attempts.saturating_sub(1).min(3))).min(1_500)
        } else {
            (2_000u64.saturating_mul(1u64 << self.attempts.saturating_sub(1).min(3))).min(10_000)
        };
        let mut delay_ms = ((base_gap as f64) * jitter_factor(self.attempts)).round() as u64;
        if let Some(ra) = err.retry_after_ms {
            let capped = ra.min(self.retry_after_cap_ms);
            if self.live && ra > self.retry_after_cap_ms {
                // Live subtitle pipeline should fail over immediately instead of sleeping for minutes.
                return None;
            }
            delay_ms = delay_ms.max(capped);
        }
        Some(Duration::from_millis(delay_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::actionable_fix_hint;

    fn mk(kind: ErrorKind, status: Option<u16>, retry_after_ms: Option<u64>) -> ClassifiedError {
        ClassifiedError {
            kind,
            status,
            code: None,
            message: kind.as_str().into(),
            fix_hint: actionable_fix_hint(kind, "openai"),
            retry_after_ms,
            should_retry_header: None,
            rate_limit: None,
        }
    }

    #[test]
    fn retry_policy_respects_cert_live_cap_and_timeouts() {
        let mut live = RetryPolicy::for_live();
        assert!(live.next_delay(&mk(ErrorKind::CertificateFailure, None, None), false).is_none());
        // Huge Retry-After in live mode bails immediately so failover happens fast!
        assert!(live.next_delay(&mk(ErrorKind::RateLimit, Some(429), Some(60_000)), false).is_none());
        assert!(live.next_delay(&mk(ErrorKind::RateLimit, Some(429), Some(400)), false).is_some());

        let mut bg = RetryPolicy::for_background();
        let d = bg.next_delay(&mk(ErrorKind::RateLimit, Some(429), Some(5_000)), false).unwrap();
        assert!(d.as_millis() >= 5_000);

        let gem = timeouts_for_model(false, Some("gemini-2.5"), None, None, None);
        assert_eq!(gem.headers.as_millis() as u64, LONG_HEADER_TIMEOUT_MS);
    }
}
