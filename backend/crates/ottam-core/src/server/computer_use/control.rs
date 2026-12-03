//! Which apps each conversation's running `computer` calls act on, for the
//! chat header (`docs/architecture/backend/mcp.md` § Computer Use).

use super::OutboundSink;
use crate::mcp::ControlHold;
use ottam_protocol::{
    ComputerUseControlChangedParams, ConversationID, ProtocolNotification,
    METHOD_COMPUTER_USE_CONTROL_CHANGED,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone, Default)]
pub(super) struct ControlledApps {
    conversations: Arc<Mutex<HashMap<ConversationID, Apps>>>,
}

/// By rule key: the app's name, and how many running calls act on it.
type Apps = BTreeMap<String, (String, usize)>;

impl ControlledApps {
    /// Count a call on `apps` (rule key and name) until the hold drops.
    pub(super) fn hold(
        &self,
        outbound: Option<OutboundSink>,
        conversation_id: ConversationID,
        apps: Vec<(String, String)>,
    ) -> ControlHold {
        let mut conversations = self.lock();
        let running = conversations.entry(conversation_id.clone()).or_default();
        let before = running.len();
        for (key, name) in &apps {
            running.entry(key.clone()).or_insert_with(|| (name.clone(), 0)).1 += 1;
        }
        if running.len() != before {
            // Under the lock, so clients hear changes in order.
            notify(outbound.as_ref(), &conversation_id, running);
        }
        drop(conversations);
        Box::new(Hold {
            controlled: self.clone(),
            outbound,
            conversation_id,
            keys: apps.into_iter().map(|(key, _)| key).collect(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ConversationID, Apps>> {
        self.conversations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(test)]
    pub(super) fn names(&self, conversation_id: &str) -> Vec<String> {
        self.lock()
            .get(&ConversationID(conversation_id.to_owned()))
            .map(names)
            .unwrap_or_default()
    }
}

struct Hold {
    controlled: ControlledApps,
    outbound: Option<OutboundSink>,
    conversation_id: ConversationID,
    keys: Vec<String>,
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut conversations = self.controlled.lock();
        let Some(running) = conversations.get_mut(&self.conversation_id) else {
            return;
        };
        let before = running.len();
        for key in &self.keys {
            if let Some((_, calls)) = running.get_mut(key) {
                *calls -= 1;
                if *calls == 0 {
                    running.remove(key);
                }
            }
        }
        if running.len() != before {
            notify(self.outbound.as_ref(), &self.conversation_id, running);
        }
        if running.is_empty() {
            conversations.remove(&self.conversation_id);
        }
    }
}

fn names(apps: &Apps) -> Vec<String> {
    apps.values().map(|(name, _)| name.clone()).collect()
}

fn notify(outbound: Option<&OutboundSink>, conversation_id: &ConversationID, apps: &Apps) {
    let Some(outbound) = outbound else { return };
    let notification = ProtocolNotification::new(
        METHOD_COMPUTER_USE_CONTROL_CHANGED,
        ComputerUseControlChangedParams {
            conversation_id: conversation_id.clone(),
            apps: names(apps),
        },
    );
    if let Ok(value) = serde_json::to_value(notification) {
        let _ = outbound.notify(value);
    }
}
