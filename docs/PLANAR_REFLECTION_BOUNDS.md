# Reflection Plane: local finite receiver bounds

## Authoring
- Select a scene Reflection Plane and enable the inspector option for bounded area. New planes created in the editor default to enabled finite bounds. Old scene/prefab records without `bounded` deserialize as false; global planar capture is still unbounded.
- The full rectangle is 1 x 1 in node-local XZ; at scale X=4 and Z=2, with no parent scaling, it covers 4 x 2 metres. Translate or rotate the transform in the normal inspector / gizmo. Local +Y is the normal. The selected bounded node has an editor-only outline. Parent affine transforms, including nonuniform scales and shear, are respected.
- A bound Surface or Glass graph's Planar Reflection color and weight both become zero outside the rectangle. It is a hard XZ receiver mask, not a crop of the reflected scene, a finite thickness test, or a change to the material assignment. No recursive mirrors. The separate capture resolution scale stays 0.25-1.0.

## Implementation
- Validated inverse world transform supplies two affine rows to the shader. Degenerate or invalid matrices disable explicit capture. The uniform preserves the original 384-byte prefix of four 96-byte records; 128 bytes of receiver rows follow. The live and neutral uniforms together add 256 nominal owned bytes; P2 off-state storage becomes 2372 bytes nominal, not process VRAM.
- Receiver masks are up-to-date independently of cached capture VP/textures. A pure snapshot mask edit doesn't need a new capture; editor scene edits may also bump scene revision, conservatively causing refresh. Invalid/missing bindings remain zero. Shader Graph importer upgrades exact old P1/P2 exports; no Custom WGSL in authored graphs.

## Validation — RTX 4070 Ti / Vulkan 581.80
- Renderer: 1301 passed, 0 failed, 185 ignored. 15 actual Planar GPU tests and one Water P0 GPU test passed. Independent Surface and Glass results and raw color-only output checked.
- Native RED P2: 46642 of 46642 exterior witnesses incorrectly showed the reflection. Native GREEN: four cases (narrow/wide/tall/sheared) 42194 inside + 153821 outside, no wrong mirror/fallback classification among 196015 witnesses. Six paired raw captures and the independent right mirror remained exact. With default spatial AA, 10 interior RGB8 values differed by 3-7 DN at a high-contrast silhouette; matched no-AA reruns had zero differences beyond the 2-DN tolerance. Unbounded legacy and explicitly disabled bounds are exact.
- test_terrain camera 2: final and raw reflection both identical to P2, 0/921600 changed pixels each. The 41 protected files and 15 camera bookmarks remained unchanged throughout native QA. 8 focused editor tests pass (serde old/new, hierarchy, prefab, duplicate/undo, visibility and outline clipping).
- Official Debug build and screenshot tool built successfully. No frame-time performance claim. Raw evidence in the planar-bounds QA archive (NATIVE_ACCEPTANCE.md, renderer and app-tests logs).

Full app suite: 2422 passed, 40 ignored, one known pre-existing foliage texture parameter window growth failure (same exact width sequence as P2). No new failure; all focused tests pass. Debug graphon_app SHA256 2543E54028DF23E6B8732E6E473C7DEFC66A0664DC082EB705207D0BC4C7E458; screenshot SHA256 05B2D0281FDE6B5AE5CB5D9B2DC6B60B8D55E7EF10037F32350C709EA7AFECE4.
