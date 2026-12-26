#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::collections::{BTreeMap, HashSet};

use thiserror::Error;
use uuid::Uuid;

pub mod lamport;
mod replica;
mod undo;

/// The sequential semantics of one application edit.
///
/// Operations need not commute. Given the same inputs, [`apply`](Self::apply)
/// must produce the same state on every replica. In particular, capture random
/// choices and external data in the operation rather than looking them up here.
/// Equality must compare the complete immutable payload, not just its subject.
pub trait Operation: Eq {
    /// Everything needed to interpret the next edit, including nonvisual state.
    ///
    /// The materializer clones the seed on initialization and replay, not on
    /// each edit. Cloning a materializer also clones its current state.
    /// Mutating a clone must not affect the original or any other clone.
    type State: Clone;

    /// A disposable hint to the caller, such as a dirty region or simply `()`.
    type Effect;

    /// Applies this edit at its position in UUID order.
    ///
    /// `id` is the enclosing change's ID, suitable as the identity of a newly
    /// created object. Handle missing dependencies and invalidated assumptions
    /// here. For example, a move that would introduce a cycle can do nothing.
    /// An edit can run many times during replay. Do not perform I/O or publish
    /// events here.
    fn apply(&self, id: Uuid, state: &mut Self::State) -> Self::Effect;
}

/// An immutable unit of replication and selective undo.
///
/// [`Change::edit`] and [`Change::undo`] generate ordinary UUIDv7s. To order
/// new changes after the ones you've seen, use [`Replica::causal_uuid_v7`]
/// or [`Replica::lamport`]. For retries, persist and resend the original
/// change. Preserve imported IDs verbatim.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Deserialize, serde::Serialize))]
pub struct Change<O> {
    /// Identity, replay position and handle for undo, compared in byte order.
    pub id: Uuid,
    /// What happened, independent of delivery or storage metadata.
    pub action: Action<O>,
}

impl<O> Change<O> {
    /// Gives an application edit a fresh UUIDv7.
    ///
    /// IDs increase within a process, but not necessarily across replicas.
    /// Even with synchronized clocks, two edits in the same millisecond can
    /// sort in either order. For example, a rename can sort before the edit
    /// that created the item, even if the user already saw it.
    pub fn edit(operation: O) -> Self {
        Self {
            id: Uuid::now_v7(),
            action: Action::Edit(operation),
        }
    }

    /// Creates a cancellation. To redo, target the undo's own ID.
    ///
    /// The target need not have arrived yet or sort before the undo.
    pub fn undo(target: Uuid) -> Self {
        Self {
            id: Uuid::now_v7(),
            action: Action::Undo(target),
        }
    }
}

/// The immutable body of a [`Change`].
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Deserialize, serde::Serialize))]
pub enum Action<O> {
    /// A single application operation, possibly representing a whole gesture.
    Edit(O),
    /// Suppress the change with this ID while this undo is active.
    Undo(Uuid),
}

/// How to refresh a view after a local edit, undo or merge.
///
/// [`Replica::edit`] and [`Replica::undo`] return this alongside the new ID.
/// [`Replica::push`] and [`Materializer::push`] return one update per batch.
///
/// These hints depend on delivery order. Keep any reproducible transcript in
/// [`Operation::State`] instead.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Update<E> {
    /// Effects of newly applied edits in replay order. An empty vector means
    /// no application code ran, not necessarily that the history is unchanged.
    Incremental(Vec<E>),
    /// Discard derived caches and read the new state. Some previously applied
    /// edits may now be cancelled or have different effects.
    Rebuilt,
}

/// Two distinct actions claimed the same UUID. The batch was not inserted.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("conflicting actions for change {id}")]
pub struct Collision {
    /// The conflicting ID, either within the batch or against known history.
    pub id: Uuid,
}

/// A materializer that also authors local changes.
///
/// Choose how to order local changes when creating the replica:
///
/// - [`Self::uuid_v7`] uses the local clock, ignoring other writers' clocks.
/// - [`Self::causal_uuid_v7`] advances past the greatest known ID if necessary.
/// - [`Self::lamport`] uses a logical counter instead of wall-clock time.
///
/// [`Self::edit`] and [`Self::undo`] insert the change before returning its ID
/// and the resulting [`Update`]. Use [`Self::push`] to merge changes from
/// other replicas or restore saved history, not to generate new IDs.
///
/// The two causal modes use the full history as their clock, including undos
/// and cancelled edits. They order each local change after everything seen so
/// far, but a concurrent change can still arrive later and sort earlier.
pub struct Replica<O: Operation, R = ()> {
    /// History and cached application state.
    materializer: Materializer<O>,
    /// Source of randomness for logical IDs, unused in UUIDv7 modes.
    rng: R,
    /// The chosen policy, fixed for the lifetime of the replica.
    next_id: fn(Uuid, &mut R) -> Option<Uuid>,
}

/// Failure to author or merge changes on a [`Replica`].
///
/// [`Replica::push`] can only fail with a [`Collision`], which converts to
/// this error with `?`.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum ReplicaError {
    /// The next logical tick or millisecond would exceed 48 bits.
    #[error("change ID clock exhausted")]
    ClockExhausted,
    /// Two different actions claimed the same ID.
    #[error(transparent)]
    Collision(#[from] Collision),
}

/// A grow-only operation set and its cached sequential interpretation.
///
/// The only way to change the projection is to [`push`](Self::push) immutable
/// changes. Replicas with equal seeds, operations and interpretation rules
/// converge regardless of delivery order. The caller must keep histories for
/// different documents or incompatible rules apart.
///
/// Storage grows with the entire history, including cancelled changes.
#[derive(Clone, Debug)]
pub struct Materializer<O: Operation> {
    /// Starting point for every cold replay.
    seed: O::State,
    /// Immutable changes indexed by identity and ordered for replay.
    changes: BTreeMap<Uuid, Change<O>>,
    /// Targets of active undos, including changes not yet received.
    cancelled: HashSet<Uuid>,
    /// Projection of all active edits in the current set.
    state: O::State,
}

impl<O: Operation> Materializer<O> {
    /// Starts an empty history with a non-undoable initial state.
    pub fn new(seed: O::State) -> Self {
        Self {
            state: seed.clone(),
            seed,
            changes: BTreeMap::new(),
            cancelled: HashSet::new(),
        }
    }

    /// Borrows the current projection without replaying any edits.
    pub fn state(&self) -> &O::State {
        &self.state
    }

    /// Consumes the materializer, returning the projection without its history.
    pub fn into_state(self) -> O::State {
        self.state
    }

    /// Iterates over the full history in UUID order, including undos and
    /// cancelled edits. Use `.cloned()` to send changes to another replica.
    ///
    /// Do not use the largest UUID as a synchronization cursor. A change
    /// received later can sort before any change already in the set.
    pub fn changes(&self) -> impl DoubleEndedIterator<Item = &Change<O>> + ExactSizeIterator {
        self.changes.values()
    }

    /// Looks up a change by identity, regardless of cancellation.
    pub fn get(&self, id: Uuid) -> Option<&Change<O>> {
        self.changes.get(&id)
    }

    /// Whether an active undo targets this ID, even if it is still missing.
    ///
    /// This is not a test for membership or for an edit having had an effect.
    pub fn is_cancelled(&self, id: Uuid) -> bool {
        self.cancelled.contains(&id)
    }

    /// Merges a delivery batch, returning a single update for the whole batch.
    ///
    /// Identical copies are free of application work. New edits sorting after
    /// the known history take logarithmic time each plus their own application
    /// cost. A batch containing any new undo or earlier insertion triggers
    /// one full replay. When loading a document or catching up with another
    /// replica, pass all available changes in one call to avoid repeated
    /// replays.
    ///
    /// A batch is not an undo unit. Encode a group of edits as one operation
    /// if they should always be undone together.
    ///
    /// # Errors
    ///
    /// Returns [`Collision`] before changing history or state if an ID has two
    /// different actions, including conflicts entirely within this batch.
    pub fn push(
        &mut self,
        incoming: impl IntoIterator<Item = Change<O>>,
    ) -> Result<Update<O::Effect>, Collision> {
        let mut fresh = BTreeMap::new();
        let mut replay = false;
        let last = self.changes.last_key_value().map(|(&id, _)| id);
        for change in incoming {
            let id = change.id;
            if let Some(known) = self.changes.get(&id).or_else(|| fresh.get(&id)) {
                if known != &change {
                    return Err(Collision { id });
                }
                continue;
            }
            replay |= last.is_some_and(|max| id < max) || matches!(change.action, Action::Undo(_));
            fresh.insert(id, change);
        }

        if replay {
            self.changes.extend(fresh);
            self.rebuild();
            return Ok(Update::Rebuilt);
        }

        let mut effects = Vec::new();
        for (id, change) in fresh {
            if let Action::Edit(op) = &change.action
                && !self.is_cancelled(id)
            {
                effects.push(op.apply(id, &mut self.state));
            }
            self.changes.insert(id, change);
        }
        Ok(Update::Incremental(effects))
    }

    /// Recomputes the projection from the seed and immutable history alone.
    ///
    /// This is the reference interpretation. It resolves cancellations over
    /// the whole set before applying any edits and discards all effects.
    pub fn rebuild(&mut self) {
        self.cancelled = undo::resolve(self.changes.values());
        self.state = self.seed.clone();
        for change in self.changes.values() {
            if let Action::Edit(op) = &change.action
                && !self.is_cancelled(change.id)
            {
                op.apply(change.id, &mut self.state);
            }
        }
    }
}

impl<O: Operation> Default for Materializer<O>
where
    O::State: Default,
{
    fn default() -> Self {
        Self::new(O::State::default())
    }
}
