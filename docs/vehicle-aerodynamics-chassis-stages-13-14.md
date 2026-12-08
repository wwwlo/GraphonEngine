# Vehicle Controller — Stages 13–14: aero, centre of mass and anti-roll

## Stage 13 — speed-dependent resistance

The Behavior `vehicle-controller` action now uses two independent resistances.

**Rolling resistance** is calculated per loaded wheel from the local normal force:

```text
Fx_rolling = - Crr * Fz * longitudinal_speed / (abs(longitudinal_speed) + 0.25)
```

This smooths the sign near a stop and does not inject a constant opposing
force at zero velocity. It contributes inside the tire's friction circle.
`tire.rolling_resistance` is now the dimensionless coefficient `Crr`
(default `0.015`), not the former N/(m/s) linear rolling damper. Authored
`.geb` assets using the old coefficient must be migrated. The repository's
`assets/behaviors/vehicle_controller.geb` was migrated to `0.015`.

**Quadratic aerodynamic drag and downforce**:

```text
q = 0.5 * rho * |v_air|^2
F_drag = -q * Cd * frontal_area * normalize(v_air)
F_down = -q * Cl * downforce_area * body_up
```

Here `v_air` is the world-space chassis velocity sampled at the authored
aerodynamic centre using `physics_velocity_at_point`; air is assumed
stationary. Drag opposes the full velocity vector, including a lateral
velocity component; downforce follows body-local down. The sum is applied
with `physics_apply_force_at_point` once per fixed update, even airborne.
The lever arm is physical; an offset aerodynamic centre can produce pitch
and yaw moments naturally. No chassis velocity or transform is overwritten.

There is no speed-clamp or imposed terminal speed. In a power-limited
state, wheel thrust scales approximately as `P/v`, while drag rises with
`v²`; the balance sets a finite top speed. Downforce increases load
and possible tire grip indirectly through chassis motion and suspension,
not by modifying wheel `Fz` magically in the same step.

| Behavior parameter | Default | Description |
| --- | ---: | --- |
| `tire.rolling_resistance` | `0.015` | Rolling coefficient Crr, [0,0.2] |
| `aero.air_density` | `1.225` | Air density kg/m³ |
| `aero.drag_coefficient` | `0.40` | Drag coefficient Cd |
| `aero.frontal_area` | `0.75` | Reference drag area m² |
| `aero.downforce_coefficient` | `0.10` | Downforce coefficient Cl |
| `aero.downforce_area` | `0.75` | Reference downforce area m² |
| `aero.center_local` | `[0,0.1,0]` | Application centre, metres, chassis-local |

## Stage 14 — physical chassis stability

**Physical mass centre and inertia** are configured on the live Jolt
dynamic rigidbody through a new Behavior-to-Physics API:

```text
physics_set_mass_distribution(entity, center_of_mass_offset, inertia_scale)
```

The same setting is exposed on `PhysicsWorldJolt`, `ReplayWorld`,
and `PhysicsSystem`. The update is cached per Behavior vehicle node and
only sent again when configuration changes. On a new target it is reset.

`center_of_mass_offset` is relative to the unscaled chassis origin
in metres, XYZ with world direction determined by current rotation.
The collision shape and rendered origin **do not shift**. The Jolt body
tracks the true world COM and integrates rotation about that point;
contact impulses use their lever arm relative to the COM, point
velocities use `v_COM + omega × (point − COM)`, and gravity acts on the
physical centre. The contact positional correction and serial/parallel
pose integration both preserve the COM. A negative local Y offset
lowers the mass centre relative to the chassis body, reducing natural
roll/pitch leverage.

`inertia_scale` multiplies each local axis' inertia (X pitch, Y yaw,
Z roll by ordinary XYZ rotations). This changes actual inverse inertia
in Jolt, not a velocity clamp or angular drag. Reconfiguring
preserves the chassis origin and its instantaneous velocity.

Both values are persisted in the Jolt physics snapshot and the replay
stream. Replay opcode 25 extends the format to v5 and preserves reads
of v3/v4. The physics hash includes non-default mass properties.

**Anti-roll bars** connect each axle's suspension pair:

```text
transfer = k_arb * (left_compression - right_compression)
Fz_left  += transfer
Fz_right -= transfer
```

Transfer is limited so neither side can exert a tensile contact force.
Only two load-bearing wheels on the same axle may exchange load; if
either loses contact, anti-roll coupling is disabled for that axle.
The forces are still delivered through wheel contact patches, producing
genuine roll resistance without any body-centre restoring torque.

| Behavior parameter | Default | Description |
| --- | --- | --- |
| `chassis.center_of_mass_offset` | `[0,0,0]` | COM displacement metres |
| `chassis.inertia_scale` | `[1,1,1]` | Local inertia multipliers [0.05,20] |
| `suspension.front_anti_roll_rate` | `450` | Front stiffness N/m |
| `suspension.rear_anti_roll_rate` | `380` | Rear stiffness N/m |

The test `.geb` sets COM to `[0,-0.18,0]` and inertia multipliers to
`[1.2,1.0,1.2]`. No artificial `angular_drag` or chassis-upright
torque was introduced; restoring and damping originate from ground tire
forces, suspension and configured inertia.

## Behavior telemetry

The earlier output ports `0..77` remain unchanged.

| Port | Data |
| --- | --- |
| 78 | World-space aerodynamic drag vector (N) |
| 79 | World-space aerodynamic downforce vector (N) |
| 80 | Aerodynamic force applied (bool) |
| 81..84 | LF/RF/LR/RR anti-roll load transfer (N) |

New public Rust types: `Aerodynamics` and `ChassisMass`, re-exported
from `graphon_behavior`.

## Tests and limitations

Run these when the build machine is online:

```text
cargo fmt --all -- --check
cargo test -p graphon_behavior vehicle
cargo test -p graphon_physics jolt_vehicle
cargo test -p graphon_jolt
```

Tests cover force proportionality to `v²`, aerodynamic application
point, rolling-force/load scaling, finite analytical power/drag equilibrium,
anti-roll load transfer, Jolt COM-lever behaviour, inertia scaling and
binary replay/snapshot determinism.

The model assumes still air and uses fixed reference areas; there is no
aerodynamic surface solver, ride-height-dependent aero map, wind field or
automatic alignment of drag to a real mesh. The Jolt mass centre can be
authored independently of the geometry-derived inertia, with separate
inertia scaling. Articulated vehicles with complex joints need
additional validation of COM-shifted joint constraints. Quantitative
chassis roll, braking pitch and terminal-speed acceptance must be
measured in a running test scene; source-level changes alone do not
prove those thresholds.

## Recorded validation — 2026-12-08

Tests were run on an isolated detached Git worktree of the actual GitHub
`master` commit `f2888c83415155bf5729b53bbcfb01fa1b4ad9de` using the
Windows MSVC Rust stable toolchain. The user's ordinary working tree
and its uncommitted metadata files were not edited.

| Command | Result |
| --- | --- |
| `cargo test -p graphon_behavior vehicle --lib --locked` | 46 passed, 0 failed |
| `cargo test -p graphon_jolt --lib --locked` | 114 passed, 0 failed, 15 ignored |
| `cargo test -p graphon_physics --lib --locked` | 53 passed, 0 failed |
| `cargo test -p graphon_app vehicle_character_test_scene_loads_and_compiles --lib --locked` | 1 passed, 0 failed |
| `cargo fmt --all -- --check` | **failed:** Rust formatting diffs remain |

The behavior test suite initially exposed five pre-existing regressions in
stages 9–12. They were fixed in GitHub before the successful second run:
engine braking now engages only when the throttle pedal is released,
and independent brake tests exclude engine drag when explicitly testing
the service brake. The app-level build additionally required explicit
batch-ray const-generic array lengths and a `ReplayWorld` four-ray query
delegate; both were fixed and the scene compilation test passed.

The test suite confirms the physical equations, torque delivery,
actual COM and inertia response, runtime scene loading, and
deterministic replay. It does **not** substitute for an end-to-end
vehicle acceleration, roll angle, pitch angle or top-speed
measurement on a physically simulated track.
