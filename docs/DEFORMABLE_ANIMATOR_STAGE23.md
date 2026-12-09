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

Remaining: animated soft attachment springs, angular capsule motion and
automatic hair-root mapping from a source skeleton/skin are not implemented.
Fractional skin/cloth blend uses the GPU cage (not independent weights on each
high-resolution visual vertex). No physical-GPU or Play scene acceptance
claim is made without executing the relevant hardware checks.
