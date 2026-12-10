# Stage 23 — Animator integration

The authoring field `animation` on SceneDeformableComponents binds a simulation
mesh to a stable character entity ID. Bone names resolve against the final
Animator pose after NLA, Root Motion, hierarchy and ragdoll blending. Named
weighted pins support up to four influences. Importers may use
`skin_weight_pin` with an explicit simulation-to-render vertex mapping and
inverse bind matrices. Hard pin flags must be applied to PreparedMesh with
`mark_hard_pins` before allocating SimulationBuffers. Fractional blend is applied during GPU cage reconstruction, before normal and
tangent regeneration; hard pins are not applied twice. It is not a physical
spring.

Example component fragment:
```yaml
animation:
  target_entity: 42
  pins:
    - vertex: 0
      blend: 1.0
      influences:
        - bone: Spine
          offset: [0.0, 0.1, 0.0]
          weight: 1.0
  capsules:
    - bone: UpperArm
      start: [0.0, 0.0, 0.0]
      end: [0.0, 0.3, 0.0]
      radius: 0.07
  hair_roots: []
```

Play collects AnimationFrame per deformable instance. A frame stores previous
and current targets, capsule translation velocities, root directors and reset
epoch. Teleport invalidates the epoch; missing targets report explicit errors.
The renderer forces full animation evaluation for referenced actors even at
distant Animation LOD. Existing non-deformable animation sampling is unchanged.

GpuSolverScheduler::advance_animated_frame samples and uploads animation inputs
at fixed tick end times and delegates to the existing solver. An AnimationCursor
retains the reset epoch; changed epochs require an explicit reset pose. The
owner must use the matching physics vertex mapping and forward the reset flag
to GPU rendering. There is no simulation vertex readback. Parent teleports,
explicit animation seeks, montage jumps and skeleton reassignment invalidate
the deformation epoch. CapsuleSet is limited to 32 entries;
larger rigs require integration with dynamic scene collider storage.

## Not yet integrated / acceptance

Cloth, Soft Body and Rod/Hair now have separate persistent render-thread
Play runtime owners. All three accept collected AnimationFrame inputs and
interpolate them at solver fixed-step times. The Cloth owner also applies
fractional skin/cloth blend to its visual GPU cage; this is a rendering
composition rather than a physical spring. Hair roots and directors are
remapped to the rod solver's directed topology before publication.

Stage 23 integration additions:

- Scene-authored `DeformableAttachment.stiffness` is now a **physical spring**
  in `vertex_grad_sdf` when strictly between 0 and 1. Its interpolated
  world-space target is uploaded with the solver's pin targets; stiffness 1
  remains a hard pin. This is separate from `BonePin.blend`, which remains
  exclusively a visual skin/cloth blend. The packed target uses `w = 1 + K`
  for soft springs; authored scene formats and shader ABI remain versioned as
  before. An attachment at zero stiffness is inactive.
- Animated bone capsules track both linear velocity and the angular velocity
  of their long axis between Animator samples. The GPU collision gradient
  evaluates local surface velocity at the contact point. Teleports, skeleton
  changes and animation reset epochs clear both velocities. Rotation about a
  perfectly circular capsule's own axis has no effect on its shape or contact
  normal and is not separately reconstructed from the endpoints.
- `auto_hair_roots_from_skin` finds root segments in a rod topology, resolves
  their nearest character skin vertices, chooses dominant weighted bones,
  derives bind-local offsets and directors through inverse bind matrices, and
  rejects missing/invalid mapping data. Inspector exposes **Auto-bind Hair Roots
  (Skin)** and retains any previously authored pins and roots.

Fractional skin/cloth blend uses the GPU cage, rather than independent skin
weights on each high-resolution visual vertex. The legacy `CapsuleSet` shader
ABI remains capped at 32 entries; larger rigs use scene collider storage.
CPU unit tests cover spring target semantics, capsule rotation/reset and root
mapping. GPU/Play end-to-end acceptance still requires physical-device testing.
