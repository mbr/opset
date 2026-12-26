//! Local authoring against remote and restored histories.

use opset::{Action, Change, Operation, Replica, ReplicaError, Update, lamport};
use proptest::test_runner::{RngAlgorithm, TestRng};
use uuid::{Uuid, uuid};

/// A non-cloneable edit that exposes replay order and returns its own ID.
#[derive(Eq, PartialEq)]
struct Append(u8);

impl Operation for Append {
    type State = Vec<u8>;
    type Effect = Uuid;

    fn apply(&self, id: Uuid, state: &mut Self::State) -> Self::Effect {
        state.push(self.0);
        id
    }
}

/// Simulates an edit from a writer whose clock is far ahead.
fn future() -> Change<Append> {
    Change {
        id: uuid!("ffff0000-0000-7fff-bfff-ffffffffffff"),
        action: Action::Edit(Append(1)),
    }
}

/// Ordinary UUIDv7s can cause a replay; causal UUIDv7s append instead.
#[test]
fn clock_skew() -> Result<(), ReplicaError> {
    let mut plain = Replica::uuid_v7(Vec::new());
    plain.push([future()])?;
    let (early, update) = plain.edit(Append(2))?;
    assert!(early < future().id);
    assert_eq!(early.get_version_num(), 7);
    assert_eq!(update, Update::Rebuilt);
    assert_eq!(plain.state(), &[2, 1]);

    let mut causal = Replica::causal_uuid_v7(Vec::new());
    causal.push([future()])?;
    let (late, update) = causal.edit(Append(2))?;
    assert!(late > future().id);
    assert_eq!(late.get_version_num(), 7);
    assert_eq!(update, Update::Incremental(vec![late]));
    assert_eq!(causal.state(), &[1, 2]);
    let (undo, _) = causal.undo(late)?;
    assert!(undo > late);
    assert_eq!(causal.state(), &[1]);
    Ok(())
}

/// Loading mixed history accounts for cancelled changes and undo records.
#[test]
fn resume_logical_time() -> Result<(), ReplicaError> {
    let mut doc = Replica::lamport(Vec::new(), TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let cancel = Change {
        id: uuid!("00000000-0001-8000-8000-000000000000"),
        action: Action::Undo(future().id),
    };
    doc.push([future(), cancel])?;
    assert!(doc.state().is_empty());
    let (edit, update) = doc.edit(Append(2))?;
    assert_eq!(edit.get_version_num(), 8);
    assert_eq!(lamport::counter(edit), lamport::counter(future().id) + 1);
    assert_eq!(update, Update::Incremental(vec![edit]));
    assert!(matches!(
        doc.get(edit).map(|c| &c.action),
        Some(Action::Edit(Append(2)))
    ));

    let (undo, update) = doc.undo(edit)?;
    assert_eq!(update, Update::Rebuilt);
    assert!(doc.materializer().is_cancelled(edit));
    let (redo, _) = doc.undo(undo)?;
    assert!(edit < undo && undo < redo);
    assert_eq!(doc.state(), &[2]);
    assert_eq!(doc.changes().len(), 5);
    Ok(())
}

/// Neither causal clock can wrap or partially insert a change on exhaustion.
#[test]
fn exhausted_clocks() -> Result<(), ReplicaError> {
    let mut causal = Replica::causal_uuid_v7(Vec::new());
    let mut logical =
        Replica::lamport(Vec::new(), TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let last = || Change {
        id: uuid!("ffffffff-ffff-7fff-bfff-ffffffffffff"),
        action: Action::Edit(Append(1)),
    };
    causal.push([last()])?;
    logical.push([last()])?;
    assert_eq!(causal.edit(Append(2)), Err(ReplicaError::ClockExhausted));
    assert_eq!(logical.undo(last().id), Err(ReplicaError::ClockExhausted));
    assert_eq!(causal.changes().len(), 1);
    assert_eq!(logical.changes().len(), 1);
    assert_eq!(causal.state(), &[1]);
    assert_eq!(logical.state(), &[1]);
    Ok(())
}
