# Vehicle controller — stages 15 and 16

## Stage 15: four animated child wheel meshes

The **vehicle-controller** Behavior action still runs on `FixedPre`. Connect the
four new append-only Entity inputs `LF mesh`, `RF mesh`, `LR mesh`, and
`RR mesh` to four separate **direct child mesh entities** of the chassis
(LF/RF/LR/RR). These meshes must not have their own Rigidbody or collider.

At each fixed step, the suspension/raycast solver provides per-wheel
suspension length, Ackermann steering angle, and signed wheel angular
velocity. The host writes the mesh *local* pose:
- wheel-center offset = mount position - chassis-local up * measured suspension length;
- yaw = steering angle (only steered wheels);
- rotation = wheel spin about local +X; the signed per-step spin delta is
  accumulated without wrapping, allowing more than one revolution per physics tick.

The rendering extractor interpolates previous/current wheel-local poses
using the same `play_render_alpha()` as the chassis Rigidbody world
interpolation. The interpolated parent world matrix is composed with the
wheel's interpolated local matrix. This separates render interpolation
from fixed-step force computation and avoids double-interpolating the
chassis. The input values from old .geb graphs remain unchanged.
Wheel bindings use entity IDs (0 disables each mesh).

**Rig convention:** +X = right, +Y = up, -Z = forward, and a wheel mesh
rotates about its local +X axle. Set the mesh origin at the wheel center.
Its pre-existing local scale/base rotation are retained. Mesh children
should be directly under the physics chassis to avoid inheriting another
animated transform.

The visual snapshots reset on Play start/stop and on direct local-transform
overrides; the simulation itself does not depend on visual IDs. The runtime
cancels the chassis mesh's non-uniform authored scale before applying wheel
local poses, preserving physical metre-based mount and wheel geometry.

The existing test scene `assets/scenes/vehicle_character_test.ges` has
four child wheel meshes. Their entity bindings have been connected in
`assets/behaviors/vehicle_controller.geb`: LF=900, RF=902, LR=901,
RR=903, respectively. The procedural sphere wheel meshes were resized:
their world-space radius is about 0.30 m along Y/Z (matching the physical
tire radius) with a 0.12 m axle half-width. Their static preview centres
are at approximate resting suspension height.

## Stage 16: independent road surface grip

Set the physical **Vehicle surface** on the road collider, not the render
material. Available presets and their illustrative dry tire-road
longitudinal/lateral coefficients are:

| Road | Longitudinal | Lateral |
|---|---:|---:|
| Asphalt | 1.0 | 1.0 |
| Wet asphalt | 0.65 | 0.60 |
| Dirt | 0.65 | 0.55 |
| Gravel | 0.70 | 0.62 |
| Grass | 0.45 | 0.38 |
| Ice | 0.09 | 0.075 |

These are tunable gameplay defaults, not measured physical constants.
Each collider also has optional **longitudinal** and **lateral** tire
grip overrides (0..4). They do not modify Jolt's rigid-body collider
friction/restitution. `Generic` (legacy/default) keeps the former
behavior by using collider friction for both directions.

The four ray hits resolve road grip independently by hit target.
Drivetrain differential capacity uses longitudinal grip, while tire
forces are constrained by a combined-slip ellipse with independent axes.
The raycast batch node exposes eight additional append-only grip outputs
for diagnostics. Prior output IDs retain their meaning.

The test track labels the west straight as asphalt, the east straight as
ice, the northern corner as dirt, the southern corner as gravel and the
surrounding ground as grass. This makes vehicle surface transitions
inspectable without modifying the vehicle controller's parameters.

The `.ges` physics payload serializes `vehicle_surface`,
`vehicle_grip_longitudinal`, and `vehicle_grip_lateral`; omitted
fields preserve legacy scenes without writing new default keys.

## Verification

Run the following checks on a Windows machine with Rust and Jolt build
dependencies installed:

```powershell
cargo fmt --all -- --check
cargo test --locked -p graphon_physics --lib vehicle_surface_tests
cargo test --locked -p graphon_behavior --lib vehicle::
cargo test --locked -p graphon_app --lib vehicle_visual_interpolation_tests
cargo test --locked -p graphon_app --lib physics_round_trip_and_defaults
cargo test --locked -p graphon_app --lib vehicle_road_grip_round_trips_scene_physics
cargo build --locked
```

For visual acceptance, place a vehicle on a road split into asphalt and
ice colliders. Drive across both without changing vehicle parameters;
inspect per-wheel grip, traction, lateral slip, and wheel contact positions.
Observe the same scene at 60 Hz physics and 144+ Hz rendering. The wheel
meshes must remain centered at their suspension contact and interpolate
smoothly. This last GPU/runtime check requires the actual desktop renderer.
