# Spline System

GraphonEngine scene splines are spatial components stored on hierarchy groups.
They are independent from the camera-only Catmull-Rom option in `.geseq`
and can be used by gameplay, cinematics and procedural authoring.

## Scene data

A spline is authored on a `kind: group` node:

```yaml
- id: 120
  name: Patrol Path
  kind: group
  transform:
    pos: [0.0, 0.0, 0.0]
  spline:
    interpolation: bezier
    closed: true
    samples_per_segment: 24
    points:
      - position: [0.0, 0.0, 0.0]
        out_handle: [1.0, 0.0, 0.0]
      - position: [4.0, 0.0, 2.0]
        in_handle: [-1.0, 0.0, 0.0]
        roll: 0.25
        scale: 1.2
```

All point positions and Bezier handles are local to the group. Parent hierarchy,
rotation and non-uniform scale are applied before runtime sampling.

Supported interpolation modes:

- `linear`
- `catmull_rom`
- `bezier`

`closed: true` connects the last point back to the first. Distance sampling
wraps on closed splines and clamps on open splines.

## Runtime sampling

`World` exposes:

- `spline_length(entity)`
- `spline_sample_distance(entity, distance)`
- `spline_sample_normalized(entity, t)`
- `spline_closest(entity, world_point)`

Samples contain world-space position, tangent, right/up frame, distance,
normalized parameter, authoring scale and roll. Arc length is approximated in
world space using `samples_per_segment`, so hierarchy and non-uniform scale
are included in the measured distance.

The right/up basis is a rotation-minimizing frame transported along the 3D
curve. Author `roll` is applied on top of that frame. Closed splines distribute
the accumulated loop twist over the curve, so the frame has no orientation seam
at the closing point.

Nearest-point queries use the arc-length samples for the coarse search and
locally refine the curve parameter. Runtime queries reject non-finite authored
data and non-finite query positions instead of propagating NaNs.

## Editor

Create a path with **Create → Cinematics → Spline Path** or the viewport
context menu. An existing hierarchy group can also receive or remove the
**Spline** component from the Inspector without replacing the entity or its
children.

The Inspector supports interpolation mode, closed/open state, arc-length
sampling precision, point insertion/removal, path reversal, point roll/scale,
Bezier handles and automatic Bezier handle generation. Inserting a point into
a Bezier segment uses de Casteljau subdivision, preserving the exact curve.
Adding a point to a closed loop splits the closing last→first segment.

Scene View renders every visible spline and allows selecting a spline by
clicking the curve. The selected spline exposes control points and Bezier
handles, plus tangent/right/up axes so roll can be authored visually. Control
points and handles drag in a camera-facing plane with relative capture (no
click-offset jump); **Ctrl** snaps the drag delta to the editor grid step. Each
drag is one undo operation. Locked/hidden groups are excluded from editing.

Viewport tessellation uses a cheap geometric-parameter sampler and does not
rebuild arc-length tables for every drawn point.

## Behavior Graph

The core Behavior registry provides these data nodes:

- `spline-length`
- `spline-sample-distance`
- `spline-sample-normalized`
- `spline-closest-point`

The sample nodes expose position, tangent, right, up, distance, normalized
parameter, scale and roll. This allows followers, cameras, AI and procedural
logic to use the same scene spline without duplicating interpolation code.

Multi-output Behavior reads reuse one sample during the current tick. The cache
is keyed by spline entity, query input and a non-zero fingerprint of the spline
geometry plus composed world transform, so moving a spline or its parent
invalidates cached data immediately. Hosts that cannot provide a revision keep
caching disabled.

A spline group can itself own `.geb` graphs and per-instance script parameters;
both are persisted with the spline in `.ges`.

## Cinematic camera splines

The existing `SeqTrack::Camera { spline: true }` remains supported and still
uses its own camera-key Catmull-Rom interpolation. It is intentionally not
silently converted into a scene spline: sequence keys are time-domain
cinematic data, while scene splines are reusable spatial paths.
