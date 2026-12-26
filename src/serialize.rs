//! Saves the inputs to replay, never the derived state.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

use crate::{Change, Materializer, Operation};

/// Borrows the seed and history on write and owns them on read.
#[derive(Deserialize, Serialize)]
struct Document<S, C> {
    /// Initial state, before any changes.
    seed: S,
    /// Immutable changes, including undos and cancelled edits.
    changes: C,
}

/// Streams the history in UUID order without copying the changes.
struct Changes<'a, O: Operation>(&'a Materializer<O>);

impl<O: Operation + Serialize> Serialize for Changes<'_, O> {
    /// Omits the map keys since each change already contains its ID.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.changes())
    }
}

impl<O: Operation + Serialize> Serialize for Materializer<O>
where
    O::State: Serialize,
{
    /// Saves the seed and the complete history.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Document {
            seed: &self.seed,
            changes: Changes(self),
        }
        .serialize(serializer)
    }
}

impl<'de, O: Deserialize<'de> + Operation> Deserialize<'de> for Materializer<O>
where
    O::State: Deserialize<'de>,
{
    /// Validates IDs and reconstructs the projection in a single batch.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let document = Document::<O::State, Vec<Change<O>>>::deserialize(deserializer)?;
        let mut materializer = Self::new(document.seed);
        materializer
            .push(document.changes)
            .map_err(D::Error::custom)?;
        Ok(materializer)
    }
}
