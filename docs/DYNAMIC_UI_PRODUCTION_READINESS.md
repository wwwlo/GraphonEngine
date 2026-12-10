# Dynamic Game UI — Stage 8: Production Readiness

This checklist covers the typed ViewModel, two-way binding, observable collections,
ListView/GridView, item templates, and virtualized presentation in GraphonEngine.

## Run the focused suite

From the repository root, with the feature branch checked out:

```sh
cargo fmt -p graphon_ui -p graphon_app -- --check
cargo test --locked -p graphon_ui --lib
cargo test --locked -p graphon_app --lib ui_panel::
cargo check --locked -p graphon_app
```

The formatting gate is intentionally scoped to the two UI packages so unrelated
subsystems cannot block this stage. The application command targets the UI
editor/authoring suite. For a release candidate, also run the complete workspace
suite; clippy is an additional gate on machines where the configured Rust
toolchain provides it:

```sh
cargo test --locked --workspace
cargo clippy --locked -p graphon_ui --all-targets -- -D warnings
```

## Invariants and regressions

| Area | Expected production behavior |
| --- | --- |
| Typed ViewModel | Schema rejects unsupported version, mismatched type and non-finite numeric defaults |
| Two-way binding | UI changes propagate to the correct owner/property without echo loops or stale subscriptions |
| Owner lifecycle | Recreating an owner advances its ViewModel generation; stale subscriptions and cached bindings cannot attach to the replacement instance |
| Deferred mutations | Destroying an owner purges its queued collection batches before an entity id can be reused |
| Observable collections | Insert/move/remove/update preserve stable ItemIds; invalid commands do not change state or revision |
| Atomic updates | A failed multi-command transaction rolls back every command |
| Journal retention | Stale subscriber receiving `None` from `changes_since` performs a full resync, never silently skips changes |
| ListView/GridView | Empty collection, partial final row and selection after reorder remain well-defined |
| Virtualization | Scrollbar extent represents the full collection, while realized widget count is bounded by viewport and overscan |
| Invalid geometry | NaN/infinite/overflowing extents and non-positive cell geometry fail closed; they never poison ScrollView limits or materialize arbitrary items |
| Editor authoring | Template/source changes round-trip, authoring history is independent of .gui Undo, and preview edits do not mutate authored data |

Automated regressions are in `crates/graphon_ui/src/observable.rs`,
`view_model.rs`, `binding.rs`, `virtual_list.rs`, `item_template.rs`,
`tests.rs`, and the UI editor tests in
`crates/graphon_app/src/ui_panel/collection_authoring.rs`. Coverage includes
journal eviction/full resync, owner recreation, bounded 10k-item virtualization,
2D GridView recycling, selection identity, authoring round-trips, unsaved
template preview, and narrow/wide authoring layout guards.

## Automated validation status

Validated on the Stage 8 branch:

- `cargo fmt -p graphon_ui -p graphon_app -- --check` — passed.
- `cargo test --locked -p graphon_ui --lib` — 167 passed, 0 failed.
- `cargo check --locked -p graphon_app` — passed.
- `cargo test --locked -p graphon_app --lib ui_panel::` — 45 passed, 0 failed.

The first UI editor run exposed a docked-palette regression after adding
ListView/GridView entries; the primary `Containers`/`Controls` groups are now
reachable through compact palette filters and the regression test passes.
Manual Play-mode acceptance and 10k+ item profiling remain release-candidate
activities and are intentionally not reported as completed here.

## Manual acceptance scenarios

1. Bind an inventory ListView to a typed `list` property, using a stable
   `key_field`. Create, delete, update and reorder entries during Play.
   Ensure selection tracks item identity rather than its old index.
2. Repeat with a GridView containing enough rows *and columns* to require
   two-dimensional virtualization; scroll both axes, including the final row.
3. Exercise keyboard/gamepad navigation and selection while items are
   added/removed. Check focus handling when selected data disappears.
4. Save the document containing item templates, reopen it in UI Editor,
   and verify template paths, item source, styles and binding configuration.
5. Profile a screen with 10,000+ items at identical viewport dimensions and
   overscan. Record `UiRuntime::virtualization_stats(host)` for active and
   free widgets while scrolling; the active pool must not grow with total count.
6. Destroy/recreate the owning canvas during Play, then rebind ViewModels.
   Confirm no dangling callbacks, deferred mutations or old selection state leak
   to the new owner. The generation isolation itself is covered automatically.

## Failure handling

- Invalid ViewModel data and collection mutations return errors; callers
  should log the owner, property, command and validation error.
- A missed collection journal revision means *full resynchronization*, not
  continued incremental replay.
- Empty and invalid viewports realize no item cells. Invalid or overflowing
  collection extents collapse to a zero runtime extent instead of propagating
  NaN/Inf into ScrollView limits.
- Item templates are assets: a missing/invalid path should produce an
  editor-visible error and leave the document editable rather than crash.

## Release gate

Stage 8 can be considered validated only after focused tests pass on the
target checkout, the workspace regression suite is reviewed, editor and Play
manual scenarios pass, and long-list profiling shows bounded active widgets.
This document lists the gate; it does not claim that manual profiling or
end-to-end UI acceptance has already been completed.
