# hello_egui editor integration

Rust project: https://github.com/lucasmerlin/hello_egui. This does not use C++ Dear ImGui/Hello ImGui. Pin the two compatible published crates: `egui_animation = 0.13.0`, `egui_dnd = 0.17.0`; Cargo continues to resolve one `egui 0.36.2`. The other new lock entries are just their transitive `hello_egui_utils`, `simple-easing` and `concat-idents`. No original dependency version was changed. Do not introduce the entire meta-package.

## Notifications (animation)

Individual editor toasts now fade in over 120 ms and ease out over 800 ms, with a fully readable hold interval. Easing is supplied by egui_animation. Painting uses the same translated/fixed layout, cached galley and text bounds, rather than altering layout or rebuilding the galley during the animation. Notifications do not intercept pointer clicks. A single deadline wakes egui after the full-opacity hold, then active animation requests frames; the empty queue has no animation-driven repaint. `style.animation_time = 0` renders at full opacity until expiry (no extra editor toggle). This controls egui repaint deadlines, not the native engine's Present cadence. No full-frame FPS improvement is claimed.

Checks: 3/3 tests (all RED reproduced; actual reveal-error notification, docked/floating at 1×/2×, invariant geometry, one layout pass, click-through and no-animation path). Final test binary SHA256 `590248563DED4D7F7EBDC9B1BBDCC53A76291AB86539E34614F616DE8C217649`.

## Background Asset Browser

Folder inventory, tree, recursive search and mesh-name discovery are handled by a read-only bounded/latest-wins worker, inspired by egui_inbox/egui_suspense. The project already has a BackgroundExecutor, so we retain it rather than add another unbounded inbox. Loading/error/Retry UI and request generation protect rapid navigation and hot reload. The UI applies completed snapshots; no worker GPU import or metadata writes. Explicit Reveal keeps its synchronous one-directory/target validation fast path. GLB name discovery can still read embedded BIN in the background. See [Asset Browser viewport documentation](ASSET_BROWSER_VIEWPORT.md) for precise timings and limitations.

## Reordering

Use the drag grip in the HDR effect order, scene-global Post Materials, per-camera Post Materials, and local volume Post Materials. The global/camera/volume stage boundaries stay intact; all entry data and undo history are preserved. See [Drag & Drop sorting](HELLO_EGUI_DND.md). Existing tree and dock gestures are untouched, and MaterialPass dependency-sensitive ordering is not changed.

All 184 targeted tests passed (144 Asset Browser, 20 background, 17 post/order, 3 toast); four existing benchmark/hardware tests ignored in the Asset Browser group. Interactive guards exercise actual egui input and 100%/200% docking/floating layouts, not physical Win32 pointer interactions. A separate 2,048-file A/B measured the request-frame p95 CPU layout from 235.348 to 0.802 ms, completion p50 204.829 to 102.754 ms, 16/16 matched results. This is a headless CPU test, not a GPU or FPS result. Logs in QA archive `2026-12-26/hello-egui/`.

Broad app suite: 2,158 passed, 24 failed, 34 ignored; the Release player build test was filtered for this Debug-only work. The same 23 older failures are located in `behavior_graph`, `editor::project_window`, and indexed Sponza PNG compression. The remaining known parallel picker failure (`sg_texture_picker_click_loads_only_selected_color_and_normal_sources`) was reproduced in earlier broad runs; the isolated picker suite on this binary passed 8/8 (one hardware-only test ignored). All exact failure names are retained in `final-app-full.log`. This does not claim that the complete app suite passes. Temporary test sidecars were moved out of the working tree; tracked assets and scene data are unchanged.
