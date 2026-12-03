//! The negotiation inbox carried between rounds and across ticks.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use stellar_engine::action::Message;
use stellar_engine::state::FactionId;
use stellar_engine::validation::validator::MESSAGE_TEXT_CAP;

use super::InboxMessage;

/// Bounds on what one inbox may hold, so a chatty or hostile agent cannot grow
/// another seat's prompt without limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InboxLimits {
    /// Most messages kept per recipient; later ones are dropped.
    pub max_messages_per_recipient: usize,
    /// Longest message text kept, in UTF-16 code units; longer text is cut.
    pub max_text_units: usize,
    /// Most messages one sender may put into one recipient's inbox in one tick; the rest
    /// are dropped. Stops a single seat from filling a rival's inbox before anyone else
    /// has spoken.
    pub max_messages_per_sender: usize,
    /// Total text one recipient's inbox may hold, in UTF-16 code units. Over it, the inbox
    /// is trimmed *fairly per sender* (see [`Inbox::route_seated`]): whoever wrote the most
    /// is cut first, so a flood costs the flooder, never the other senders — and the inbox
    /// can never push its reader's prompt over the model's budget.
    pub max_inbox_units: usize,
}

impl InboxLimits {
    /// No bounds at all.
    pub const UNLIMITED: Self = Self {
        max_messages_per_recipient: usize::MAX,
        max_text_units: usize::MAX,
        max_messages_per_sender: usize::MAX,
        max_inbox_units: usize::MAX,
    };
}

impl Default for InboxLimits {
    /// 64 messages per recipient, text capped like a `SendMessage` action, 4 messages per
    /// sender per recipient per tick, 4000 code units per inbox.
    fn default() -> Self {
        Self {
            max_messages_per_recipient: 64,
            max_text_units: MESSAGE_TEXT_CAP,
            max_messages_per_sender: 4,
            max_inbox_units: 4000,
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
        self,
        from: &FactionId,
        messages: &[Message],
        sent_tick: i64,
        limits: InboxLimits,
    ) -> Self {
        self.route_filtered(from, messages, sent_tick, limits, None)
    }

    /// [`route_within`](Self::route_within), delivering only to `seated` factions: a
    /// message addressed to anyone else (a typo, an invented or over-long id) is dropped
    /// instead of growing a mailbox nobody reads.
    ///
    /// Bounds, in order: the per-message text cap; `max_messages_per_sender` messages from
    /// this sender to one recipient in this tick; `max_messages_per_recipient` in total;
    /// then the recipient's inbox is trimmed to `max_inbox_units` **fairly per sender**:
    /// every sender is entitled to an equal share of the budget, unused share is handed to
    /// the others (water-filling), and a sender over its share loses its newest text first.
    /// Deterministic: it depends only on the inbox contents.
    #[must_use]
    pub fn route_seated(
        self,
        from: &FactionId,
        messages: &[Message],
        sent_tick: i64,
        limits: InboxLimits,
        seated: &BTreeSet<FactionId>,
    ) -> Self {
        self.route_filtered(from, messages, sent_tick, limits, Some(seated))
    }

    fn route_filtered(
        mut self,
        from: &FactionId,
        messages: &[Message],
        sent_tick: i64,
        limits: InboxLimits,
        seated: Option<&BTreeSet<FactionId>>,
    ) -> Self {
        let mut touched: BTreeSet<&FactionId> = BTreeSet::new();
        for message in messages {
            if seated.is_some_and(|seated| !seated.contains(&message.to)) {
                continue;
            }
            let slot = self.by_recipient.entry(message.to.clone()).or_default();
            let from_sender = slot
                .iter()
                .filter(|held| held.tick == sent_tick && &held.from == from)
                .count();
            if from_sender >= limits.max_messages_per_sender
                || slot.len() >= limits.max_messages_per_recipient
            {
                continue;
            }
            slot.push(InboxMessage::new(
                from.clone(),
                truncate_utf16(&message.text, limits.max_text_units),
                sent_tick,
            ));
            touched.insert(&message.to);
        }
        if limits.max_inbox_units != usize::MAX {
            for recipient in touched {
                if let Some(slot) = self.by_recipient.get_mut(recipient) {
                    trim_fairly(slot, limits.max_inbox_units);
                }
            }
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

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Trims one inbox to `budget` UTF-16 code units, fairly per sender (water-filling).
fn trim_fairly(slot: &mut Vec<InboxMessage>, budget: usize) {
    let mut totals: BTreeMap<FactionId, usize> = BTreeMap::new();
    for message in slot.iter() {
        *totals.entry(message.from.clone()).or_default() += units(&message.text);
    }
    if totals.values().sum::<usize>() <= budget {
        return;
    }
    // The level: senders at or under it keep everything; the others are cut down to it.
    let mut ascending: Vec<usize> = totals.values().copied().collect();
    ascending.sort_unstable();
    let mut remaining = budget;
    let mut level = 0;
    for (index, total) in ascending.iter().enumerate() {
        let share = remaining / (ascending.len() - index);
        if *total <= share {
            remaining -= total;
            level = level.max(*total);
        } else {
            level = share;
            break;
        }
    }
    // Oldest first: each over-level sender keeps its earliest text and loses its newest.
    let mut kept: BTreeMap<FactionId, usize> = BTreeMap::new();
    slot.retain_mut(|message| {
        if totals.get(&message.from).copied().unwrap_or(0) <= level {
            return true;
        }
        let used = kept.entry(message.from.clone()).or_default();
        let room = level.saturating_sub(*used);
        if room == 0 {
            return false;
        }
        if units(&message.text) > room {
            message.text = truncate_utf16(&message.text, room).to_owned();
        }
        *used += units(&message.text);
        !message.text.is_empty()
    });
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
