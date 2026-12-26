//! End-to-end checks for the ordered projection and its incremental cache.

use std::{
    cell::Cell,
    collections::{BTreeMap, HashSet},
};

use opset::{Action, Change, Collision, Materializer, Operation, Update, lamport};
use proptest::{collection::vec, prop_assert_eq, proptest};
use uuid::Uuid;

/// An order-sensitive edit with an observable effect for every invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Deserialize, serde::Serialize))]
struct Mark(u8);

impl Operation for Mark {
    type State = Vec<u8>;
    type Effect = Uuid;

    fn apply(&self, id: Uuid, state: &mut Self::State) -> Self::Effect {
        state.push(self.0);
        id
    }
}

/// Makes the relative order of fixture changes explicit within a millisecond.
fn id(n: u64) -> Uuid {
    Uuid::from_u128(0x019c_0000_0000_7000_8000_0000_0000_0000 + u128::from(n))
}

/// Creates a mark at a known position in history.
fn edit(n: u64) -> Change<Mark> {
    Change::edit(id(n), Mark(n as u8))
}

/// Creates an undo with no ordering constraint relative to its target.
fn undo<O>(n: u64, target: u64) -> Change<O> {
    Change::undo(id(n), id(target))
}

/// Forks can share a logical tick and resume after cancelled edits and undos.
#[test]
fn fork_history() -> Result<(), Collision> {
    let mut alice = Materializer::default();
    assert_eq!(alice.last_id(), None);
    alice.push([edit(1), undo(2, 1)])?;
    let previous = alice.last_id().expect("history includes undo");
    assert_eq!(previous, id(2));
    let mut bob = alice.clone();
    let left = lamport::next_after(previous, id(3)).expect("tick available");
    let right = lamport::next_after(previous, id(4)).expect("tick available");
    alice.push([Change::edit(left, Mark(3))])?;
    bob.push([Change::edit(right, Mark(4))])?;
    assert_eq!(alice.state(), &[3]);
    assert_eq!(bob.state(), &[4]);
    alice.push(bob.changes().cloned())?;
    bob.push(alice.changes().cloned())?;
    assert_eq!(alice.state(), &[3, 4]);
    assert_eq!(alice.state(), bob.state());
    alice.push([Change::undo(id(5), right)])?;
    assert!(alice.is_cancelled(right));
    assert_eq!(alice.last_id(), Some(right));
    Ok(())
}

/// Previously saved edits and undos must still decode and retain their shape.
#[cfg(feature = "serde")]
#[test]
fn saved_history() -> Result<(), serde_json::Error> {
    let saved = serde_json::json!([
        {
            "id": "019c0000-0000-7000-8000-000000000001",
            "action": {"Edit": 1}
        },
        {
            "id": "019c0000-0000-7000-8000-000000000002",
            "action": {"Undo": "019c0000-0000-7000-8000-000000000001"}
        }
    ]);
    let changes = [edit(1), undo(2, 1)];
    assert_eq!(serde_json::to_value(&changes)?, saved);
    assert_eq!(serde_json::from_value::<Vec<Change<Mark>>>(saved)?, changes);
    Ok(())
}

/// Loading a document restores the seed and pending undos without cached state.
#[cfg(feature = "serde")]
#[test]
fn saved_document() -> Result<(), Box<dyn std::error::Error>> {
    let mut original = Materializer::new(vec![9]);
    original.push([undo(4, 5), edit(2), edit(1), undo(3, 2)])?;
    let mut saved = serde_json::to_value(&original)?;
    assert_eq!(
        saved,
        serde_json::json!({
            "seed": [9],
            "changes": [edit(1), edit(2), undo::<Mark>(3, 2), undo::<Mark>(4, 5)],
        })
    );
    let mut restored: Materializer<Mark> = serde_json::from_value(saved.clone())?;
    assert!(restored.changes().eq(original.changes()));
    assert_eq!(restored.state(), &[9, 1]);
    restored.push([edit(5)])?;
    assert_eq!(restored.state(), &[9, 1]);
    restored.push([undo(6, 3)])?;
    assert_eq!(restored.state(), &[9, 1, 2]);

    saved["changes"][1] = serde_json::to_value(undo::<Mark>(1, 2))?;
    let error = serde_json::from_value::<Materializer<Mark>>(saved).expect_err("conflict");
    assert!(
        error
            .to_string()
            .contains(&Collision { id: id(1) }.to_string())
    );
    Ok(())
}

/// Edits to a single item that may not exist during replay.
#[derive(Eq, PartialEq)]
enum Edit {
    /// Creates the item with its initial title.
    Create,
    /// Changes the title only if the item exists.
    Rename,
}

impl Operation for Edit {
    type State = Option<&'static str>;
    type Effect = ();

    fn apply(&self, _: Uuid, title: &mut Self::State) {
        match self {
            Self::Create => *title = Some("Buy milk"),
            Self::Rename if title.is_some() => *title = Some("Buy oat milk"),
            Self::Rename => {}
        }
    }
}

/// Redoing creation restores the effect of a later, never-cancelled rename.
#[test]
fn undo_creation_preserves_dependent_edits() -> Result<(), Collision> {
    let mut doc = Materializer::default();
    let change = |n, op| Change::edit(id(n), op);
    doc.push([change(1, Edit::Create), change(2, Edit::Rename)])?;
    assert_eq!(doc.state(), &Some("Buy oat milk"));
    doc.push([undo(3, 1)])?;
    assert_eq!(doc.state(), &None);
    assert!(!doc.is_cancelled(id(2)));
    doc.push([undo(4, 3)])?;
    assert_eq!(doc.state(), &Some("Buy oat milk"));
    Ok(())
}

/// A pending undo must also apply to an edit arriving on the append path.
#[test]
fn undo_before_target_and_independent_redos() -> Result<(), Collision> {
    let mut doc = Materializer::new(vec![7]);
    doc.push([undo(10, 20)])?;
    assert!(doc.is_cancelled(id(20)));
    assert_eq!(doc.get(id(20)), None);
    assert_eq!(doc.push([edit(20)])?, Update::Incremental(vec![]));
    assert_eq!(doc.state(), &[7]);

    doc.push([undo(30, 20), undo(40, 10)])?;
    assert!(doc.is_cancelled(id(10)));
    assert!(doc.is_cancelled(id(20)));
    doc.push([undo(50, 30)])?;
    assert_eq!(doc.state(), &[7, 20]);
    assert_eq!(doc.get(id(20)), Some(&edit(20)));
    Ok(())
}

/// An incoming edge cannot break an undo cycle or make it propagate.
#[test]
fn cycles_are_inert() -> Result<(), Collision> {
    let mut doc = Materializer::default();
    doc.push([undo(1, 2), undo(2, 1), undo(3, 1), undo(4, 4), edit(5)])?;
    assert!(doc.is_cancelled(id(1)));
    assert!(!doc.is_cancelled(id(2)));
    assert!(!doc.is_cancelled(id(4)));
    assert_eq!(doc.state(), &[5]);
    Ok(())
}

/// Conflicts within a batch or against history must not leak other changes.
#[test]
fn collisions_reject_the_entire_batch() -> Result<(), Collision> {
    let mut doc = Materializer::default();
    doc.push([edit(1)])?;
    assert_eq!(
        doc.push([edit(2), undo(1, 2)]),
        Err(Collision { id: id(1) })
    );
    assert_eq!(
        doc.push([edit(2), edit(3), undo(3, 1)]),
        Err(Collision { id: id(3) })
    );
    let different_mark = Change {
        id: id(1),
        ..edit(2)
    };
    assert_eq!(
        doc.push([edit(2), different_mark]),
        Err(Collision { id: id(1) })
    );
    assert_eq!(
        doc.push([undo(3, 1), undo(3, 2)]),
        Err(Collision { id: id(3) })
    );
    assert_eq!(doc.state(), &[1]);
    assert!(doc.changes().eq([&edit(1)]));
    Ok(())
}

thread_local! {
    /// Per-test instrumentation independent of the cached state.
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

/// Counts reducer calls even when the previous state was discarded.
#[derive(Eq, PartialEq)]
struct Count;

impl Operation for Count {
    type State = ();
    type Effect = Uuid;

    fn apply(&self, id: Uuid, _: &mut ()) -> Uuid {
        CALLS.set(CALLS.get() + 1);
        id
    }
}

/// Unsorted appends run once in order, echoes never, late batches replay once.
#[test]
fn cache_work() -> Result<(), Collision> {
    let change = |n| Change::edit(id(n), Count);
    let mut doc = Materializer::default();
    doc.push((1..=100_000).map(|n| change(n * 2)))?;
    assert_eq!(CALLS.replace(0), 100_000);
    assert_eq!(
        doc.push([change(200_001)])?,
        Update::Incremental(vec![id(200_001)])
    );
    assert_eq!(CALLS.replace(0), 1);
    assert_eq!(
        doc.push([change(2), change(200_001)])?,
        Update::Incremental(vec![])
    );
    assert_eq!(CALLS.replace(0), 0);
    assert_eq!(
        doc.push([change(200_003), change(200_002), change(200_003)])?,
        Update::Incremental(vec![id(200_002), id(200_003)])
    );
    assert_eq!(CALLS.replace(0), 2);
    assert_eq!(
        doc.push([change(200_004), change(7), change(1)])?,
        Update::Rebuilt
    );
    assert_eq!(CALLS.replace(0), doc.changes().len());
    Ok(())
}

/// Computes the reference result by repeatedly removing a single leaf undo.
/// Unlike the library this uses no incoming-edge counts or queue.
fn reference(history: &BTreeMap<Uuid, Change<Mark>>) -> (Vec<u8>, HashSet<Uuid>) {
    let mut undos = BTreeMap::new();
    for (&id, change) in history {
        if let Action::Undo(target) = change.action {
            undos.insert(id, target);
        }
    }
    let mut cancelled = HashSet::new();
    while let Some((&leaf, &target)) = undos
        .iter()
        .find(|(id, _)| !undos.values().any(|t| t == *id))
    {
        undos.remove(&leaf);
        if !cancelled.contains(&leaf) {
            cancelled.insert(target);
        }
    }
    let mut marks = Vec::new();
    for (&id, change) in history {
        if let Action::Edit(Mark(value)) = change.action
            && !cancelled.contains(&id)
        {
            marks.push(value);
        }
    }
    (marks, cancelled)
}

proptest! {
    /// Partition, reorder and duplicate records, then recover in reverse order.
    #[test]
    fn every_batch_matches_the_reference(
        records in vec((0_u64..40, 0..8_usize, 0..8_usize), 1..=32),
    ) {
        let mut batches = vec![Vec::new(); 8];
        for (index, (target, first, echo)) in records.into_iter().enumerate() {
            let n = index as u64;
            let change = if target < 24 { undo(n, target) } else { edit(n) };
            batches[first].push(change.clone());
            batches[echo].push(change);
        }
        let mut doc = Materializer::default();
        let mut history = BTreeMap::new();
        for batch in batches {
            history.extend(batch.iter().cloned().map(|change| (change.id, change)));
            doc.push(batch).expect("consistent records");
            let (marks, cancelled) = reference(&history);
            prop_assert_eq!(doc.state(), &marks);
            prop_assert_eq!(doc.changes().collect::<Vec<_>>(), history.values().collect::<Vec<_>>());
            for id in (0..32).map(id) {
                prop_assert_eq!(doc.is_cancelled(id), cancelled.contains(&id));
            }
        }
        let mut recovered = Materializer::default();
        recovered.push(doc.changes().rev().cloned()).expect("consistent records");
        prop_assert_eq!(recovered.state(), doc.state());
        recovered.rebuild();
        prop_assert_eq!(recovered.state(), doc.state());
    }
}
