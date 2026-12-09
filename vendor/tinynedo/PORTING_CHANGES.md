# Porting changes

Upstream revision: d191873e9884e951caafde9fc64914d63d9a00c0.

| Upstream path | GraphonEngine path | Modification |
|---|---|---|
| LICENSE | vendor/tinynedo/LICENSE | Unmodified copy |
| NOTICE | vendor/tinynedo/NOTICE | Unmodified copy |

The six v2/v3 FP16, FP32 and manifest files under upstream weights/ are copied unchanged to vendor/tinynedo/weights/; Git blob IDs match UPSTREAM.md. No source files have been ported in stage 1. For each later source import record upstream path, destination, pinned revision and substantive changes. Preserve original copyright and attribution notices, retain Apache-2.0 for derived code, and add a prominent modified-file notice in each changed file (including translations to Rust/WGSL). Newly authored independent GraphonEngine code remains MIT. Do not replace original attribution with an MIT-only header.

## Stage 3

| Upstream | GraphonEngine (under crates/graphon_deform/) | Modification |
|---|---|---|
| uniforms.js; shader structs in physics_grad, planar_dat, tet_grad, tiny_nedo_v2 and tiny_nedo_v3_super | src/solver/uniforms.rs; shaders/abi.wgsl | Typed Rust ABI and extracted WGSL declarations |
| engine.js; engine.d.ts; step_sequence.js | src/solver/step_params.rs; src/gpu/pipelines.rs; src/gpu/storage.rs; src/gpu/buffers.rs | Typed options, binding schemas, storage records, indirect args and checked allocation |
| uniforms.js | tests/reference/uniforms.mjs | Unmodified reference packer (extension changed) |
| engine.js | tests/reference/step.mjs | Extracted packStepUniforms fixture harness |

All are derived from the pinned revision above. The generated fixture binaries contain synthetic test data, not model weights.
## Stage 4

Original V3 binaries and manifest remain unchanged in vendor/tinynedo/weights. The new Rust loader in crates/graphon_deform/src/solver/weights.rs implements validation, SHA-256 integrity and conversion; gpu/weights.rs owns the shared device-context cache. No additional upstream code or weights are copied.

## Solver scheduler

| Upstream | GraphonEngine | Modification |
|---|---|---|
| step_sequence.js | crates/graphon_deform/src/solver/schedule.rs | Typed streamed dispatch order, fixed-tick clock, bounded iteration and catch-up settings |
| step_sequence.js; engine.js | crates/graphon_deform/src/solver/gpu_schedule.rs | Persistent prediction/update bindings, fixed-time inputs, per-tick queue submission and geometry publication |


## Numerical conformance

The original pinned conformance goldens, manifests, fingerprints, tolerances,
README, compare.mjs, scenes.mjs, pack_scenes.mjs, lib/tnpk.mjs, .gitignore and
mesh.js are copied byte-for-byte (verified Git blob SHA). A minimal local
package.json selects ES modules without dependencies. The Rust test runner
under crates/graphon_deform/src/solver/gpu_schedule/conformance.rs adapts the
upstream run_webgpu.mjs and TNPK format to GraphonEngine's production wgpu
solver. Original Apache-2.0 notices remain applicable.
