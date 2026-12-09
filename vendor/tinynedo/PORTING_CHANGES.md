# Porting changes

Upstream revision: d191873e9884e951caafde9fc64914d63d9a00c0.

| Upstream path | GraphonEngine path | Modification |
|---|---|---|
| LICENSE | vendor/tinynedo/LICENSE | Unmodified copy |
| NOTICE | vendor/tinynedo/NOTICE | Unmodified copy |

The six v2/v3 FP16, FP32 and manifest files under upstream weights/ are copied unchanged to vendor/tinynedo/weights/; Git blob IDs match UPSTREAM.md. No source files have been ported in stage 1. For each later source import record upstream path, destination, pinned revision and substantive changes. Preserve original copyright and attribution notices, retain Apache-2.0 for derived code, and add a prominent modified-file notice in each changed file (including translations to Rust/WGSL). Newly authored independent GraphonEngine code remains MIT. Do not replace original attribution with an MIT-only header.
