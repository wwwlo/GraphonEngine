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

Stage 24 interactive authoring additions:

- The selected deformable owner shows `Wind Volume` half-extent handles in the
  viewport. **Alt+Shift+left drag** changes individual local dimensions; the
  complete gesture is committed as a single `DeformableEdit` Undo/Redo step.
- The Inspector offers **Pick vertex** for each attachment. **Alt+left click**
  selects an available source-mesh vertex from a cached .gdf rest mesh,
  rejecting vertices already owned by another attachment, bone pin or hair root.
- **Viewport pin painting / vertex gizmos** supports `Paint` and `Erase`,
  `Brush px`, `Skin blend`, and a named bone picker. **Alt+left drag** paints
  weighted bone pins onto nearby projected source vertices or erases them.
  The editor transforms local rest vertices into named bone bind-space offsets
  and groups the stroke into one Undo/Redo operation. A per-entity rest mesh
  cache avoids repeated asset loading every UI frame.
- Animator Inspector includes **Auto-bind Hair Roots (Skin)** based on the
  source skeleton's skin weights and inverse bind matrices. Existing root/pin
  assignments are retained.
- `FractureAwareCage` in Stage 15/22 now rebinds high-resolution visual faces
  by persistent original simulation-face ownership and duplicates render
  vertex fans at split simulation boundaries; the GPU raster index stream,
  normals/tangents adjacency, and BLAS topology generation are updated.

High-resolution fracture clipping inserts rest-space polygon intersections
where fine render triangles cross separated simulation-face edges. The split
triangles inherit their source material and receive interpolated UV and vertex
colors through the raster attribute stream. Their fragment-local bindings and
indices stop normal/tangent smoothing across the fracture; the RT CPU topology
mirror also interpolates source attributes before BLAS regeneration.

Limitations: clipping uses local rest-space edge separators and is designed
for manifold cloth without folded/overlapping source-face projections.
Exceptional crack tips and large polygons spanning multiple unrelated
simulation faces may require a full polygon arrangement to avoid overcutting.
Real GPU Play-scene acceptance must be run separately from CPU tests.
Per-instance Simulation Cage settings remain authored in Inspector.
