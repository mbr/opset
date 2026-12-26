# upset

Implements an [OpSet](https://arxiv.org/abs/1805.04263) CRDT, including state materialization. You supply the operations; `upset` takes care of the rest!

## Grow-only set

[CRDTs](https://crdt.tech/) are conflict-free replicated data types, which is a mouthful. Slightly simplified, they're a way to distribute data so that it can be edited simultaneously by multiple parties and still be merged in the end without anyone ever having to resolve a merge conflict!

A [grow-only set](<https://en.wikipedia.org/wiki/Conflict-free_replicated_data_type#G-Set_(Grow-only_Set)>) is one of the simplest of these CRDTs. It's a set of unique items that keeps growing forever. So if Alice and Bob each start with a common set of `{A, B}` and Alice adds `X` while Bob adds `Y`, they end up with `{A, B, X}` and `{A, B, Y}`, respectively.

_Merging these into one set again is conflict-free._ For example, Alice and Bob can send each other their entire sets, take the union and both end up with `{A, B, X, Y}`.

[G-Sets](https://crdt.tech/papers.html#Tschudin2022connectionless) (as cool people call them) have two important properties: their elements have no inherent order (they're sets, so `{A, B, X, Y}` is the same as `{Y, A, X, B}`), and no elements can ever be removed.

## OpSets

We can now define what an operation means. An operation describes a change to some state. If we give each operation a unique ID and define a total order on those IDs, we have a well-defined order in which to apply the operations. If we had unique timestamps, for example, we could represent each operation as `(timestamp, change)`, with `change` being something like `CreateThing`, `UpdateThing` or `DeleteThing`.

Now that our operations are nicely ordered by timestamp, we can go ahead and merge different sets of them. Our state starts out empty, and we apply each operation to it in order. The one thing we still have to take into account is _conflict-freeness_: sometimes operations might seem nonsensical. For example, if Alice deletes thing `X` on her machine and Bob updates thing `X` on his, we might end up with `CreateThing(X), DeleteThing(X), UpdateThing(X)` when we merge the two sets.

The solution here is to simply allow "nonsensical" operations -- by doing nothing! Updating a thing that no longer exists simply leaves the state unchanged. So does deleting a nonexistent thing.

## `upset`'s design choices

`upset` uses [Snowflake](https://en.wikipedia.org/wiki/Snowflake_ID)-style [UUIDv7s](https://www.rfc-editor.org/rfc/rfc9562.html#section-5.7).

## Example

Alice and Bob share a todo list. While offline, Alice checks off a task and Bob renames it. When they sync, both edits survive. Alice can even undo her checkmark without losing Bob's new title.

Implement [`Operation`] as if there were only one user. The ID of the `Add` change doubles as the task ID, so later edits can refer to the task even if its title changes.

```rust
use std::collections::BTreeMap;
use upset::{Change, Materializer, Operation};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Task {
    title: String,
    done: bool,
}

#[derive(Clone, Eq, PartialEq)]
enum Edit {
    Add(String),
    Rename(Uuid, String),
    SetDone(Uuid, bool),
}

impl Operation for Edit {
    type State = BTreeMap<Uuid, Task>;
    type Effect = ();

    fn apply(&self, id: Uuid, tasks: &mut Self::State) {
        match self {
            Edit::Add(title) => {
                tasks.insert(id, Task { title: title.clone(), done: false });
            }
            Edit::Rename(task, title) => {
                if let Some(task) = tasks.get_mut(task) {
                    task.title = title.clone();
                }
            }
            Edit::SetDone(task, done) => {
                if let Some(task) = tasks.get_mut(task) {
                    task.done = *done;
                }
            }
        }
    }
}

let mut alice = Materializer::<Edit>::default();
let mut bob = Materializer::<Edit>::default();
let add = Change::edit(Edit::Add("Buy milk".into()));
let milk = add.id;
alice.push([add.clone()])?;
bob.push([add])?;

// Edit the same task independently.
let check = Change::edit(Edit::SetDone(milk, true));
let check_id = check.id;
alice.push([check])?;
bob.push([Change::edit(Edit::Rename(milk, "Buy oat milk".into()))])?;

// Exchange histories. Changes already seen are ignored.
alice.push(bob.changes().cloned())?;
bob.push(alice.changes().cloned())?;
assert_eq!(alice.state(), bob.state());
assert_eq!(alice.state()[&milk].title, "Buy oat milk");
assert!(alice.state()[&milk].done);

// Undo the checkmark, not the task or its new title.
let undo = Change::undo(check_id);
let undo_id = undo.id;
alice.push([undo])?;
assert!(!alice.state()[&milk].done);
assert_eq!(alice.state()[&milk].title, "Buy oat milk");

// Redo by undoing the undo.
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

Undo does not cancel dependent operations. If Alice undoes `Add`, Bob's `Rename` still runs. In this example it does nothing because the task is missing. Redoing `Add` restores the task with Bob's title.

**UUIDv7 approximates wall-clock order, not causality.** If clock skew causes `Rename` to sort before `Add`, the task keeps its original title even after both changes arrive. Put required initial properties in the creation edit. For a gesture that must be undone as a unit, use one operation, not a delivery batch.

## Keeping a view up to date

[`Materializer::push`] sorts and deduplicates each batch. Ordinary appends run once, without cloning the state or walking the old history. A late insertion or new undo triggers one replay for the batch. The returned [`Update`] tells a view whether to process incremental effects or refresh from the new state. Effects are disposable; replay must not send messages or perform other external work.

The full history stays in memory. A materializer is not a storage engine or a transport. The application handles document identity, permissions, persistence and eventual delivery. Equal histories imply equal state, not that every user's intent survived.

## Background

The model follows [OpSets: Sequential Specifications for Replicated Datatypes](https://arxiv.org/abs/1805.04263), with UUIDv7 ordering and a separate cancellation pass. It grew out of the [argh outliner](https://compilersaysno.com/posts/select-star-from-clickbait/).
