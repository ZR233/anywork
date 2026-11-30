use super::*;
use crate::connectors::state_file::{ObservedDirect, PairingRow};

const PAIRING_LIMIT: usize = 32;
const PAIRING_TTL_SECONDS: i64 = 7 * 24 * 60 * 60;

impl BotStateStore {
    pub async fn observe_direct(
        &self,
        chat_id: &str,
        open_id: Option<&str>,
        name: Option<&str>,
    ) -> Result<(), FeishuError> {
        self.runtime_state
            .update(|state| {
                let old_name = state
                    .observed_directs
                    .get(chat_id)
                    .and_then(|direct| direct.name.clone());
                state.observed_directs.insert(
                    chat_id.to_owned(),
                    ObservedDirect {
                        chat_id: chat_id.to_owned(),
                        open_id: open_id.filter(|id| !id.is_empty()).map(str::to_owned),
                        name: name
                            .filter(|name| !name.is_empty())
                            .map(str::to_owned)
                            .or(old_name),
                        last_observed_at: unix_seconds(),
                    },
                );
                Ok(())
            })
            .await
            .map_err(storage)
    }

    pub(crate) async fn last_activity_at(&self) -> Result<Option<i64>, FeishuError> {
        let db = self.db().await?;
        let row = db
            .query_one_raw(statement(
                "SELECT MAX(updated_at) AS at FROM send_operations",
                vec![],
            ))
            .await
            .map_err(storage)?
            .ok_or_else(stored_record_unreadable)?;
        let sent = row.try_get::<Option<i64>>("", "at").map_err(storage)?;
        let observed = self
            .runtime_state
            .update(|state| {
                Ok(state
                    .observed_directs
                    .values()
                    .map(|direct| direct.last_observed_at)
                    .max())
            })
            .await
            .map_err(storage)?;
        Ok(sent.max(observed))
    }

    pub async fn list_observed_directs(&self) -> Result<Vec<ObservedDirect>, FeishuError> {
        self.runtime_state
            .update(|state| {
                let mut directs = state.observed_directs.values().cloned().collect::<Vec<_>>();
                directs.sort_by_key(|direct| std::cmp::Reverse(direct.last_observed_at));
                Ok(directs)
            })
            .await
            .map_err(storage)
    }

    pub async fn record_pairing(
        &self,
        request_id: &str,
        open_id: &str,
        display_name: Option<&str>,
    ) -> Result<(), FeishuError> {
        let admitted = self
            .runtime_state
            .update(|state| {
                let now = unix_seconds();
                prune_pairings(&mut state.pairing_requests, now);
                let display_name = display_name
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned);
                if let Some(pairing) = state.pairing_requests.get_mut(open_id) {
                    pairing.display_name = display_name;
                    pairing.created_at = now;
                    return Ok(true);
                }
                if state.pairing_requests.len() >= PAIRING_LIMIT {
                    return Ok(false);
                }
                anyhow::ensure!(
                    !state
                        .pairing_requests
                        .values()
                        .any(|row| row.request_id == request_id),
                    "duplicate pairing request ID"
                );
                state.pairing_requests.insert(
                    open_id.to_owned(),
                    PairingRow {
                        request_id: request_id.to_owned(),
                        open_id: open_id.to_owned(),
                        display_name,
                        created_at: now,
                    },
                );
                Ok(true)
            })
            .await
            .map_err(storage)?;
        if admitted {
            Ok(())
        } else {
            Err(FeishuError::new(
                FeishuErrorKind::Unavailable,
                "pairing request budget is full",
                true,
                None,
            ))
        }
    }

    pub async fn list_pairings(&self) -> Result<Vec<PairingRow>, FeishuError> {
        self.runtime_state
            .update(|state| {
                prune_pairings(&mut state.pairing_requests, unix_seconds());
                let mut pairings = state.pairing_requests.values().cloned().collect::<Vec<_>>();
                pairings.sort_by_key(|pairing| std::cmp::Reverse(pairing.created_at));
                pairings.truncate(PAIRING_LIMIT);
                Ok(pairings)
            })
            .await
            .map_err(storage)
    }

    pub async fn clear_pairing(&self, open_id: &str) -> Result<(), FeishuError> {
        self.runtime_state
            .update(|state| {
                state.pairing_requests.remove(open_id);
                Ok(())
            })
            .await
            .map_err(storage)
    }
}

fn prune_pairings(pairings: &mut std::collections::BTreeMap<String, PairingRow>, now: i64) {
    let cutoff = now.saturating_sub(PAIRING_TTL_SECONDS);
    pairings.retain(|_, row| row.created_at >= cutoff);
}
