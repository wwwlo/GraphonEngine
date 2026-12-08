# Vehicle Controller — drivetrain and rotational wheel dynamics (stages 9–10)

## Behavior setup

The `vehicle-controller` action is evaluated during `on-pre-physics` / `FixedPre`.
Its new optional numeric node parameters are appended to the existing parameter schema,
so existing `.geb` assets and earlier port indices continue to work.

| Parameter | Default | Meaning |
| --- | ---: | --- |
| `drivetrain.layout` | `2` | `0=FWD`, `1=RWD`, `2=AWD` |
| `drivetrain.awd_front_split` | `0.5` | Front share of AWD wheel torque (0–1) |
| `differential.mode` | `0` | `0=open`, `1=limited slip` |
| `differential.lsd_bias` | `3` | LSD torque bias limit (1–20) |
| `differential.lsd_preload_nm` | `12` | LSD clutch preload / transfer allowance in N·m |

The per-wheel `wheel_*.driven` flag remains a final gate for each wheel.
AWD is the default to preserve earlier scenes that used four driven wheels.
Both axles are independently modeled; this is **not** a rigid mechanical
centre-differential or a full driveline constraint solver.

## Axle torque

The gearbox still computes engine torque from the torque curve, gear,
final-drive ratio and clutch/shift state. Total wheel torque is then split
across the enabled axles:

* FWD: front axle only; RWD: rear axle only.
* AWD: front/rear split from `drivetrain.awd_front_split`.
* Open axle: equal side-gear torque; the weaker side's `mu × Fz × radius`
  limits both. A small 3 N·m wheel-inertia/free-spin allowance prevents
  an unloaded axle from becoming completely motionless.
* Limited slip: torque may be biased toward the stronger-contact wheel,
  bounded by traction capacity, torque bias and preload. The previous
  wheel angular speeds and slip ratios reduce the effective capacity of a
  persistently over-spinning side.

The open-differential and LSD models are stable approximations for a
four-contact-patch Behavior controller; they are not a detailed simulation
of bevel gears, driveshaft compliance or differential clutch temperatures.

## Wheel state and integration

`VehicleWheelDynamics` holds independent `angular_speeds[4]` (rad/s)
and `rotation_angles[4]` (radians), plus slip history. The state belongs
to each Behavior node instance, is reset when the target rigidbody changes,
and is not recreated every fixed tick.

Every `WheelState` reports `angular_velocity`, legacy alias
`angular_speed`, `rotation_angle`, `drive_torque`,
`brake_torque` and `tire_reaction_torque`.
Each new wheel angle is integrated with the resulting angular velocity
and wrapped to `[0, 2π)`, including when the wheel is airborne.

The solver first predicts rotor speed from engine and opposing brake
torque, evaluates slip from `ω × radius − longitudinal contact speed`,
and computes friction-limited tire forces. The tire's opposing reaction
`Fx × radius` is then integrated **once** with the engine and brake
torques to obtain the final wheel speed:

`ω_next = brake_clamp(ω_old + (T_drive − Fx × radius) × dt / I, T_brake × dt / I)`

The contact impulse is bounded by the angular momentum needed to reach
pure rolling within the current step, preventing excessive traction from
a very small open-differential input. Braking cannot reverse a rotor by
itself; tire contact can spin it back up when the brake is released.
The stateful solver updates slip history from the final rotor speed.

## Behavior output ports

Previous ports 0–36 remain unchanged. The following **appended** ports
are grouped by wheel LF, RF, LR, RR, with four values for each wheel:

| Ports | Per-wheel values |
| --- | --- |
| 37–40 | LF angular velocity, rotation angle, drive torque, brake torque |
| 41–44 | RF angular velocity, rotation angle, drive torque, brake torque |
| 45–48 | LR angular velocity, rotation angle, drive torque, brake torque |
| 49–52 | RR angular velocity, rotation angle, drive torque, brake torque |

The angle and angular velocity outputs may be consumed by wheel-mesh
animation; the controller does not rotate scene mesh objects directly.

## Verification

Run the `graphon_behavior` vehicle tests after building on a connected
development machine:

```text
cargo test -p graphon_behavior vehicle
```

Unit tests cover FWD/RWD/AWD selection, axle split, one wheel in the air,
split-friction traction, LSD wheel-speed/slip bias, reverse torque sign,
airborne angle integration, target-change reset and hard-brake lock/recovery.

Still separate from these two stages: ABS, traction-control calibration,
a physically constrained centre differential, shaft elasticity, per-wheel
visual mesh binding and full vehicle-on-track acceptance tests.

## Locked axle (Drivetrain Controls)

`differential.mode: 2` enables a locked driven axle. Unlike LSD it does not
cap torque at the weaker wheel; a discrete angular-momentum projection
couples the two driven rotor speeds at each fixed-step boundary, including
an airborne wheel. Tire forces still obey per-contact friction limits.
This is a split-step raycast approximation, not a fully implicit mechanical
constraint solver or a locked centre transfer case. Runtime toggles select
AWD/RWD only for authored AWD configurations with both axles equipped;
otherwise the authored drive layout is preserved.
