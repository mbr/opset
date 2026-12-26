//! A [Lamport clock](https://en.wikipedia.org/wiki/Lamport_timestamp) orders
//! changes using a counter instead of wall-clock time. Each replica adds one
//! to the largest counter it has seen or issued to get the next one.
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

use rand_core::Rng;
use uuid::Uuid;

/// Reads the first 48 bits as a counter, regardless of UUID version.
///
/// For a UUIDv7 this is its Unix timestamp in milliseconds, so an existing
/// history can switch to logical time without renumbering any changes.
/// A writer that continues to use wall-clock time can still generate an ID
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
/// Pass the greatest ID observed or issued locally for this document, or
/// [`Uuid::nil()`] for an empty history. Include undos and cancelled edits.
/// After loading a history, the last entry in
/// [`Materializer::changes`](crate::Materializer::changes) has the greatest ID.
///
/// If you create several changes before inserting them, pass each new ID to
/// the next call. Use independently seeded random number generators across
/// replicas. The same counter and random bytes produce the same ID.
///
/// Returns `None` without using `rng` if the 48-bit counter is exhausted.
pub fn next_after<R: Rng + ?Sized>(previous: Uuid, rng: &mut R) -> Option<Uuid> {
    let next = next_counter(previous)?;
    let mut bytes = [0; 16];
    bytes[..6].copy_from_slice(&next.to_be_bytes()[2..]);
    rng.fill_bytes(&mut bytes[6..]);
    Some(Uuid::new_v8(bytes))
}

#[cfg(test)]
mod tests {
    use proptest::test_runner::{RngAlgorithm, TestRng};
    use uuid::{Uuid, uuid};

    use super::{counter, next_after};

    /// Supplies a known byte pattern for the random suffix.
    fn rng(byte: u8) -> TestRng {
        TestRng::from_seed(RngAlgorithm::PassThrough, &[byte; 10])
    }

    /// Concurrent writers advance the same clock independently.
    #[test]
    fn concurrent_edits() {
        let alice = next_after(Uuid::nil(), &mut rng(0)).expect("first tick");
        let bob = next_after(Uuid::nil(), &mut rng(0xff)).expect("first tick");
        assert_eq!(alice, uuid!("00000000-0001-8000-8000-000000000000"));
        assert_eq!(bob, uuid!("00000000-0001-8fff-bfff-ffffffffffff"));

        let reply = next_after(alice.max(bob), &mut rng(0)).expect("second tick");
        assert_eq!(counter(reply), 2);
        assert!(reply > alice && reply > bob);
    }

    /// A UUIDv7 timestamp carries into the next logical tick in byte order.
    #[test]
    fn follows_v7() {
        let previous = uuid!("01234567-ffff-7fff-bfff-ffffffffffff");
        let next = next_after(previous, &mut rng(0x55)).expect("counter has room");
        assert_eq!(next, uuid!("01234568-0000-8555-9555-555555555555"));
        assert!(next > previous);
    }

    /// The last tick is usable but cannot wrap back to zero.
    #[test]
    fn exhaustion() {
        let previous = uuid!("ffffffff-fffe-8000-8000-000000000000");
        let last = next_after(previous, &mut rng(0)).expect("one tick left");
        assert!(last > previous);
        let mut random = rng(0xff);
        assert_eq!(next_after(last, &mut random), None);
        assert_eq!(
            next_after(previous, &mut random),
            Some(uuid!("ffffffff-ffff-8fff-bfff-ffffffffffff"))
        );
    }
}
