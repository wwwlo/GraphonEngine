# Stage 21 — Deformable Scene Components and Asset System

The Stage 21 authoring layer is implemented in
`crates/graphon_app/src/deformable_assets.rs`, with reusable formats in
`graphon_deform::asset_formats`. It reuses existing scene-node IDs,
`GesRef { uid, path }`, prefab serialization, Asset Browser, and Play/Stop
snapshot semantics. It does **not** create new GPU contexts in the editor.

## Native asset formats

| Extension | Contents | Versioning |
|---|---|---|
| `.gdf` | `DeformableMesh` with triangle/tetrahedron/segment topology and optional `.gdfm` reference | JSON, `version: 1` |
| `.gdfm` | `DeformableMaterial` physical properties | JSON, `version: 1` |
| `.gsdf` | Baked 3D RGBA16F signed/unsigned distance texture | Binary `GSDF` header, version 1 |

All three formats reject future versions and malformed geometry. Legacy JSON
`.gsdf` (including documents with version 0) loads and is rewritten to
compact binary on the next save. A binary `.gsdf` is 40 bytes of little-endian
header (magic, version, 3D resolution, signed flag, min/max bounds) followed by
8 bytes per voxel (4 × half precision). Accepted dimensions: 32³, 64³, 128³,
256³. Half-precision values are stored losslessly as `u16` bits.

A `.gdf` may reference `.gdfm` through `{ uid, path }`. The authoring
component can override the default with another physical material asset or
inline `physical_material` fields. Runtime cache shares source geometry but
separates objects with different physical material parameters.

## Scene syntax

Attach a deformable section to a mesh or group node in `.ges`:

```yaml
- id: 101
  name: Cloth Flag
  kind: group
  deformable:
    asset:
      uid: 0
      path: deformables/cloth_stage21.gdf
    cloth:
      density: 0.28
      stretch_stiffness: 100.0
      bending_stiffness: 1.0
      damping: 0.02
      friction: 0.5
      thickness: 0.01
      self_collision: true
      substeps: 2
      iterations: 3
    simulation_cage:
      max_binding_distance: 0.05
      subdivision_smooth_cosine: 0.72
    attachments:
      - vertex: 0
        target_entity: 101
        local_offset: [0.0, 0.0, 0.0]
        stiffness: 1.0
    wind_volumes:
      - half_extents: [10.0, 5.0, 10.0]
        velocity: [0.0, 0.0, 3.0]
        turbulence: 0.2
```

This shows the **node's component payload**, not a complete standalone GES
file. Use the existing `SceneData::to_ges_string` for the whole document.
Old scenes without a `deformable` field deserialize unchanged.

Only one solver component (`cloth`, `soft_body`, `rod` or `hair`) is
active per node. Attachments, `DeformableCollider`, and `WindVolume` may
coexist. `DeformableMaterial` can be linked or overridden per instance.

## Editor workflows

- In Asset Browser, context-click empty space and choose
  **Деформируемая физика ▸** to create a cloth, soft-body, rod, or physical
  material asset. Files acquire regular `.meta` UIDs and appear in the
  standard listing, favorites, folder tree, and importer.
- Drag a `.gdf` onto a selected object/group. The editor loads its
  topology to assign the correct default component. Drag a `.gdfm`
  to override its physical material, or drag an existing `.gsdf`
  to attach an SDF collider.
- The **Деформируемая физика** Inspector edits parameters, Simulation Cage
  mapping limits, attachments, physical material overrides, SDF colliders, and
  local wind volumes.
- Saving the scene stores only authoring components with stable node IDs
  and UID+path refs. Prefabs derive unique IDs and remap internal attachment
  targets for each instance.

## Play/Stop lifecycle

At Play start, `DeformablePlayState::instantiate` transactionally validates
the authoring map, resolves all referenced disk assets, reuses their shared
sources, allocates a separate `DeformableWorld` instance for each active
simulator, and loads referenced SDFs. Failed asset loading is reported through
`World::deformable_load_error`, never silently converted to unrelated meshes.

At Stop, runtime state and GPU-independent storage are discarded; the
unchanged authored components remain in the editor. `WorldSnapshot`
includes the authoring map so Play changes/scene swaps are restorable.

**Scope:** This stage establishes the scene/asset/component lifecycle.
Stage 11 cloth now has a render-thread Play owner: an active cloth component
is converted to a persistent GPU solver, advanced with fixed ticks and
published through the deformable renderer bridge. Soft-body/rod/hair runtime
ownership and the broader Stage 20 coupling paths remain separate integration
work; loading one of those authoring components is not by itself proof of a
live GPU simulation.

## Acceptance commands

```powershell
cargo test --locked -p graphon_deform --test asset_formats
cargo test --locked -p graphon_app --test deformable_stage21
cargo check --locked -p graphon_app -p graphon_deform
```

For GPU deformation and rigid coupling, additionally run the relevant ignored
GPU tests from the earlier stages on an actual physical GPU. Source files:
`crates/graphon_app/tests/deformable_stage21.rs`,
`crates/graphon_deform/tests/asset_formats.rs`.
