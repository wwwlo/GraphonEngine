# Selected mesh object Parameters categories

Current master c149e3f6 plus verified uncommitted Inspector performance improvements. Node tab's compact category selector is above its scroll area, with the old Physics tab retained independently. The selected category is saved in `UiPrefs.details_category` (missing/unknown values use All); category switches do not alter scene data or Undo. Other entity types, World, empty and multi-selection retain previous contextual handlers. Single mesh scroll/focus state is scoped to scene identity, stable object ID, tab and category. Old project/editor settings load without migration.

## Inventory
- Shared identity: Prefab actions, editable name, visibility, type and ID.
- General: layer, Transform/paste/reset, tags.
- Geometry: cast shadows, NavMesh source, mesh source/reveal, LOD, deformable settings.
- Material: surface selection/overrides, material and Shader Graph, reflection probes. The cheap surface index validation runs regardless of active category to keep viewport drag-and-drop safe.
- Animation: skin-dependent ragdoll, NLA, animation state machine, animator and skeleton controls; unskinned mesh shows an explanation.
- Behavior: interactive and gameplay components, script/behavior, Canvas; vehicle link switches to Physics. Vehicles are edited only in canonical Physics tab.
- Audio: default and per-submesh sound surfaces, vertex-paint assignment and footstep rig.
- Physics: previous body/collider/PM3 and vehicle settings unchanged.
- All: same category render functions in selector order, no duplicate editing implementations. The existing Undo draft and virtual lists remain; filtered-out groups do not create their widgets or heavy drafts.

## Validation
Independent inventory: 11/11 prior section/combo IDs and 18/18 distinct control editors/actions reachable; one old container split into semantic groups. Actual click/Undo/Redo, texture-delta safe layout guards, NLA category, vehicle link to Physics, scatter absence at 1x and 2x, selected_surface validation across categories. Category filter 7/7, inspector 102 pass and 1 ignored, details 32/32 (overlap). Full app test: 2446 passed, 40 ignored, one known pre-existing foliage shader parameter window growth failure; no new failing test. No GPU/FPS claim. Previous CPU optimization code preserved. Native Debug build succeeded at official target/debug; graphon_app SHA256 160E922654BD69121538DF327A6B812FE2B075B562CB56163B83599AD1382D7F and screenshot SHA256 ABA7F55557239D3B63F92A3A21F8FB4B2A70C87573359ED263B72CDCB719E9FF.

Independent headless application acceptance: real _Terrain.004, isolated test_terrain copy, three layouts (336x720 dock, 1280x720 dock, 1280x720 floating), real selector and rename/undo/redo, Physics/World/mesh switches. All four protected live files unchanged (scene, meta, profiler CSV, editor settings). Evidence: inspector-categories QA archive, inventory.txt, results.log and QA-MATRIX.md. No commit/push performed by implementation.
