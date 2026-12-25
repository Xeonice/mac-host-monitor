use chrono::Utc;
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::alerts::channels::{
    resolve_notification_route, send_via_route, telegram_api_base, AlertPayload, NotificationRoute,
};
use crate::alerts::state::{
    backoff_ms, AlertDecision, AlertKey, AlertObservation, AlertStateMachine, PHASE_FIRING,
    PHASE_RECOVERING,
};
use crate::config::AppConfig;
use crate::models::{AlertRuleRow, AlertStateRow, NewAlertEvent};
use crate::store::MonitorStore;

const MAX_CONCURRENT_RETRIES: usize = 6;

#[derive(Debug, Clone)]
pub struct DispatchNotificationOpts<'a> {
    pub host_id: &'a str,
    pub rule_id: &'a str,
    pub target: &'a str,
    pub severity: &'a str, // "alert" | "warn" | "resolved" | "info"
    pub title: &'a str,
    pub message: &'a str,
    pub force_direct: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchResult {
    pub delivered: bool,
    pub channel: String,
}

#[derive(Debug, Clone)]
pub struct HardwareAlertMetrics {
    pub host_id: String,
    pub cpu_pct: Option<f64>,
    pub mem_pct: Option<f64>,
    pub max_temp: Option<f64>,
    pub disk_pct: Option<f64>,
}

pub(super) struct NotificationContent {
    pub(super) severity: &'static str,
    pub(super) title: String,
    pub(super) message: String,
}

pub struct AlertEngine {
    pub(super) http: reqwest::Client,
    pub(super) config: AppConfig,
    pub(super) store: MonitorStore,
    telegram_api_base: String,
    persistent: bool,
    pub(super) state: Mutex<AlertStateMachine>,
}

impl AlertEngine {
    pub fn new(http: reqwest::Client, config: AppConfig, store: MonitorStore) -> Arc<Self> {
        Self::with_telegram_api_base(http, config, store, telegram_api_base())
    }

    /// Creates an ephemeral engine for one-shot commands (such as `mhm alerts test`)
    /// that only sends notifications and records events without touching `alert_states`.
    pub fn ephemeral(http: reqwest::Client, config: AppConfig, store: MonitorStore) -> Arc<Self> {
        Arc::new(Self {
            http,
            config,
            store,
            telegram_api_base: telegram_api_base(),
            persistent: false,
            state: Mutex::new(AlertStateMachine::default()),
        })
    }

    pub fn with_telegram_api_base(
        http: reqwest::Client,
        config: AppConfig,
        store: MonitorStore,
        telegram_api_base: impl Into<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            http,
            config,
            store,
            telegram_api_base: telegram_api_base.into(),
            persistent: true,
            state: Mutex::new(AlertStateMachine::default()),
        })
    }

    /// Loads persisted `alert_states` once. If SQLite read fails, keeps `loaded = false`
    /// and returns `false` so callers skip the current round and retry loading next round.
    pub(super) fn ensure_loaded(&self, st: &mut AlertStateMachine) -> bool {
        if st.loaded || !self.persistent {
            st.loaded = true;
            return true;
        }
        match self.store.list_alert_states() {
            Ok(rows) => {
                st.load_rows(rows);
                true
            }
            Err(err) => {
                tracing::warn!("failed to load alert_states (skipping round): {err}");
                false
            }
        }
    }

    pub(super) fn persist_state(&self, row: &AlertStateRow) {
        if !self.persistent {
            return;
        }
        if let Err(err) = self.store.upsert_alert_state(row) {
            tracing::warn!("failed to persist alert_state: {err}");
        }
    }

    pub(super) fn delete_persisted_state(&self, key: &AlertKey) {
        if !self.persistent {
            return;
        }
        if let Err(err) = self
            .store
            .delete_alert_state(&key.rule_id, &key.host_id, &key.target)
        {
            tracing::warn!("failed to delete alert_state: {err}");
        }
    }

    /// Single helper to remove an alert key from both in-memory maps and SQLite.
    pub(super) fn drop_state_locked(&self, st: &mut AlertStateMachine, key: &AlertKey) {
        st.remove_key(key);
        self.delete_persisted_state(key);
    }

    async fn remove_states_where<F>(&self, pred: F)
    where
        F: FnMut(&AlertKey, Option<&str>) -> bool,
    {
        let mut st = self.state.lock().await;
        if !self.ensure_loaded(&mut st) {
            return;
        }
        let removed = st.remove_where(pred);
        for key in &removed {
            self.delete_persisted_state(key);
        }
    }

    pub(super) async fn sync_disabled_rules(&self, rules: &[AlertRuleRow]) {
        let disabled: HashSet<&str> = rules
            .iter()
            .filter(|r| r.enabled == 0)
            .map(|r| r.id.as_str())
            .collect();
        if disabled.is_empty() {
            return;
        }
        self.remove_states_where(|k, _| disabled.contains(k.rule_id.as_str()))
            .await;
    }

    fn record_pending_event(&self, opts: &DispatchNotificationOpts<'_>, ts_ms: i64) -> i64 {
        let event = NewAlertEvent {
            host_id: opts.host_id.to_string(),
            rule_id: opts.rule_id.to_string(),
            target: opts.target.to_string(),
            severity: opts.severity.to_string(),
            title: opts.title.to_string(),
            message: opts.message.to_string(),
            channel_used: "pending".to_string(),
            delivered: false,
        };
        match self.store.insert_alert_event_at(&event, ts_ms) {
            Ok(id) => id,
            Err(err) => {
                tracing::warn!("failed to pre-record alert_event: {err}");
                0
            }
        }
    }

    async fn deliver_and_record(
        &self,
        route: NotificationRoute,
        payload: &AlertPayload<'_>,
    ) -> DispatchResult {
        let (delivered, channel) = send_via_route(
            &self.http,
            &self.config,
            &self.telegram_api_base,
            route,
            payload,
        )
        .await;
        if payload.row_id > 0 {
            if let Err(err) =
                self.store
                    .update_alert_event_delivery(payload.row_id, &channel, delivered)
            {
                tracing::warn!(
                    "failed to update alert_event {} delivery: {err}",
                    payload.row_id
                );
            }
        }
        DispatchResult { delivered, channel }
    }

    pub async fn dispatch_notification(
        &self,
        opts: DispatchNotificationOpts<'_>,
    ) -> DispatchResult {
        let route = resolve_notification_route(&self.config, opts.force_direct);
        let now_ms = Utc::now().timestamp_millis();
        let row_id = self.record_pending_event(&opts, now_ms);
        self.deliver_and_record(
            route,
            &AlertPayload {
                row_id,
                ts_ms: now_ms,
                host_id: opts.host_id,
                title: opts.title,
                message: opts.message,
            },
        )
        .await
    }

    /// Unified evaluation + delivery + persistence pipeline shared by service,
    /// hardware, and node-offline alerts. Never holds the state mutex across I/O.
    pub(super) async fn evaluate_observation<F, Fut>(&self, obs: AlertObservation, build_content: F)
    where
        F: FnOnce(AlertDecision) -> Fut,
        Fut: std::future::Future<Output = NotificationContent>,
    {
        let (decision, seq) = {
            let mut st = self.state.lock().await;
            if !self.ensure_loaded(&mut st) {
                return;
            }
            let dec = st.evaluate(&obs);
            match dec {
                AlertDecision::None => return,
                AlertDecision::CancelRecovery => {
                    st.pending.remove(&obs.key);
                    if let Some(cur) = st.active.get_mut(&obs.key) {
                        cur.phase = PHASE_FIRING.to_string();
                        cur.level = obs.level.clone();
                        cur.delivered = true;
                        cur.next_retry_at = None;
                        cur.updated_at = obs.now_ms;
                        let cloned = cur.clone();
                        self.persist_state(&cloned);
                    }
                    return;
                }
                AlertDecision::SuppressedRecover => {
                    self.drop_state_locked(&mut st, &obs.key);
                    let seq = st.begin_in_flight(&obs.key);
                    (dec, seq)
                }
                AlertDecision::Fire { .. }
                | AlertDecision::LevelChanged { .. }
                | AlertDecision::Recover => {
                    let seq = st.begin_in_flight(&obs.key);
                    (dec, seq)
                }
            }
        };

        let content = build_content(decision).await;
        let result = self.execute_decision(&obs, decision, seq, content).await;
        let mut st = self.state.lock().await;
        if !st.finish_in_flight(&obs.key, seq) {
            // Key was cleared or superseded while notification was in flight; discard result.
            return;
        }
        if let Some(next_row) = result {
            match next_row {
                Some(row) => {
                    self.persist_state(&row);
                    st.active.insert(obs.key, row);
                }
                None => {
                    self.drop_state_locked(&mut st, &obs.key);
                }
            }
        }
    }

    /// Executes persistence and delivery for a non-trivial decision outside the mutex.
    /// Pre-send persistence checks the in-flight sequence under lock so concurrent
    /// cleanups can never leave a resurrected `pre_row` in SQLite.
    async fn execute_decision(
        &self,
        obs: &AlertObservation,
        decision: AlertDecision,
        seq: u64,
        content: NotificationContent,
    ) -> Option<Option<AlertStateRow>> {
        if matches!(decision, AlertDecision::SuppressedRecover) {
            let valid = {
                let st = self.state.lock().await;
                st.is_in_flight_valid(&obs.key, seq)
            };
            if !valid {
                return None;
            }
            if let Err(err) = self.store.insert_alert_event_at(
                &NewAlertEvent {
                    host_id: obs.key.host_id.clone(),
                    rule_id: obs.key.rule_id.clone(),
                    target: obs.event_target.clone(),
                    severity: "resolved".to_string(),
                    title: content.title,
                    message: content.message,
                    channel_used: "suppressed".to_string(),
                    delivered: false,
                },
                obs.now_ms,
            ) {
                tracing::warn!("failed to record suppressed resolved alert_event: {err}");
            }
            return None;
        }

        let route = resolve_notification_route(&self.config, obs.force_direct);
        let has_channel = route != NotificationRoute::Unavailable;
        let is_recover = matches!(decision, AlertDecision::Recover);
        let (phase, since_ms, prev_ever_delivered) = match decision {
            AlertDecision::Fire { since_ms, .. } => (PHASE_FIRING, since_ms, false),
            AlertDecision::LevelChanged {
                prev_since_ms,
                ever_delivered,
            } => (PHASE_FIRING, prev_since_ms, ever_delivered),
            AlertDecision::Recover => (PHASE_RECOVERING, obs.now_ms, true),
            _ => return None,
        };

        let opts = DispatchNotificationOpts {
            host_id: &obs.key.host_id,
            rule_id: &obs.key.rule_id,
            target: &obs.event_target,
            severity: content.severity,
            title: &content.title,
            message: &content.message,
            force_direct: obs.force_direct,
        };

        // Atomically verify in-flight validity and persist pre-send state before network I/O
        // so an abrupt crash mid-send recovers via retry, while concurrent cleanup wins cleanly.
        let (event_id, pre_row) = {
            let st = self.state.lock().await;
            if !st.is_in_flight_valid(&obs.key, seq) {
                return None;
            }
            let event_id = self.record_pending_event(&opts, obs.now_ms);
            let pre_row = AlertStateRow {
                rule_id: obs.key.rule_id.clone(),
                host_id: obs.key.host_id.clone(),
                target: obs.key.target.clone(),
                source: obs.source.clone(),
                phase: phase.to_string(),
                level: obs.level.clone(),
                since_ms,
                event_id,
                delivered: false,
                ever_delivered: prev_ever_delivered,
                attempts: 0,
                next_retry_at: has_channel.then_some(obs.now_ms + backoff_ms(1)),
                force_direct: obs.force_direct,
                updated_at: obs.now_ms,
            };
            self.persist_state(&pre_row);
            (event_id, pre_row)
        };

        let res = self
            .deliver_and_record(
                route,
                &AlertPayload {
                    row_id: event_id,
                    ts_ms: obs.now_ms,
                    host_id: opts.host_id,
                    title: opts.title,
                    message: opts.message,
                },
            )
            .await;

        if is_recover {
            if res.delivered || !has_channel {
                return Some(None);
            }
            let attempts = 1;
            return Some(Some(AlertStateRow {
                attempts,
                next_retry_at: Some(obs.now_ms + backoff_ms(attempts)),
                updated_at: obs.now_ms,
                ..pre_row
            }));
        }

        let attempts = if has_channel { 1 } else { 0 };
        let next_row = AlertStateRow {
            delivered: res.delivered,
            ever_delivered: prev_ever_delivered || res.delivered,
            attempts,
            next_retry_at: (!res.delivered && has_channel)
                .then_some(obs.now_ms + backoff_ms(attempts)),
            updated_at: obs.now_ms,
            ..pre_row
        };
        Some(Some(next_row))
    }

    pub async fn process_retries(&self) {
        self.process_retries_at(Utc::now().timestamp_millis()).await;
    }

    pub async fn process_retries_at(&self, now_ms: i64) {
        let Ok(rules) = self.store.get_alert_rules() else {
            return;
        };
        self.sync_disabled_rules(&rules).await;

        let due: Vec<(AlertStateRow, u64)> = {
            let mut st = self.state.lock().await;
            if !self.ensure_loaded(&mut st) {
                return;
            }
            let items = st.due_retries(now_ms);
            items
                .into_iter()
                .map(|row| {
                    let seq = st.begin_in_flight(&AlertKey::from_row(&row));
                    (row, seq)
                })
                .collect()
        };

        stream::iter(due)
            .for_each_concurrent(MAX_CONCURRENT_RETRIES, |(row, seq)| async move {
                let key = AlertKey::from_row(&row);
                let next_state = self.retry_single(&row, now_ms).await;
                let mut st = self.state.lock().await;
                if !st.finish_in_flight(&key, seq) {
                    return;
                }
                if let std::collections::hash_map::Entry::Occupied(mut entry) =
                    st.active.entry(key.clone())
                {
                    match next_state {
                        Some(updated) => {
                            self.persist_state(&updated);
                            entry.insert(updated);
                        }
                        None => {
                            entry.remove();
                            self.drop_state_locked(&mut st, &key);
                        }
                    }
                }
            })
            .await;
    }

    async fn retry_single(&self, row: &AlertStateRow, now_ms: i64) -> Option<AlertStateRow> {
        let event = match self.store.get_alert_event_by_id(row.event_id) {
            Ok(Some(ev)) => ev,
            Ok(None) => {
                // Original alert_event was pruned by retention cleanup; stop retrying.
                return if row.phase == PHASE_RECOVERING {
                    None
                } else {
                    Some(AlertStateRow {
                        next_retry_at: None,
                        updated_at: now_ms,
                        ..row.clone()
                    })
                };
            }
            Err(err) => {
                tracing::warn!(
                    "failed to load alert_event {} for retry: {err}",
                    row.event_id
                );
                return Some(AlertStateRow {
                    next_retry_at: Some(now_ms + backoff_ms(row.attempts + 1)),
                    updated_at: now_ms,
                    ..row.clone()
                });
            }
        };

        let route = resolve_notification_route(&self.config, row.force_direct);
        if route == NotificationRoute::Unavailable {
            return if row.phase == PHASE_RECOVERING {
                None
            } else {
                Some(AlertStateRow {
                    next_retry_at: None,
                    updated_at: now_ms,
                    ..row.clone()
                })
            };
        }

        let res = self
            .deliver_and_record(
                route,
                &AlertPayload {
                    row_id: event.id,
                    ts_ms: event.ts,
                    host_id: &row.host_id,
                    title: &event.title,
                    message: &event.message,
                },
            )
            .await;

        if row.phase == PHASE_RECOVERING {
            if res.delivered {
                return None;
            }
            let attempts = row.attempts.saturating_add(1);
            return Some(AlertStateRow {
                attempts,
                next_retry_at: Some(now_ms + backoff_ms(attempts)),
                updated_at: now_ms,
                ..row.clone()
            });
        }

        let attempts = row.attempts.saturating_add(1);
        Some(AlertStateRow {
            delivered: res.delivered,
            ever_delivered: row.ever_delivered || res.delivered,
            attempts,
            next_retry_at: (!res.delivered).then_some(now_ms + backoff_ms(attempts)),
            updated_at: now_ms,
            ..row.clone()
        })
    }

    pub async fn clear_rule(&self, rule_id: &str) {
        self.remove_states_where(|k, _| k.rule_id == rule_id).await;
    }

    pub async fn clear_host_and_source(&self, host_id: &str, source: &str) {
        self.remove_states_where(|k, src| k.host_id == host_id || src == Some(source))
            .await;
    }

    async fn cleanup_removed_by_kinds(&self, active_hosts: &HashSet<String>, kinds: &[&str]) {
        let Ok(rules) = self.store.get_alert_rules() else {
            return;
        };
        let rule_ids: HashSet<String> = rules
            .into_iter()
            .filter(|r| kinds.contains(&r.kind.as_str()))
            .map(|r| r.id)
            .collect();
        self.remove_states_where(|k, _| {
            rule_ids.contains(&k.rule_id) && !active_hosts.contains(&k.host_id)
        })
        .await;
    }

    /// Silently clears host-scoped alert states (hardware + node) for hosts no longer present.
    pub async fn cleanup_removed_hosts(&self, active_hosts: &HashSet<String>) {
        self.cleanup_removed_by_kinds(
            active_hosts,
            &["cpu", "memory", "temperature", "disk", "node"],
        )
        .await;
    }

    /// Silently clears `node`-kind alert states for paired nodes no longer present in SQLite.
    pub async fn cleanup_removed_paired_nodes(&self, active_node_names: &HashSet<String>) {
        self.cleanup_removed_by_kinds(active_node_names, &["node"])
            .await;
    }
}
