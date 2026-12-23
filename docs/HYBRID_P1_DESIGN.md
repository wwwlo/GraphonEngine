# Hybrid Trace P1 — Engineering plan

Baseline: local master 10c255af with the completed P0.1–P0.6 changes. Frozen verified benchmark: `target/ambient-hybrid-acceptance/final/ambient-fast.exe`, SHA256 `514642D1EA5E367AF0006979287DE02BEBBA20688D20751173934541A6A9A62C`. Official previous Debug EXE/PDB saved in `target/sdf-p1-acceptance/before-install`.

## Constraints

- Hardware on RTX 4070 Ti, Vulkan, Debug only. No new worktree or branch.
- Do not modify the user's scene, metadata, saved settings or profiler CSV; use private copies. No commit/push unless requested.
- Exact terrain triangles and retained proxy spheres/OBB remain authoritative. Missing, stale, overflow or ambiguous SDF data must never be treated as free. Preserve screen trace, near SSRTGI, RGB/YCoCg output and temporal reset semantics.
- Do not claim a throughput gain without matched GPU timestamp trials. Current terrain miss ratio is ~95%; compaction is not automatically cheaper. Retained grass proxy spheres still block all potential Ambient Cube contribution on camera 1.

## Independently selectable changes

1. **Sparse/narrow-band SDF clipmap**: on/off, hot, default off. Target 3 MiB field payload (1024 8^3 bricks per level), no concurrent dense backing except submitted work. Conservative source bounds and hierarchical free-space certificates; map world-page generation to bounded atlas slots. Uncertified or unallocated regions take exact fallback. Test world-grid edges, negative coordinates, motion, teleport, local edit, slot reuse, overflow and actual physically allocated bytes against dense.
2. **SSRTGI GPU miss queue**: on/off, hot, default off. One screen classification/sample, compact actual misses on GPU and dispatch world tracing indirectly, preserving ray order in per-pixel resolve and temporal path. Budget 64 MiB with checked allocation/device limits and inline fallback before loss. Zero work for zero misses; count/args/readback only in QA. Test both representations, Ambient Cube route, invalid/overflow/capacity cases. Measure distinct classify/compact/trace/resolve plus total GPU graph.
3. **Static/dynamic geometry caching**: independently track content/address keys, preserve immutable terrain and stable proxy/material/ID data; frame-local dirty range updates and conservative rebuild if topology/layout/ordering changes. Keep exact identity and generation coherent; no stale data from aborted frame or in-flight GPU work. Validate GPU payload vs fresh build and bytes actually uploaded for motion/material/undo/geometry edits. Mesh SDF is optional; do not silently infer closed eligibility or remove existing proxies. Document any remaining limitations.

## Acceptance

- RED evidence from existing baseline, targeted unit and hardware tests, final suite.
- A/B on saved camera 1 of `test_terrain.ges` and `directional_gi_cornell.ges`, 2560×1440, divisor 4, RGB/YCoCg, 1/8 SPP; raw GI before/after temporal, depth and final output, exact oracle, queue counts and static/dynamic actual bytes. Timing at least YCoCg 8 SPP for all meaningful arms with p50/p95/p99 and whole graph. Cold/warm and movement/teleport separate.
- Compare legacy P0.6 frozen executable, new features disabled, sparse only, queue only and combined; ensure no default regressions. GPU timing is not Present FPS. Repeat representative close arms.
- Build official `target/debug/graphon_app.exe` and test startup with isolated settings, OFF and ON. Verify SHA-256 of both scenes/metas, user settings and profiler export unchanged.
