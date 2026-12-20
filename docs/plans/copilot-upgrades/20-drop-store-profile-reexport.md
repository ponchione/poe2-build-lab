# 20 Drop the `store::CharacterProfile` re-export

- Status: proposed, not started. Source references are at `64d8862`.
- Depends on: nothing.
- Files touched: `src/character/store.rs`, `src/character/live.rs`, `src/character/summary.rs`, `src/character/snapshot.rs`, `src/character/matching.rs`, this spec, `README.md` in this folder.
- Parallel with: 15, 16, 17, 18, 19.

## Goal

`CharacterProfile` has one import path inside the `character` module: `super::profile::CharacterProfile`, plus the crate-level `crate::character::CharacterProfile`. Spec 09 (`137a9bd`) moved the type to `profile.rs` and left a `pub use` in `store.rs` that keeps the old path alive. ADR-0007 says to migrate callers and delete the old path in the same change.

## Evidence

`rg -n 'store::.*CharacterProfile|store::\{[^}]*CharacterProfile' src tests` at `64d8862` finds four callers:

- `src/character/summary.rs:8`: `use super::store::{CharacterProfile, count_character_history, list_character_profiles};`
- `src/character/matching.rs:1`: `use super::store::CharacterProfile;`
- `src/character/snapshot.rs:116`: `pub character: super::store::CharacterProfile,`
- `src/character/live.rs:8`: `use super::store::{CharacterProfile, ResolvedSpecTarget, resolve_spec_target};`

`git log -S 'pub use super::profile::CharacterProfile' -- src/character/store.rs` names `137a9bd`.

## Current behavior

- `src/character/store.rs:17` has `pub use super::profile::CharacterProfile;`.
- `src/character/mod.rs:37` has `pub use profile::CharacterProfile;`, which is the public path and stays.

## Design

- Change `store.rs:17` to a private `use super::profile::CharacterProfile;`. Drop the import entirely if `store.rs` no longer names the type.
- Point the four callers at `super::profile::CharacterProfile`, keeping their other `store` imports.
- No behavior change and no new test. This is a refactor; the existing tests must pass unchanged.

## Out of scope

Any other re-export in `store.rs`, such as `pub(crate) use super::validate::is_windows_reserved_device_name` at `:19`. List any you find in the commit message instead of changing them.

## Build steps

1. Edit the five files.
2. Run `rg -n 'store::.*CharacterProfile|store::\{[^}]*CharacterProfile' src tests` and expect no matches.
3. Delete this spec and move it to "Landed" in the README, in the same commit.

## Verification

- **Test:** none. A refactor keeps the existing tests unchanged, and the compiler checks the import paths.
- **Gates:** `make check`, `make check-full`, `make promises`. No ratchet may go up.

## Done when

- [ ] The `rg` above finds nothing.
- [ ] `store.rs` has no `pub use` of `CharacterProfile`.
- [ ] Gates pass.
- [ ] This spec is deleted and the README lists it under "Landed".

## Open questions

None.
