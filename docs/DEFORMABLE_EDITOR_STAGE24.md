# Stage 24 — Create Menu and authoring

Both ribbon Create > Physics and viewport context menu Physics use the same
Deformable submenu. Cloth, Soft Body, Elastic Rod, Hair and Rope create a mesh
entity and an actual .gdf component. The assets under assets/deformables/presets
are deliberately small starter meshes; Rope uses a low-bend/twist rod preset.
Rod and hair render ribbons are authoring previews, not live solver geometry.

Attachment requires a selected simulator. It creates a movable anchor at an
unused physical source vertex and records the stable target ID on the simulator.
SDF Collider creates a group with a bundled analytic 32^3 sphere GSDF; Wind
Volume creates a group with a nonzero wind vector and 2 m half extents.
The Inspector edits existing data. Creation and attachment assignment are
one undo/redo batch, and Inspector component edits are undoable.

Remaining: automatic persistent GPU solver ownership and publishing from Play
(Stage 22 dependency), full runtime Behavior Graph mutation, physical gizmos,
pin painting, per-instance authoring of cage mapping and topology. Preview
assets are not proof that deformation runs in Play. No GPU validation claimed.
