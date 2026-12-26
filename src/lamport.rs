//! A [Lamport clock](https://en.wikipedia.org/wiki/Lamport_timestamp) orders
//! changes using a counter instead of wall-clock time. Each writer adds one
//! to the largest counter it has seen to get the next one.
//!
//! We use [UUIDv8](https://www.rfc-editor.org/rfc/rfc9562.html#section-5.8)
//! to store the 48-bit counter and 74 random bits that break ties between
//! concurrent changes.
//!
//! ```text
//! +-----------------+---------+---------+---------+---------+
//! | Lamport counter | Version | Random  | Variant | Random  |
//! |     48 bits     |  1000   | 12 bits |   10    | 62 bits |
//! +-----------------+---------+---------+---------+---------+
//! ```

use uuid::Uuid;

/// Reads the first 48 bits as a counter, regardless of UUID version.
///
/// For a UUIDv7 this is its Unix timestamp in milliseconds, so an existing
/// history can switch to logical time without renumbering any changes.
/// A writer that continues to use ordinary UUIDv7s can still generate an ID
/// that sorts before a change it has seen.
pub const fn counter(id: Uuid) -> u64 {
    (id.as_u128() >> 80) as u64
}

/// Advances the shared 48-bit prefix without wrapping it back to zero.
pub(super) fn next_counter(previous: Uuid) -> Option<u64> {
    let next = counter(previous) + 1;
    (next < 1 << 48).then_some(next)
}

/// Generates a UUIDv8 one logical tick after `previous`.
///
/// Pass the greatest ID the change depends on, or [`Uuid::nil()`] to start
/// at tick one. Supply a fresh random UUID per change, e.g. `Uuid::new_v4()`
/// with the `uuid` crate's `v4` feature. Only the 74 random bits shown above
/// survive. Reusing them at the same tick produces the same ID.
///
/// Independent edits can share a predecessor. For sequential edits, pass
/// each new ID to the next call or insert it before reading
/// [`Materializer::last_id`](crate::Materializer::last_id) again.
///
/// Returns `None` if the 48-bit counter is exhausted.
///
/// ```
/// use opset::lamport;
/// use uuid::{Uuid, uuid};
///
/// let random = uuid!("741994a3-d73c-42ad-a8e3-ab156427568f");
/// let id = lamport::next_after(Uuid::nil(), random).expect("first tick");
/// assert_eq!(id, uuid!("00000000-0001-82ad-a8e3-ab156427568f"));
/// ```
pub fn next_after(previous: Uuid, random: Uuid) -> Option<Uuid> {
    let next = next_counter(previous)?;
    let mut bytes = random.into_bytes();
    bytes[..6].copy_from_slice(&next.to_be_bytes()[2..]);
    Some(Uuid::new_v8(bytes))
}

#[cfg(test)]
mod tests {
    use uuid::{Uuid, uuid};

    use super::{counter, next_after};

    /// Concurrent writers advance the same clock independently.
    #[test]
    fn concurrent_edits() {
        let a = uuid!("12345678-9abc-4000-8000-000000000000");
        let b = uuid!("12345678-9abc-4fff-bfff-ffffffffffff");
        let alice = next_after(Uuid::nil(), a).expect("first tick");
        let bob = next_after(Uuid::nil(), b).expect("first tick");
        assert_eq!(alice, uuid!("00000000-0001-8000-8000-000000000000"));
        assert_eq!(bob, uuid!("00000000-0001-8fff-bfff-ffffffffffff"));

        let reply = next_after(alice.max(bob), a).expect("second tick");
        assert_eq!(counter(reply), 2);
        assert!(reply > alice && reply > bob);
    }

    /// A UUIDv7 timestamp carries into the next logical tick in byte order.
    #[test]
    fn follows_v7() {
        let previous = uuid!("01234567-ffff-7fff-bfff-ffffffffffff");
        let random = uuid!("55555555-5555-4555-9555-555555555555");
        let next = next_after(previous, random).expect("counter has room");
        assert_eq!(next, uuid!("01234568-0000-8555-9555-555555555555"));
    }

    /// The last tick is usable but cannot wrap back to zero.
    #[test]
    fn exhaustion() {
        let previous = uuid!("ffffffff-fffe-8000-8000-000000000000");
        let last = next_after(previous, Uuid::nil()).expect("one tick left");
        assert!(last > previous);
        assert_eq!(next_after(last, Uuid::max()), None);
    }
}
