# Dynamic Game UI — Stage 8: Production Readiness

This checklist covers the typed ViewModel, two-way binding, observable collections,
ListView/GridView, item templates, and virtualized presentation in GraphonEngine.

## Run the focused suite

From the repository root, with the feature branch checked out:

```sh
cargo test -p graphon_ui
cargo test -p graphon_app ui
```

The second command filters tests by name; it is **not** a substitute for the
complete application test suite. For pre-release validation also run:

```sh
cargo test --workspace
cargo clippy -p graphon_ui --all-targets -- -D warnings
```

## Invariants and regressions

| Area | Expected production behavior |
| --- | --- |
| Typed ViewModel | Schema rejects unsupported version, mismatched type and non-finite numeric defaults |
| Two-way binding | UI changes propagate to the correct owner/property without echo loops or stale subscriptions |
| Observable collections | Insert/move/remove/update preserve stable ItemIds; invalid commands do not change state or revision |
| Atomic updates | A failed multi-command transaction rolls back every command |
| Journal retention | Stale subscriber receiving `None` from `changes_since` performs a full resync, never silently skips changes |
| ListView/GridView | Empty collection, partial final row and selection after reorder remain well-defined |
| Virtualization | Scrollbar extent represents the full collection, while realized widget count is bounded by viewport and overscan |
| Invalid geometry | NaN/infinite scrolling, spacing, padding and cell sizes must never materialize arbitrary items |
| Editor authoring | Template/source changes survive .gui save and reload; preview edits do not mutate authored data |

Automated regressions are in `crates/graphon_ui/src/observable.rs`,
`crates/graphon_ui/src/virtual_list.rs` and the existing runtime/editor test modules.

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
   Confirm no dangling callbacks and no old selection state leaks to a new owner.

## Failure handling

- Invalid ViewModel data and collection mutations return errors; callers
  should log the owner, property, command and validation error.
- A missed collection journal revision means *full resynchronization*, not
  continued incremental replay.
- Empty and invalid viewports realize no item cells. Input and rendering
  must not depend on NaN-to-integer casts.
- Item templates are assets: a missing/invalid path should produce an
  editor-visible error and leave the document editable rather than crash.

## Release gate

Stage 8 can be considered validated only after focused tests pass on the
target checkout, the workspace regression suite is reviewed, editor and Play
manual scenarios pass, and long-list profiling shows bounded active widgets.
This document lists the gate; it does not claim that manual profiling or
end-to-end UI acceptance has already been completed.
