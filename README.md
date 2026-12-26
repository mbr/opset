# upset

Turn a sequential state machine into a replicated data type with selective undo.

Replicas exchange immutable **changes**, not snapshots. Merging means taking the union of two sets. The current state is what you get by applying the uncancelled edits in UUID order. Edits do not have to commute.

## Example

Consider a drawing with a stack of translucent layers. The order matters: a blue layer over a yellow one looks different from yellow over blue. Each replica can paint locally, exchange changes later and agree on the stack without a server choosing the order.

Implement [`Operation`] for a paint stroke. The state is the ordered stack. The effect is `()` because this example has no UI to refresh.

```rust
use upset::{Change, Materializer, Operation};
use uuid::Uuid;

#[derive(Clone, Eq, PartialEq)]
struct Paint(&'static str);

impl Operation for Paint {
    type State = Vec<(Uuid, &'static str)>;
    type Effect = ();

    fn apply(&self, id: Uuid, layers: &mut Self::State) {
        layers.push((id, self.0));
    }
}

let mut alice = Materializer::<Paint>::default();
let mut bob = Materializer::<Paint>::default();
let blue = Change::edit(Paint("blue"));
let blue_id = blue.id;
alice.push([blue])?;
bob.push([Change::edit(Paint("yellow"))])?;

// Each side can send everything it knows. Echoes are harmless.
alice.push(bob.changes().cloned())?;
bob.push(alice.changes().cloned())?;
assert_eq!(alice.state(), bob.state());
assert_eq!(alice.state().len(), 2);

// Remove only Alice's contribution, without restoring an old snapshot.
let undo = Change::undo(blue_id);
let undo_id = undo.id;
alice.push([undo])?;
assert_eq!(alice.state().len(), 1);
assert_eq!(alice.state()[0].1, "yellow");

// Redo restores the original layer at its original position.
alice.push([Change::undo(undo_id)])?;
assert_eq!(alice.into_state(), bob.into_state());
# Ok::<(), upset::Collision>(())
```

## What gets replicated?

A [`Change`] pairs a UUIDv7 with an [`Action`]: either a domain edit or an undo targeting another change. Persist these records, including cancelled ones. Retry the original record, not another call to `Change::edit`. Reusing an ID for a different action is a [`Collision`], not an update.

Each [`Materializer`] holds one document. Start replicas with the same seed and interpretation rules. Exchange changes however you like: stream them over a socket, poll a database, or import a file. A late change can sort before any record you have, so the largest UUID you have seen is **not** a synchronization cursor.

## What gets replayed?

The reference algorithm is short:

1. Resolve undos over the entire known set.
2. Start from the seed.
3. Visit edits in ascending UUID order, skipping cancelled ones. Call [`Operation::apply`] for each remaining edit.

An active undo cancels its target even if the target has not arrived yet. If two people undo the same change, undoing just one of those undos does not bring it back. Self-undos and cycles of undos have no outgoing effect.

Undo does not cancel dependent operations. If you undo the creation of a layer, a later rename still runs. Your application decides what a rename of a missing layer means. Redoing the creation can make the rename effective again.

**UUIDv7 approximates wall-clock order, not causality.** If the rename sorts before the creation due to clock skew, a rename that ignores missing layers will stay ineffective even after both changes arrive. Put required initial properties in the creation edit. For a gesture that must be undone as a unit, use one operation, not a delivery batch.

## Keeping a view up to date

[`Materializer::push`] sorts and deduplicates each batch. Ordinary appends run once, without cloning the state or walking the old history. A late insertion or new undo triggers one replay for the batch. The returned [`Update`] tells a view whether to process incremental effects or refresh from the new state. Effects are disposable; replay must not send messages or perform other external work.

The full history stays in memory. A materializer is not a storage engine or a transport. The application handles document identity, permissions, persistence and eventual delivery. Equal histories imply equal state, not that every user's intent survived.

## Background

The model follows [OpSets: Sequential Specifications for Replicated Datatypes](https://arxiv.org/abs/1805.04263), with UUIDv7 ordering and a separate cancellation pass. It grew out of the [argh outliner](https://compilersaysno.com/posts/select-star-from-clickbait/).
