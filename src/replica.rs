//! Authors local changes against the same history used for replay.

use std::time::Duration;

use rand_core::Rng;
use uuid::{Timestamp, Uuid};

use crate::{
    Action, Change, Collision, Materializer, Operation, Replica, ReplicaError, Update, lamport,
};

impl<O: Operation> Replica<O> {
    /// Uses ordinary UUIDv7s, just like [`Change::edit`].
    ///
    /// A local edit can sort before a remote edit it depends on, even with
    /// synchronized clocks. Use [`Self::causal_uuid_v7`] to prevent this.
    pub fn uuid_v7(seed: O::State) -> Self {
        Self {
            materializer: Materializer::new(seed),
            rng: (),
            next_id: |_, _| Some(Uuid::now_v7()),
        }
    }

    /// Uses UUIDv7s that sort after all changes already in the replica.
    ///
    /// If a fresh UUIDv7 would not sort last, use the millisecond after the
    /// greatest known timestamp instead. One fast clock can therefore push
    /// other replicas' timestamps into the future.
    pub fn causal_uuid_v7(seed: O::State) -> Self {
        Self {
            materializer: Materializer::new(seed),
            rng: (),
            next_id: |previous, _| causal_v7(previous, Uuid::now_v7()),
        }
    }

    /// Uses [Lamport UUIDv8s](crate::lamport) instead of wall-clock time.
    ///
    /// Seed each replica's random number generator independently. To resume
    /// editing, load the history with [`Self::push`]. No separate counter
    /// needs to be saved, even when switching from UUIDv7.
    pub fn lamport<R: Rng>(seed: O::State, rng: R) -> Replica<O, R> {
        Replica {
            materializer: Materializer::new(seed),
            rng,
            next_id: lamport::next_after,
        }
    }
}

impl<O: Operation, R> Replica<O, R> {
    /// Inserts an edit and returns its ID and the resulting view update.
    ///
    /// Use [`Self::get`] with the returned ID to save or send the change.
    /// To retry a delivery, resend that change rather than editing again.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicaError`] on clock exhaustion or an ID collision.
    pub fn edit(&mut self, operation: O) -> Result<(Uuid, Update<O::Effect>), ReplicaError> {
        self.author(Action::Edit(operation))
    }

    /// Inserts an undo and returns its own ID and the resulting view update.
    ///
    /// To redo, pass the returned ID to this method again.
    ///
    /// # Errors
    ///
    /// Returns [`ReplicaError`] on clock exhaustion or an ID collision.
    pub fn undo(&mut self, target: Uuid) -> Result<(Uuid, Update<O::Effect>), ReplicaError> {
        self.author(Action::Undo(target))
    }

    /// Assigns and inserts an ID before the next local change can be authored.
    fn author(&mut self, action: Action<O>) -> Result<(Uuid, Update<O::Effect>), ReplicaError> {
        let previous = self.changes().next_back().map_or(Uuid::nil(), |c| c.id);
        let id = (self.next_id)(previous, &mut self.rng).ok_or(ReplicaError::ClockExhausted)?;
        let update = self.push([Change { id, action }])?;
        Ok((id, update))
    }

    /// Merges existing changes without replacing their IDs.
    ///
    /// The replica's ordering policy applies only to [`Self::edit`] and
    /// [`Self::undo`]. Even on a causal replica, a change received here can
    /// sort before one it depends on if its author used ordinary UUIDv7s.
    ///
    /// # Errors
    ///
    /// Rejects the whole batch on a [`Collision`], like [`Materializer::push`].
    pub fn push(
        &mut self,
        incoming: impl IntoIterator<Item = Change<O>>,
    ) -> Result<Update<O::Effect>, Collision> {
        self.materializer.push(incoming)
    }

    /// Borrows the current application state.
    pub fn state(&self) -> &O::State {
        self.materializer.state()
    }

    /// Looks up a change by ID, even if it has been undone.
    pub fn get(&self, id: Uuid) -> Option<&Change<O>> {
        self.materializer.get(id)
    }

    /// Iterates over the full history in UUID order, not delivery order.
    ///
    /// The greatest ID is not a synchronization cursor. A change received
    /// later can sort before it.
    pub fn changes(&self) -> impl DoubleEndedIterator<Item = &Change<O>> + ExactSizeIterator {
        self.materializer.changes()
    }

    /// Borrows the underlying materializer for read-only access.
    pub fn materializer(&self) -> &Materializer<O> {
        &self.materializer
    }
}

/// Keeps the local UUID if possible, otherwise starts a fresh millisecond.
fn causal_v7(previous: Uuid, local: Uuid) -> Option<Uuid> {
    if local > previous {
        return Some(local);
    }
    let time = Duration::from_millis(lamport::next_counter(previous)?);
    let timestamp = Timestamp::from_unix_time(time.as_secs(), time.subsec_nanos(), 0, 0);
    Some(Uuid::new_v7(timestamp))
}

#[cfg(test)]
mod tests {
    use uuid::uuid;

    use super::causal_v7;
    use crate::lamport;

    /// Only advance the millisecond when the local ID would not sort last.
    #[test]
    fn same_millisecond() {
        let a = uuid!("019c0000-0000-7000-8000-000000000001");
        let b = uuid!("019c0000-0000-7000-8000-000000000002");
        assert_eq!(causal_v7(a, b), Some(b));
        for local in [a, b] {
            let next = causal_v7(b, local).expect("clock has room");
            assert_eq!(lamport::counter(next), lamport::counter(b) + 1);
        }
    }
}
