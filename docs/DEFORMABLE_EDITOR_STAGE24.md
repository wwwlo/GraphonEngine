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
The Inspector supports entity and bone pickers, weighted bone pins, capsule
parameters, rod/hair root bindings and individual SDF removal. It validates
source indices on edits, not on every UI frame. Creation and attachment
assignment are one undo/redo batch; Inspector edits are undoable. The viewport
shows attachment targets, wind bounds and direction, and the bundled SDF sphere.
Controls appear when selected or with the existing Colliders overlay enabled;
custom SDF assets display a marker rather than invented bounds. Normal transform
gizmos manipulate the group nodes.

Behavior Graph registers Has Deformable Runtime, Deformable Vertex Count,
Set Wind Volume Input, Set Deformable Attachment Target and Reset Deformable
Animation History. Actions are main-thread, validate runtime IDs, and route
failures through an error exec output. They mutate Play state only. The main-thread Play state is collected on
the following frame and transferred to persistent render-thread Cloth, Soft
Body and Rod/Hair GPU owners. The Cloth owner consumes Wind Volume and
attachment updates; all three accept animation reset epochs and the
corresponding bound targets. Their renderer streams are GPU-resident.

Remaining: interactive size/vertex gizmos, pin painting, and fracture-aware
high-resolution cage topology remapping for Dynamic Vertex Split. Per-instance
Simulation Cage mapping parameters are now authored in the Inspector and
consumed by the Cloth Play owner. Preview assets by themselves are still not a
GPU validation claim.
