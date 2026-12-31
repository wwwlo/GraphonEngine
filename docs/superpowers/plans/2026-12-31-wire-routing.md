# Shared node wire routing implementation plan

**Goal:** Electronic Nodes-style Spline, Manhattan (90°) and Subway (45°) across graph editors, changed live and saved as an editor preference. Keep legacy Spline as default; graph files, shader compilation, and runtime graph semantics are not changed.

**Architecture:** Extend the pinned vendored egui-snarl routing backend for rounded Subway. Share the routed polyline with custom visual graph panels. Derive wire picking and drag preview from the same route as rendering. Store one `WireRoutingStyle` in `UiPrefs` and `EditorSession` and expose the selection in editor settings.

**Work scopes:**
- [ ] Vendor: Subway geometry, rounded corners, exact endpoints, reverse routes, scale, shared hit/preview, tests.
- [ ] Editor preferences + Shader/Behavior graphs: hot application, custom pins inherit style, Reroute follows hovered visible wire, migration and save/reload UI tests.
- [ ] Render Graph: use the same style, preserve dashed feedback and selected-chain highlights; correctly transform connector positions at variable zoom.
- [ ] Animation Machine and A-Life topology: maintain directional arrowheads and state-machine selection based on routed segments; no change to geographic map edges.
- [ ] Review and test: actual route geometry and pick, zoom and reverse cases, settings clicks/visibility, old graph data parity. Build official Debug executable; preserve real user settings and scenes. No automatic commit/push.

**Out of scope:** obstacle avoidance, wire bundling, arbitrary custom thickness, creating manual routing points at new locations. Existing Reroute interaction remains supported.
