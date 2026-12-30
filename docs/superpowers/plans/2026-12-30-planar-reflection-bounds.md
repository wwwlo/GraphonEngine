# Finite Reflection Plane — implementation plan

Base: master 25514829. No worktree/commit/push until requested.

## Design
Explicit scene planes may use a finite unit rectangle in local XZ ([-0.5,+0.5] in each axis). The full physical width/height follows the node transform, including parent nonuniform scale and shear; local +Y is the normal. Receiver projection is tested in XZ, without clipping Y, so surface displacement remains valid. The rectangle gates sampling, not the reflected objects in the capture. Existing scene nodes without a bounded field and global Planar Reflection remain unbounded; newly created scene planes default to bounded. The inspector exposes a toggle. World-to-local is derived from the validated world transform; invalid transform disables the plane.

## Tasks
1. Renderer: optional bounds on PlanarSnapshot; carry world-to-local through slots, capture publication and dirty validity; WGSL Surface/Glass mask both color and weight; ensure shader importer remains compatible; CPU and hardware tests for rotated/nonuniform, outside/inside, multi-plane, invalid transforms and deferred capture.
2. Scene/editor: persisted bounded flag, default/migration distinction, transform extraction, inspector/visual outline, scene and layout tests; no edits to user scenes, settings or CSV.
3. QA: independent audit, isolated native acceptance, original test_terrain camera2 parity, build and run official Debug, preserve user bookmarks and files. Document actual evidence and limits.
