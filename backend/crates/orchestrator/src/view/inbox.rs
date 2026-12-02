//! The negotiation inbox carried between rounds and across ticks.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use stellar_engine::action::Message;
use stellar_engine::state::FactionId;
use stellar_engine::validation::validator::MESSAGE_TEXT_CAP;

use super::InboxMessage;

/// Bounds on what one inbox may hold, so a chatty or hostile agent cannot grow
/// another seat's prompt without limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxLimits {
    /// Most messages kept per recipient; later ones are dropped.
    pub max_messages_per_recipient: usize,
    /// Longest message text kept, in UTF-16 code units; longer text is cut.
    pub max_text_units: usize,
}

impl InboxLimits {
    /// No bounds at all.
    pub const UNLIMITED: Self = Self {
        max_messages_per_recipient: usize::MAX,
        max_text_units: usize::MAX,
    };
}

impl Default for InboxLimits {
    /// 64 messages per recipient, text capped like a `SendMessage` action.
    fn default() -> Self {
        Self {
            max_messages_per_recipient: 64,
            max_text_units: MESSAGE_TEXT_CAP,
        }
    }
}

/// Free-text negotiation messages waiting for each recipient, in delivery order.
///
/// Messages have no mechanical force: they are never part of
/// [`GameState`](stellar_engine::state::GameState), the action batch or the state
/// hash. An inbox only ever becomes [`WorldView::inbox`](super::WorldView::inbox)
/// entries of its recipient. Pending trade and treaty *offers* are engine state
/// and are not carried here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Inbox {
    by_recipient: BTreeMap<FactionId, Vec<InboxMessage>>,
}

impl Inbox {
    /// The empty inbox.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            by_recipient: BTreeMap::new(),
        }
    }

    /// An inbox over explicit per-recipient lists.
    #[must_use]
    pub const fn from_map(by_recipient: BTreeMap<FactionId, Vec<InboxMessage>>) -> Self {
        Self { by_recipient }
    }

    /// The per-recipient lists.
    #[must_use]
    pub const fn by_recipient(&self) -> &BTreeMap<FactionId, Vec<InboxMessage>> {
        &self.by_recipient
    }

    /// The messages addressed to `recipient`, in delivery order.
    #[must_use]
    pub fn for_recipient(&self, recipient: &FactionId) -> &[InboxMessage] {
        self.by_recipient.get(recipient).map_or(&[], Vec::as_slice)
    }

    /// True iff no recipient has any message.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_recipient.values().all(Vec::is_empty)
    }

    /// Total number of messages held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_recipient.values().map(Vec::len).sum()
    }

    /// This inbox plus `messages` from `from`, each routed to its `to` and
    /// stamped with `sent_tick`. Existing messages stay ahead of the new ones.
    /// A message is routed by its `to` field even if no such faction is seated.
    #[must_use]
    pub fn route(self, from: &FactionId, messages: &[Message], sent_tick: i64) -> Self {
        self.route_within(from, messages, sent_tick, InboxLimits::UNLIMITED)
    }

    /// [`route`](Self::route) under `limits`: text over the cap is cut at a
    /// character boundary and messages past a recipient's quota are dropped.
    #[must_use]
    pub fn route_within(
        mut self,
        from: &FactionId,
        messages: &[Message],
        sent_tick: i64,
        limits: InboxLimits,
    ) -> Self {
        for message in messages {
            let slot = self.by_recipient.entry(message.to.clone()).or_default();
            if slot.len() >= limits.max_messages_per_recipient {
                continue;
            }
            slot.push(InboxMessage::new(
                from.clone(),
                truncate_utf16(&message.text, limits.max_text_units),
                sent_tick,
            ));
        }
        self
    }

    /// Routes each `(sender, messages)` pair in order into a fresh inbox.
    #[must_use]
    pub fn of<'a>(
        sender_messages: impl IntoIterator<Item = (&'a FactionId, &'a [Message])>,
        sent_tick: i64,
    ) -> Self {
        sender_messages
            .into_iter()
            .fold(Self::empty(), |inbox, (from, messages)| {
                inbox.route(from, messages, sent_tick)
            })
    }
}

/// The longest prefix of `text` that fits in `max_units` UTF-16 code units.
fn truncate_utf16(text: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    for (index, c) in text.char_indices() {
        units += c.len_utf16();
        if units > max_units {
            return &text[..index];
        }
    }
    text
}
