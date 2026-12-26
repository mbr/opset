# opset

Implements an [OpSet](https://arxiv.org/abs/1805.04263) CRDT, including state materialization. You supply the operations; `opset` takes care of the rest!

## Grow-only set

[CRDTs](https://crdt.tech/) are conflict-free replicated data types, which is a mouthful. Slightly simplified, they're a way to distribute data so that it can be edited simultaneously by multiple parties and still be merged automatically in the end. That doesn't mean everybody will be happy with the result!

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

There's one more thing to take into account: sometimes operations might seem nonsensical. For example, if Alice deletes thing `X` on her machine and Bob updates thing `X` on his, we might end up with `CreateThing(X), DeleteThing(X), UpdateThing(X)` when we order the merged set by timestamp.

We have to define what happens even for these "nonsensical" operations. One simple solution is to do nothing! Updating a thing that no longer exists simply leaves the state unchanged, as does deleting a nonexistent thing.

Now armed with OpSets, we can do a little trick: represent all our application data as a stream of operations instead of a snapshot of the current state. We'll still materialize the state, but whenever we want to persist or share it, we just use the OpSet.

## `opset`'s design choices

When we create a [`Replica`], we get to choose how it generates IDs for our changes. [`Replica::uuid_v7`] uses [Snowflake](https://en.wikipedia.org/wiki/Snowflake_ID)-style [UUIDv7s](https://www.rfc-editor.org/rfc/rfc9562.html#section-5.7), which have the nice property of being ordered by timestamp (be mindful of clock skew, though: `opset` trusts that clocks are reasonably in sync).

But what if Bob's clock is a minute slow? He might rename an item Alice just created and have his rename sort _before_ its creation. [`Replica::causal_uuid_v7`] makes sure each new change sorts after all the changes we've seen so far, even if that means putting its timestamp in the future. If we don't care about wall-clock time at all, [`Replica::lamport`] uses a [Lamport clock](https://en.wikipedia.org/wiki/Lamport_timestamp) encoded in a UUIDv8 instead.

These UUIDs often pull double duty. If an operation creates an item, we can reuse the UUID of the operation as the ID of the item. In our example, `X` could simply be the UUID of the `CreateThing` operation.

`opset` also has built-in undo support: assume Alice decides she didn't want to delete `X` after all. We can't very well remove `DeleteThing(X)` from our grow-only set. So we add _another_ operation, `Undo`, which takes the ID of the operation we'd like to undo. `opset` simply skips Alice's `DeleteThing(X)` when applying the operations, and all of a sudden Bob's `UpdateThing(X)` makes sense again! Since `Undo` is itself an operation with an ID, we get redo for free by undoing the undo!

Applying all the uncancelled edits to our initial state to arrive at the current state is called _materialization_, which the aptly named [`Materializer`] takes care of.

A [`Replica`] is simply a [`Materializer`] that also knows how to create new changes. If you'd rather generate the IDs yourself, you can use the [`Materializer`] directly.

Materialization is incremental: as long as new edits sort after all previously known operations, we can simply apply them to the current state. If we receive an operation that needs to be inserted somewhere in the middle, or an `Undo`, we have to rebuild the state from scratch.

`opset` makes no assumptions about how operations are exchanged between replicas. That's application-specific.

One downside of this approach is that we have to keep the entire history of operations around. `opset` keeps these in memory and makes no attempt at garbage collection or compaction.

## Example

Alice and Bob share a todo list. While offline, Alice checks off a task and Bob renames it. When they sync, both edits survive. Alice can even undo her checkmark without losing Bob's new title.

Implement [`Operation`] as if there were only one user. The ID of the `Add` change doubles as the task ID, so later edits can refer to the task even if its title changes.

Applying an operation can also return an arbitrary value (`Effect`). Here we return the ID of the affected task so a UI knows which row to redraw, or `None` if the task doesn't exist.

Both `edit` and `undo` return the ID of the new change and an [`Update`], which either gives us those effects or tells us to redraw the whole list. We'll ignore the `Update` here.

```rust
use opset::{Operation, Replica};
use std::collections::BTreeMap;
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
    Check(Uuid),
}

impl Operation for Edit {
    type State = BTreeMap<Uuid, Task>;
    type Effect = Option<Uuid>;

    fn apply(&self, id: Uuid, tasks: &mut Self::State) -> Self::Effect {
        match self {
            Self::Add(title) => {
                let title = title.clone();
                tasks.insert(id, Task { title, done: false });
                Some(id)
            }
            Self::Rename(id, title) => {
                tasks.get_mut(id)?.title.clone_from(title);
                Some(*id)
            }
            Self::Check(id) => {
                tasks.get_mut(id)?.done = true;
                Some(*id)
            }
        }
    }
}

fn main() -> Result<(), opset::ReplicaError> {
    let mut alice = Replica::causal_uuid_v7(BTreeMap::new());
    let mut bob = Replica::causal_uuid_v7(BTreeMap::new());
    let (milk, _) = alice.edit(Edit::Add("Buy milk".into()))?;
    bob.push(alice.changes().cloned())?;

    let (check, _) = alice.edit(Edit::Check(milk))?;
    bob.edit(Edit::Rename(milk, "Buy oat milk".into()))?;

    alice.push(bob.changes().cloned())?;
    bob.push(alice.changes().cloned())?;
    assert_eq!(alice.state(), bob.state());
    assert!(alice.state()[&milk].done);

    let (undo, _) = alice.undo(check)?;
    assert!(!alice.state()[&milk].done);
    assert_eq!(alice.state()[&milk].title, "Buy oat milk");

    alice.undo(undo)?;
    assert_eq!(alice.state(), bob.state());
    Ok(())
}
```

## Patterns

OpSets make a few common patterns easy:

- **Multiplayer editing:** As in our example, any number of people can edit the same document if we represent it as a set of operations.
- **Load and save:** Simply write the set of operations to disk in the order returned by [`Replica::changes`] (see `serde` below). To load it again, start with the same initial state and pass the operations to [`Replica::push`]. Keep in mind that changing the semantics of an operation also changes how old documents are loaded.
- **Unlimited undo:** Already built in!

## Features

- `serde` (enabled by default): [`Change`] and [`Action`] implement `Serialize` and `Deserialize` if your operation type implements the respective traits.

`opset` supports WebAssembly out of the box. Just make sure your [`Operation`] compiles to WebAssembly, too.
