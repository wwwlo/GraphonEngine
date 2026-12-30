# Planar Reflection P2 Implementation Plan

**Goal:** independent GPU culling for mirrored views; dirty capture reuse, bounded scheduling and lazy planar VRAM.

**Architecture:** keep the existing P1 stable material/slot selection. Separate resident slots, published capture generation and per-frame work. Only scheduled slots prepare and submit mirror work. The dedicated mirror GPU path must use full capture candidates and mirror visibility, not main-view visibility. Cache reuse is conditional on exact dependency validity; unknown dependencies are dirty rather than guessed static.

**Tech stack:** Rust, wgpu, WGSL, GPU indirect draws; Windows/Vulkan Debug.

## Global constraints
- Work in master after ad89782d; no commits/push until user requests. Preserve all scenes, assets and editor bookmarks. Test with isolated settings.
- Four slots including legacy global; preserve P1 compatibility, exact HDR/plane selection and independent shadows. Resident texture budget separate from capture update budget.
- `GRAPHON_PLANAR_CAPTURE_BUDGET` 1–4 (default 4), `GRAPHON_PLANAR_DIRTY_REUSE` and `GRAPHON_PLANAR_GPU_CULL` hot-switchable through existing runtime settings and environment. The two switches provide A/B routes. Never silently sample another plane or pair a current VP with an earlier texture.
- Conservative culling: unsupported/deformed/unknown bounds retain visibility. Transparent draws preserve required sort order. Mirror writes must not affect main culling.

## Acceptance
1. GPU mirror cull with independent candidate visibility and indirect submission; all-visible baseline comparison, off-main-view marker, degenerate bounds, shadow parity, mixed captures.
2. Dirty cache and budget: warm static skips work, dependency changes refresh, four slots and budget one progress without starvation, disabled/deleted/repurposed/resize/producer skip cannot expose wrong captures. Separate resident and update masks and publication generation.
3. Lazy resources: off/cold minimal dummy, shadow atlas only with a real consumer, resident memory retained on clean skip, release on disable; accounting of owned bytes not estimated driver usage. Off→on→off, resize and budget pressure.
4. Integration: profiler CSV exposes scheduled/resident/reused/deferred/invalid counts, budget and owned bytes; validate hot configuration and missing sample serialization. Compare real P1/P2 native fixture outputs and matched GPU timings. Run renderer and editor suites, update official Debug executable. Report any known unrelated failure or incomplete acceptance explicitly.
