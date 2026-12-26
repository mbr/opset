# opset

Implements an [OpSet](https://arxiv.org/abs/1805.04263) CRDT, including incremental state materialization and selective undo. You supply the operations and their IDs. `opset` is [sans-IO](https://www.firezone.dev/blog/sans-io): it doesn't read the clock, generate random numbers or decide how to store or exchange changes.

## Grow-only sets

[CRDTs](https://crdt.tech/) are conflict-free replicated data types. Slightly simplified, they're a way to distribute data so that it can be edited simultaneously by multiple parties and still be merged automatically in the end. That doesn't mean everybody will be happy with the result!

A [grow-only set](<https://en.wikipedia.org/wiki/Conflict-free_replicated_data_type#G-Set_(Grow-only_Set)>) is one of the simplest of these CRDTs. If Alice and Bob each start with `{A, B}` and Alice adds `X` while Bob adds `Y`, they end up with `{A, B, X}` and `{A, B, Y}`, respectively.

To merge, Alice and Bob can send each other their entire sets, take the union and both end up with `{A, B, X, Y}`. It doesn't matter in which order the elements arrive or how often. The catch is that we can never remove any of them.

## OpSets

What if, instead of storing things in our set, we store operations like `CreateThing(X)`, `UpdateThing(X)` and `DeleteThing(X)`? We can now delete `X` without removing anything from the set.

Of course, it matters in which order we apply these operations. So we give each operation a unique ID (a UUID in `opset`) and apply them in order of their IDs. If an operation creates an item, its ID can double as the ID of the item.

As long as Alice and Bob start with the same initial state and applying an operation is deterministic, they'll arrive at the same state once they've exchanged all their operations. The operations themselves don't have to commute.

We do have to define what happens if, say, Alice deletes `X` while Bob updates it and his update sorts after her deletion. One simple solution is to do nothing. If Alice later undoes the deletion, Bob's update applies again.

## Example

Alice and Bob add items to a shared shopping list while offline. After syncing, Alice undoes her addition without disturbing Bob's. We'll use small, fixed UUIDs to make the order obvious.

```rust
use opset::{Change, Materializer, Operation};
use uuid::Uuid;

#[derive(Clone, Eq, PartialEq)]
struct Add(&'static str);

impl Operation for Add {
    type State = Vec<&'static str>;
    type Effect = ();

    fn apply(&self, _: Uuid, list: &mut Self::State) {
        list.push(self.0);
    }
}

fn main() -> Result<(), opset::Collision> {
    let [milk, bread, undo] = [1, 2, 3].map(Uuid::from_u128);
    let mut alice = Materializer::default();
    let mut bob = Materializer::default();

    alice.push([Change::edit(milk, Add("Milk"))])?;
    bob.push([Change::edit(bread, Add("Bread"))])?;

    alice.push(bob.changes().cloned())?;
    bob.push(alice.changes().cloned())?;
    assert_eq!(alice.state(), bob.state());
    assert_eq!(alice.state(), &["Milk", "Bread"]);

    alice.push([Change::undo(undo, milk)])?;
    assert_eq!(alice.state(), &["Bread"]);
    Ok(())
}
```

An undo is itself a change with an ID, so we can redo by undoing the undo.

Applying all the uncancelled edits to the initial state is called _materialization_. The [`Materializer`] keeps the result around and applies new edits incrementally. An earlier insertion or an undo triggers a replay. The entire history stays in memory.

If one edit depends on another, make sure its ID sorts after the other's. See [`uuid_v7`] and [`lamport`] for two ways to do this.

## Features

- `serde` (enabled by default): [`Change`], [`Action`] and [`Materializer`] support serialization and deserialization. Saving a materializer saves the initial state and the history, not the cached result.

`opset` supports WebAssembly out of the box. Just make sure your [`Operation`] compiles to WebAssembly, too.
