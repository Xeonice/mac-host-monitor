use std::collections::{HashMap, HashSet};

use crate::models::AlertStateRow;

pub(super) const PHASE_FIRING: &str = "firing";
pub(super) const PHASE_RECOVERING: &str = "recovering";
pub(super) const SERVICE_MISSING_GRACE_MS: i64 = 10 * 60_000;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct AlertKey {
    pub(super) rule_id: String,
    pub(super) host_id: String,
    pub(super) target: String,
}

impl AlertKey {
    pub(super) fn new(
        rule_id: impl Into<String>,
        host_id: impl Into<String>,
        target: impl Into<String>,
    ) -> Self {
        Self {
            rule_id: rule_id.into(),
            host_id: host_id.into(),
            target: target.into(),
        }
    }

    pub(super) fn from_row(row: &AlertStateRow) -> Self {
        Self {
            rule_id: row.rule_id.clone(),
            host_id: row.host_id.clone(),
            target: row.target.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum TriggerMode {
    ConsecutiveCount(u32),
    SustainedMs {
        hold_ms: i64,
        initial_since_ms: Option<i64>,
    },
}

#[derive(Debug, Clone)]
pub(super) struct AlertObservation {
    pub(super) key: AlertKey,
    pub(super) source: String,
    pub(super) abnormal: bool,
    pub(super) level: String,
    pub(super) trigger: TriggerMode,
    pub(super) force_direct: bool,
    pub(super) event_target: String,
    pub(super) now_ms: i64,
}

#[derive(Debug, Default, Clone)]
pub(super) struct PendingTrack {
    pub(super) source: String,
    pub(super) fail_count: u32,
    pub(super) breach_since_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AlertDecision {
    None,
    Fire {
        since_ms: i64,
        elapsed_ms: i64,
    },
    LevelChanged {
        prev_since_ms: i64,
        ever_delivered: bool,
    },
    CancelRecovery,
    Recover,
    SuppressedRecover,
}

/// Retry backoff schedule after each failed delivery attempt:
/// 1m, 2m, 5m, 10m, then every 10m thereafter.
pub(super) fn backoff_ms(attempts: u32) -> i64 {
    match attempts {
        0 | 1 => 60_000,
        2 => 2 * 60_000,
        3 => 5 * 60_000,
        _ => 10 * 60_000,
    }
}

#[derive(Debug, Default)]
pub(super) struct AlertStateMachine {
    pub(super) loaded: bool,
    pub(super) active: HashMap<AlertKey, AlertStateRow>,
    pub(super) pending: HashMap<AlertKey, PendingTrack>,
    /// Tracks active async deliveries by unique sequence number so concurrent
    /// cleanup invalidates in-flight sends without colliding with re-triggered alerts.
    pub(super) in_flight: HashMap<AlertKey, u64>,
    next_seq: u64,
    pub(super) missing_since: HashMap<AlertKey, i64>,
}

impl AlertStateMachine {
    pub(super) fn load_rows(&mut self, rows: Vec<AlertStateRow>) {
        self.active.clear();
        for row in rows {
            self.active.insert(AlertKey::from_row(&row), row);
        }
        self.loaded = true;
    }

    pub(super) fn begin_in_flight(&mut self, key: &AlertKey) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1).max(1);
        let seq = self.next_seq;
        self.in_flight.insert(key.clone(), seq);
        seq
    }

    pub(super) fn is_in_flight_valid(&self, key: &AlertKey, seq: u64) -> bool {
        self.in_flight.get(key) == Some(&seq)
    }

    /// Consumes an in-flight token if it is still the current token for `key`.
    /// Returns `false` if the key was cleared or superseded while the send was in flight.
    pub(super) fn finish_in_flight(&mut self, key: &AlertKey, seq: u64) -> bool {
        if self.in_flight.get(key) == Some(&seq) {
            self.in_flight.remove(key);
            true
        } else {
            false
        }
    }

    pub(super) fn remove_key(&mut self, key: &AlertKey) {
        self.active.remove(key);
        self.pending.remove(key);
        self.missing_since.remove(key);
        self.in_flight.remove(key);
    }

    /// Removes all keys across `active`, `pending`, `missing_since`, and `in_flight`
    /// matching `pred(key, active_source_or_pending_source)`.
    pub(super) fn remove_where<F>(&mut self, mut pred: F) -> Vec<AlertKey>
    where
        F: FnMut(&AlertKey, Option<&str>) -> bool,
    {
        let mut all_keys: HashSet<AlertKey> = HashSet::new();
        all_keys.extend(self.active.keys().cloned());
        all_keys.extend(self.pending.keys().cloned());
        all_keys.extend(self.missing_since.keys().cloned());
        all_keys.extend(self.in_flight.keys().cloned());

        let matched: Vec<AlertKey> = all_keys
            .into_iter()
            .filter(|k| {
                let source = self
                    .active
                    .get(k)
                    .map(|r| r.source.as_str())
                    .or_else(|| self.pending.get(k).map(|p| p.source.as_str()));
                pred(k, source)
            })
            .collect();

        for key in &matched {
            self.remove_key(key);
        }
        matched
    }

    pub(super) fn evaluate(&mut self, obs: &AlertObservation) -> AlertDecision {
        if self.in_flight.contains_key(&obs.key) {
            return AlertDecision::None;
        }

        if !obs.abnormal {
            self.pending.remove(&obs.key);
            let Some(cur) = self.active.get(&obs.key) else {
                return AlertDecision::None;
            };
            if cur.phase == PHASE_RECOVERING {
                return AlertDecision::None;
            }
            return if cur.ever_delivered {
                AlertDecision::Recover
            } else {
                AlertDecision::SuppressedRecover
            };
        }

        let (threshold_met, since_ms, elapsed_ms) = {
            let track = self.pending.entry(obs.key.clone()).or_default();
            track.source = obs.source.clone();
            match obs.trigger {
                TriggerMode::ConsecutiveCount(min_fails) => {
                    track.fail_count = track.fail_count.saturating_add(1);
                    let met = track.fail_count >= min_fails.max(1);
                    let since = *track.breach_since_ms.get_or_insert(obs.now_ms);
                    (met, since, (obs.now_ms - since).max(0))
                }
                TriggerMode::SustainedMs {
                    hold_ms,
                    initial_since_ms,
                } => {
                    let seed = initial_since_ms.unwrap_or(obs.now_ms);
                    let started = *track.breach_since_ms.get_or_insert(seed);
                    let elapsed = (obs.now_ms - started).max(0);
                    (elapsed >= hold_ms, started, elapsed)
                }
            }
        };

        match self.active.get(&obs.key) {
            None => {
                if threshold_met {
                    AlertDecision::Fire {
                        since_ms,
                        elapsed_ms,
                    }
                } else {
                    AlertDecision::None
                }
            }
            Some(cur) if cur.phase == PHASE_RECOVERING => {
                // Fault returned before the pending recovery notification was delivered;
                // cancel the recovery immediately so a stale "resolved" notice cannot be sent.
                AlertDecision::CancelRecovery
            }
            Some(cur) => {
                if cur.level != obs.level && threshold_met {
                    AlertDecision::LevelChanged {
                        prev_since_ms: cur.since_ms,
                        ever_delivered: cur.ever_delivered,
                    }
                } else {
                    AlertDecision::None
                }
            }
        }
    }

    /// Updates missing-service grace timers for a given `source` and returns
    /// keys that have been absent for at least `SERVICE_MISSING_GRACE_MS`.
    /// Also drops pending failure counts for services absent from a complete list.
    pub(super) fn sweep_missing_services(
        &mut self,
        source: &str,
        service_rule_ids: &HashSet<String>,
        present: &HashSet<(String, String)>,
        is_complete_list: bool,
        now_ms: i64,
    ) -> Vec<AlertKey> {
        let recovered_missing: Vec<AlertKey> = self
            .missing_since
            .keys()
            .filter(|k| {
                self.active
                    .get(*k)
                    .map(|r| r.source == source)
                    .unwrap_or(false)
                    && present.contains(&(k.host_id.clone(), k.target.clone()))
            })
            .cloned()
            .collect();
        for k in recovered_missing {
            self.missing_since.remove(&k);
        }

        if !is_complete_list {
            return Vec::new();
        }

        // Clear pre-threshold pending counts for removed services so re-adding
        // a service with the same ID starts with a clean failure counter.
        self.pending.retain(|k, p| {
            !service_rule_ids.contains(&k.rule_id)
                || p.source != source
                || self.active.contains_key(k)
                || present.contains(&(k.host_id.clone(), k.target.clone()))
        });

        let mut expired = Vec::new();
        let candidates: Vec<AlertKey> = self
            .active
            .iter()
            .filter(|(k, r)| {
                service_rule_ids.contains(&k.rule_id)
                    && r.source == source
                    && !present.contains(&(k.host_id.clone(), k.target.clone()))
            })
            .map(|(k, _)| k.clone())
            .collect();

        for key in candidates {
            let first = *self.missing_since.entry(key.clone()).or_insert(now_ms);
            if now_ms - first >= SERVICE_MISSING_GRACE_MS {
                expired.push(key);
            }
        }

        for key in &expired {
            self.remove_key(key);
        }
        expired
    }

    pub(super) fn due_retries(&self, now_ms: i64) -> Vec<AlertStateRow> {
        self.active
            .iter()
            .filter(|(k, row)| {
                !self.in_flight.contains_key(*k)
                    && !self.missing_since.contains_key(*k)
                    && !row.delivered
                    && row.next_retry_at.map(|at| at <= now_ms).unwrap_or(false)
            })
            .map(|(_, row)| row.clone())
            .collect()
    }
}
