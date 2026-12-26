//! Orders [UUIDv7s](https://www.rfc-editor.org/rfc/rfc9562.html#section-5.7)
//! by wall-clock time while respecting dependencies.
//!
//! If Bob's clock is a minute slow, his rename might sort before the edit
//! that created the item. Even synchronized clocks can disagree about two
//! changes in the same millisecond. Use [`next_after`] to keep the rename
//! after the creation, or [`crate::lamport`] if timestamps don't matter.

use uuid::{Uuid, Variant};

use crate::lamport;

/// Keeps a fresh UUIDv7 if it sorts after `previous`. Otherwise, moves it
/// one millisecond past the timestamp in `previous`.
///
/// Supply a fresh `candidate` for each change, e.g. `Uuid::now_v7()` with
/// the `uuid` crate's `v7` feature. The 74 bits outside the time,
/// version and variant fields must distinguish concurrent writers. The
/// original timestamp does not contribute to uniqueness once replaced.
///
/// Pass the greatest ID the change depends on, or [`Uuid::nil()`] for an
/// empty history. The first 48 bits are treated as milliseconds regardless
/// of UUID version. A fast clock can push other writers into the future:
/// until the local clock catches up, each correction adds one millisecond.
///
/// Returns `None` for a non-UUIDv7 candidate or if the timestamp would wrap.
///
/// ```
/// use opset::uuid_v7;
/// use uuid::uuid;
///
/// let previous = uuid!("019c0000-0005-7000-8000-000000000001");
/// let candidate = uuid!("019c0000-0000-71ab-8c12-3456789abcde");
/// let id = uuid_v7::next_after(previous, candidate).expect("valid timestamp");
/// assert_eq!(id, uuid!("019c0000-0006-71ab-8c12-3456789abcde"));
/// ```
pub fn next_after(previous: Uuid, candidate: Uuid) -> Option<Uuid> {
    if candidate.get_version_num() != 7 || candidate.get_variant() != Variant::RFC4122 {
        return None;
    }
    if candidate > previous {
        return Some(candidate);
    }
    let next = lamport::next_counter(previous)?;
    let mut bytes = candidate.into_bytes();
    bytes[..6].copy_from_slice(&next.to_be_bytes()[2..]);
    Some(Uuid::from_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use uuid::{Uuid, uuid};

    use super::next_after;

    /// Compare the full UUID before advancing the millisecond.
    #[test]
    fn same_millisecond() {
        let a = uuid!("019c0000-0000-7000-8000-000000000001");
        let b = uuid!("019c0000-0000-7000-8000-000000000002");
        assert_eq!(next_after(Uuid::nil(), a), Some(a));
        assert_eq!(next_after(a, b), Some(b));
        assert_eq!(
            next_after(b, a),
            Some(uuid!("019c0000-0001-7000-8000-000000000001"))
        );
        assert_eq!(
            next_after(b, b),
            Some(uuid!("019c0000-0001-7000-8000-000000000002"))
        );
    }

    /// Invalid inputs and timestamp overflow cannot produce an earlier ID.
    #[test]
    fn invalid_or_exhausted() {
        let last = uuid!("ffffffff-ffff-7fff-bfff-ffffffffffff");
        let other = uuid!("ffffffff-ffff-8fff-bfff-ffffffffffff");
        let invalid = uuid!("ffffffff-ffff-7fff-ffff-ffffffffffff");
        assert_eq!(next_after(other, last), None);
        assert_eq!(next_after(Uuid::nil(), other), None);
        assert_eq!(next_after(Uuid::nil(), invalid), None);
    }
}
