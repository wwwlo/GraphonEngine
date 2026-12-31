# Prefab P0: data integrity

Base: `master` at `c149e3f6`, with prior uncommitted Inspector changes preserved. No asset-format version bump. Implemented in shared editor/runtime paths; no project assets were migrated.

## Behavior

- **Apply:** reads and retains the exact source revision at spawn. Resolves the writable `.gesp` under the asset root, rejects unsafe/mod/stale targets, builds and validates a candidate in memory, then publishes through a same-directory staged and synced atomic replacement. Only after disk success are the cached template and patches updated. Undo/Redo restores the corresponding file bytes and instance revision; unexpected external revisions stop the operation without advancing history. The byte checks are optimistic, not an OS-level inter-process lock.
- **Serialization:** internal gameplay and script entity references, reflection anchors and deformable attachment targets are mapped back to template IDs. External references remain unchanged. Preserve opaque YAML fields and unresolved authored resources, avoid applying placement transforms into the template, correct Light/Decal child transforms. Unsupported/unconsumed or redundant patches and foreign multi-file GEI data cause a conservative refusal instead of silent loss. Live sibling propagation is P1, not part of this repair.
- **Missing templates:** preserve unresolved source records, including UID, path, transform and local patches, in single/additive scene save and Play/Stop snapshots. Show an actionable warning. Recover on reopening after restoring the source. A-Life refuses publication or eviction when source residency is incomplete. Cross-scene and future-holder ID collisions fail before adopting/spawning content.
- **Revert:** uses the same authored mesh/material population as spawn, restores tags/layer, surface bindings, related components and deformable attachments, keeps non-authored same-mesh morph state and structural Add/Remove patches. Undo/Redo restores the edited entity and deformation payload; tag edits invalidate cached gameplay lookups. A node added by an instance without a source node cannot be reverted to a nonexistent template.
- **Delete/Add:** deleting a linked entity consistently removes its owner instance, deduplicates selected owners, honors locked members and supports Undo/Redo. Strict checked spawn validates source and Add IDs/parent hierarchy before live mutations, loads dependencies from effective patched content, rejects invalid/unsupported parent chains instead of partially publishing.
- **Player:** index immutable template revisions once, apply each instance's own patches to an independent copy, collect typed effective asset dependencies and transitive closure. Resolve actual GesRef UID/path like runtime, keep path-only Shader Graph texture params path-only. Diagnostics are scoped to reachable assets; unsafe references do not escape the build root. Real packaging still performs the existing metadata backfill, while diagnostic index scans remain read-only.

## Verified targeted tests

- RED: 13/13 new regressions failed on the original implementation, before production changes (same isolated binary run, `red-tests.log`).
- GREEN2: 42/42 prefab/ID tests passed; independent GPT-6.2 Astra [high] code review found no remaining P0 blockers in that candidate.
- GREEN3: 52 passed, 0 failed, 1 ignored (42 prefab/ID, existing camera stack packaging regression, and isolated Shader Graph texture-picker tests). Actual synthetic Player file copying and `uids.map` assertions cover two differently patched instances of the same source; no new real asset writes.
- New tests beyond the original 13 RED cases cover path escape/stale bytes, opaque fields, root transforms, unsupported patches and parents, additive ID collisions and later holder reservation, A-Life fail-closed, patch-only mesh load and child Light/Decal transform.

Raw logs: `C:\Users\Lis\GraphonEngine-QA-archive\2026-12-31\prefab-p0`.

## General regression

Final app suite (`--skip crystal_import_as_prefab_repo_smoke --skip sg_texture_picker::tests`, 8 threads): 2460 pass, 3 fail, 39 ignored. The project-window visibility and NLA metadata failures both passed on serial recheck (2/2). The ten texture-picker tests were run in a disposable assets root separately: 9 pass, 1 ignored. Across distinct tests, 2471 pass, 40 ignored, one excluded (Crystal import test may write the actual project), and one previously known reproducible failure remains (`shader_graph_panel::tests::texture_param_window_does_not_grow`, foliage window [1046,1096,…]). Earlier Green2 camera-post packaging regression was fixed by restoring normal build-time metadata backfill; the targeted test passes on Green3.

## Debug and real fixture

- `cargo build -p graphon_app --bin graphon_app --bin screenshot --bin player --bin player_smoke` (existing offline Debug wrapper): exit 0, 4m35s. Installed official `target/debug/graphon_app.exe` SHA256 `F84523F35E17478859624025112AB8DDCA72B4ECD6F5147660CC767958FBD39D`. Player SHA256 `F1C3DAA7EE7E4C5516E1219240635A3B654B6C66DE17A598FB008E3DBA6F8BDF`.
- Real `prefab_smoke.ges` + `house.gesp` copied to isolated project: both expected instances materialized (2+3 meshes, 1+1 lights), the blue override and added antenna are visible. RTX 4070 Ti Vulkan driver 581.80, 1280×720. Matched depth-only A/B: zero changed pixels out of 921600. Final RGB changed 3903 pixels, MAE 0.0071 DN, p99=0 DN, maximum 31 DN; nonidentical lighting expected after fixing child Light transform. Contact sheet inspected, no missing geometry. This is a correctness smoke, not an FPS benchmark.
- `player_smoke` on the isolated same scene: 90 Play frames, luma 12..239, exit 0. Native Debug editor started and had a Win32 main window; graceful close returned exit 0. Native internal Console was not exported to stdout/stderr, so scene-level native GUI assertions were not made from those logs.
- Four protected original files (terrain scene and meta, profiler history, editor_settings.yaml) remained byte-identical to their pre-task state. No commit/push.
- Final targeted log SHA256 `CE6775DD1870378949E1E3DD9514118C6A377536078038DF96813ED3DBD63779`; full log `59CF3C4281C80EE908CDB98F0BCDA76C319B27DB1CBEFCE8C8F44541C6D898B8`; RED log `7D262B9B7E4F709FC13FC52E4927C52CE3DEE1E6A03A4009B4AEF985E8049350`.
