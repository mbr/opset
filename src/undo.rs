//! Resolves cancellation independently of UUID and delivery order.

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use crate::{Action, Change};

/// Returns the targets of active undos, including absent targets.
///
/// Each undo has one outgoing edge. Process it once all incoming edges have
/// been resolved. Even a cancelled undo must retire its edge so that its
/// target can become ready. Only cycles remain at the end: every outgoing
/// edge of a cycle stays inside it, so none can suppress an ordinary edit.
pub(super) fn resolve<'a, O: 'a>(changes: impl Iterator<Item = &'a Change<O>>) -> BTreeSet<Uuid> {
    let mut targets = BTreeMap::new();
    let mut pending = BTreeMap::<Uuid, usize>::new();
    for change in changes {
        if let Action::Undo(target) = change.action {
            targets.insert(change.id, target);
            *pending.entry(target).or_default() += 1;
        }
    }

    let mut ready: Vec<_> = targets
        .keys()
        .filter(|id| !pending.contains_key(*id))
        .copied()
        .collect();
    let mut cancelled = BTreeSet::new();
    while let Some(id) = ready.pop() {
        let target = targets[&id];
        if !cancelled.contains(&id) {
            cancelled.insert(target);
        }
        let remaining = pending.get_mut(&target).expect("each edge was counted");
        *remaining -= 1;
        if *remaining == 0 && targets.contains_key(&target) {
            ready.push(target);
        }
    }
    cancelled
}
