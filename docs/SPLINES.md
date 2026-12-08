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

Nearest-point queries use the arc-length samples for the coarse search and
locally refine the curve parameter.

## Editor

Create a path with **Create → Cinematics → Spline Path** or the viewport
context menu.

The Inspector supports interpolation mode, closed/open state, arc-length
sampling precision, point insertion/removal, path reversal, point roll/scale,
Bezier handles and automatic Bezier handle generation.

Scene View renders every spline. The selected spline additionally exposes
control points and Bezier handles. Control points and handles can be dragged
directly in the viewport; each drag is one undo operation.

## Behavior Graph

The core Behavior registry provides these data nodes:

- `spline-length`
- `spline-sample-distance`
- `spline-sample-normalized`
- `spline-closest-point`

The sample nodes expose position, tangent, right, up, distance, normalized
parameter, scale and roll. This allows followers, cameras, AI and procedural
logic to use the same scene spline without duplicating interpolation code.

## Cinematic camera splines

The existing `SeqTrack::Camera { spline: true }` remains supported and still
uses its own camera-key Catmull-Rom interpolation. It is intentionally not
silently converted into a scene spline: sequence keys are time-domain
cinematic data, while scene splines are reusable spatial paths.
