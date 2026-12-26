# upset

Implements an [OpSet](https://arxiv.org/abs/1805.04263) CRDT, including state materialization, in a [sans-io](https://www.firezone.dev/blog/sans-io) manner. You supply the operations; `upset` takes care of the rest!

## Grow-only set

[CRDTs](https://crdt.tech/) are conflict-free replicated data types, which is a mouthful. Slightly simplified, they're a way to distribute data so that it can be edited simultaneously by multiple parties and still be merged in the end without anyone ever having to resolve a merge conflict!

A [grow-only set](<https://en.wikipedia.org/wiki/Conflict-free_replicated_data_type#G-Set_(Grow-only_Set)>) is one of the simplest of these CRDTs. It's a set of unique items that keeps growing forever. So if Alice and Bob each start with a common set of `{A, B}` and Alice adds `X` while Bob adds `Y`, they end up with `{A, B, X}` and `{A, B, Y}`, respectively.

Merging these into one set again is conflict-free. For example, Alice and Bob can send each other their entire sets, take the union and both end up with `{A, B, X, Y}`.

[G-Sets](https://crdt.tech/papers.html#Tschudin2022connectionless) (as cool people call them) have two important properties: their elements have no inherent order (they're sets, so `{A, B, X, Y}` is the same as `{Y, A, X, B}`), and no elements can ever be removed.

## OpSets

We can now define what an operation means: an operation describes a change to some state. If we give each operation a unique ID and define a total order on those IDs, we have a well-defined order in which to apply the operations. If we had unique timestamps, for example, we could represent each operation as `(timestamp, change)`, with `change` being something like `CreateThing`, `UpdateThing` or `DeleteThing`.

To merge two sets of operations, we simply take their union, just as before. So what did we need the timestamps for? Well, now Alice and Bob can each start with an empty state and apply the operations in the same order!

```text
apply: (State, Operation) -> State
```

There's one important restriction on our operations: applying them has to be deterministic. Given the same state and the same operation, we must always end up with the same new state.

The one thing we still have to take into account is _conflict-freeness_: sometimes operations might seem nonsensical. For example, if Alice deletes thing `X` on her machine and Bob updates thing `X` on his, we might end up with `CreateThing(X), DeleteThing(X), UpdateThing(X)` when we order the merged set by timestamp.

We have to define what happens even for these "nonsensical" operations. One simple solution is to do nothing! Updating a thing that no longer exists simply leaves the state unchanged, as does deleting a nonexistent thing.

## `upset`'s design choices

`upset` uses [Snowflake](https://en.wikipedia.org/wiki/Snowflake_ID)-style [UUIDv7s](https://www.rfc-editor.org/rfc/rfc9562.html#section-5.7), which have the nice property of being ordered by timestamp (be mindful of clock skew, though: `upset` trusts that clocks are reasonably in sync).

These UUIDs often pull double duty. If an operation creates an item, we can reuse the UUID of the operation as the ID of the item. In our example, `X` could simply be the UUID of the `CreateThing` operation.

`upset` also has built-in undo support: assume Alice decides she didn't want to delete `X` after all. We can't very well remove `DeleteThing(X)` from our grow-only set. So we add _another_ operation, `Undo`, which takes the ID of the operation we'd like to undo. `upset` simply skips Alice's `DeleteThing(X)` when applying the operations, and all of a sudden Bob's `UpdateThing(X)` makes sense again! Since `Undo` is itself an operation with an ID, we get redo for free by undoing the undo!

Applying all the operations to our initial state to arrive at the current state is called _materialization_, which the aptly named [`Materializer`] takes care of.

Materialization is incremental: as long as new edits sort after all previously known operations, we can simply apply them to the current state. If we receive an operation that needs to be inserted somewhere in the middle, or an `Undo`, we have to rebuild the state from scratch.

`upset` makes no assumptions about how operations are exchanged between replicas. That's application-specific.

One downside of this approach is that we have to keep the entire history of operations around. `upset` keeps these in memory and makes no attempt at garbage collection or compaction.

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
            Edit::Rename(id, title) => if let Some(task) = tasks.get_mut(id) {
                task.title = title.clone();
            },
            Edit::SetDone(id, done) => if let Some(task) = tasks.get_mut(id) {
                task.done = *done;
            },
        }
    }
}

let mut alice = Materializer::default();
let add = Change::edit(Edit::Add("Buy milk".into()));
let milk = add.id;
alice.push([add])?;
let mut bob = alice.clone();

// Edit the same task independently, then exchange just the new changes.
let check = Change::edit(Edit::SetDone(milk, true));
let rename = Change::edit(Edit::Rename(milk, "Buy oat milk".into()));
alice.push([check.clone()])?;
bob.push([rename.clone()])?;

alice.push([rename])?;
bob.push([check.clone()])?;
assert_eq!(alice.state(), bob.state());
assert_eq!(alice.state()[&milk].title, "Buy oat milk");
assert!(alice.state()[&milk].done);

// Undo the checkmark, not the task or its new title.
let undo = Change::undo(check.id);
alice.push([undo.clone()])?;
assert!(!alice.state()[&milk].done);
assert_eq!(alice.state()[&milk].title, "Buy oat milk");

// Redo by undoing the undo.
alice.push([Change::undo(undo.id)])?;
assert_eq!(alice.into_state(), bob.into_state());
# Ok::<(), upset::Collision>(())
```

## Patterns

OpSets make a few common patterns easy:

- **Multiplayer editing:** As in our example, any number of people can edit the same document if we represent it as a set of operations.
- **Load and save:** Simply write the set of operations to disk, preferably in the order returned by [`Materializer::changes`]. To load it again, start with the same initial state and pass the operations to [`Materializer::push`]. See `serde` below.
- **Unlimited undo:** Already built in!

## Features

- `serde`: [`Change`] and [`Action`] implement `Serialize` and `Deserialize` if your operation type implements the respective traits. Support is enabled unconditionally.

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
