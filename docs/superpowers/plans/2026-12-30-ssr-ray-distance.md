# SSR geometric ray range — implementation plan

Base: master 3193fd20. No worktree, commit or push.

## Design
SSR already caps the Hi-Z march at 64 world units and the quadratic fallback at 40.96, while world-geometry fallback traces out to 1e30. Introduce a hot runtime distance in metres (`GRAPHON_SSR_RAY_DISTANCE`, 0..10000, 0 retains old behavior). For positive values, the screen trace uses the smaller of its existing horizon and the new range. Geometry fallback uses an actual bounded traversal for both triangle RT and Proxy BVH. Exceeding range is a miss, preserving reflection-probe/IBL fallback, BRDF and AO; not a hard black reflection. Do not alter unrelated GI, shadow, path tracing, refraction or planar capture. Invalidate SSR history whenever effective range changes. Avoid shared frame ABI changes beyond a proven spare field or dedicated binding.

## Steps
1. Runtime catalog and editor controls: typed hot setting, persistence, limits, labels, UI tests; no edits to real preferences.
2. Renderer: tighten the trace interval/endpoint/refinement, bounded traversal and history invalidation, default behavior exact. Test near/far screen and geometry routes, fallback, old and new equivalent captures.
3. Independent QA: isolated native A/B at 1440p, performance p50/p95/p99 and pixel comparison; protect scene and settings. Build official Debug and report only measured performance, no universal claim; no push.
