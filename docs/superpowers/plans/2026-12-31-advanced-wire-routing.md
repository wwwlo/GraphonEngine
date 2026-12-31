# Advanced shared wire routing implementation plan

**Goal:** Add Organic obstacle-routing, real shared Bus/channel paths, type-specific widths/colors, and configurable arrowheads to the existing five graph displays. This is presentation only; no authored connections or runtime graph code change.

**Architecture:** Keep `WireRoutingStyle` as the single persisted route choice and add independent `wire_typed` and `wire_arrows` prefs. Both flags default on; old route names/default retain their behavior. The vendored egui-snarl renderer owns one geometry for draw/pick/preview; reusable routing helpers are consumed by custom canvases. Use bounded deterministic obstacle avoidance, safe individual fallback for impossible routes, and shared trunks for semantically compatible fan-out, never merge graph IDs or semantic edges. Preserve explicit feedback/directed arrows where meaningful. Avoid changes in asset formats, shader generation and gameplay semantics.

## Tasks
- [x] Organic: visibility-safe smooth route, endpoints, reverse and blockers, bounded work, same paint/hit/preview, fallback when impossible. `vendor/egui-snarl/src/ui/wire.rs`, `wire/routed.rs`, organic module and tests.
- [x] Bus: deterministic output fan-out batches with true shared trunk, selectable branches, stable trunk tie, fallback for unsafe groups; arrows on routed tangent and typed stroke width/hover semantics. `vendor/egui-snarl/src/ui.rs`, bus module and tests.
- [x] Per-pin semantic metadata: real SG/BG types, colors, thickness (including Exec and neutral Reroute); tests. `vendor/egui-snarl/src/ui/pin.rs`, viewer pin helpers.
- [x] Preferences: five routing modes and independent toggles on existing settings row, hot across Shader/Behavior, save/reload/migration and Prefab Mode, layout guard. `editor_settings`, `theme`, `session`, settings window, focused UI tests.
- [x] Custom canvases: Render Graph, Animation Machine, A-Life use actual routes, batch compatible same-source links; retain directed/self/feedback semantics, type-resource widths, zoom, exact hit. `render_graph_panel`, `directed_graph_wire`, `machine_editor`, `simulation_global_graph`.
- [x] Independent source review, vendor & app tests, isolated profiles, check protected assets and official Debug in target/debug. No commit/push without request.
