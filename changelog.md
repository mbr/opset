# Changelog

## [3.0.0] - 2026-12-26

### Changed

- `opset` is sans-IO. Pass your own IDs to `Change::edit(id, operation)` and `Change::undo(id, target)`. Existing serialized changes are unchanged.
- `lamport::next_after` now takes a random UUID instead of an RNG.

### Removed

- `Replica` and `ReplicaError`. Use `Materializer::push` for local and remote changes alike.

### Added

- `Materializer::last_id` and `uuid_v7::next_after` for causal ordering.
- `serde` support for `Materializer`. Loading replays the saved history from the initial state.

## [2.0.0] - 2026-12-26

### Added

- `Replica` for local edits and undos with automatic ID generation.
- Causal ordering with UUIDv7s or a Lamport clock encoded in UUIDv8s.

## [1.0.1] - 2026-12-26

### Changed

- Documented built-in WebAssembly support in the README. No code changes.

## [1.0.0] - 2026-12-26

Initial release.

[3.0.0]: https://crates.io/crates/opset/3.0.0
[2.0.0]: https://github.com/mbr/opset/compare/3b9aed7...7e009ab
[1.0.1]: https://github.com/mbr/opset/compare/60fb6be...3b9aed7
[1.0.0]: https://github.com/mbr/opset/tree/60fb6be
