# Vehicle Controller — stage 11 brakes and stage 12 ABS/TCS/ESC

This implementation builds on the four-contact-patch, stateful wheel solver
(stages 5–10). All deceleration and corrective yaw are transmitted to the
rigidbody exclusively by the existing `physics_apply_force_at_point` calls.

## Behavior inputs

The `vehicle-controller` action preserves all previous ports:

- Input 2: `тормоз`, service brake pedal in `[0, 1]`.
- **New input 7:** `ручник (0..1)`. The default is zero for existing graphs.
- Input 5 `управление разрешено` now disables the handbrake as well as the
  throttle, steering and service brake controls.

The existing `VehicleInput` remains unchanged for source compatibility.
New `fixed_pre_step_with_controls(host, entity, input, handbrake, dt, dynamics)`
accepts the handbrake separately. The older stateless and stateful methods
still work, passing a released handbrake by default.

## Stage 11: braking

| Behavior parameter | Default | Description |
| --- | ---: | --- |
| `brakes.front_bias` | `0.60` | Fraction of service brake torque sent to front axle |
| `brakes.handbrake_force` | `650` N | Total handbrake force-equivalent for chosen axle |
| `brakes.handbrake_axle` | `1` | `0=front`, `1=rear` |
| `engine.engine_braking_nm` | `1.8` N·m | Closed-throttle crankshaft drag |

Service braking uses the existing `brake` input and the per-wheel
`wheel_*.brake` settings. The bias splits the total service force
budget between axles; each axle's share is divided among its equipped
wheels. The handbrake is independent of the service brake flags and acts
on every physically valid wheel of the selected axle. The default rear
handbrake can reduce rear cornering grip during a turn. Deliberate
handbrake application temporarily suppresses ESC corrective braking.

Engine braking is transmitted through engaged drivetrain gearing and
the driven-wheel mask only, scaled by clutch efficiency and released as
throttle opens. Neutral or a disengaged shifting clutch has no engine
braking contribution.

The wheel integrates the combined drive, tire reaction, service,
handbrake, ESC and engine braking torques; the brake response is always
opposite the current signed wheel angular velocity and cannot push it
through zero. Neither service nor hand braking applies a chassis-centre
force or instantly changes rigidbody velocity.

## Stage 12: optional electronic assists

All three switches default to **disabled**. The pre-existing
`assist.traction_control` and `assist.stability_assist` numerical
fields remain as gains, but are no longer passive modifications to
drive or lateral tire forces when their respective systems are off.

| Parameter | Default | Description |
| --- | ---: | --- |
| `assist.abs_enabled` | false | Enable ABS service/ESC pressure modulation |
| `assist.abs_target_slip` | 0.15 | Target braking longitudinal slip |
| `assist.abs_min_speed` | 1.5 m/s | Below this speed, ABS does not intervene |
| `assist.abs_release_rate` | 18/s | Pressure decrease rate on excessive slip |
| `assist.abs_apply_rate` | 8/s | Pressure recovery rate |
| `assist.tcs_enabled` | false | Enable driven-wheel traction control |
| `assist.tcs_target_slip` | 0.15 | Positive driven-wheel slip threshold |
| `assist.tcs_response` | 15/s | Torque-cut response |
| `assist.esc_enabled` | false | Enable corrective individual-wheel braking |
| `assist.esc_min_speed` | 2 m/s | Below this speed, ESC does not intervene |
| `assist.esc_yaw_deadband` | 0.12 rad/s | Deadband on desired minus actual yaw rate |
| `assist.esc_max_brake_fraction` | 0.65 | Maximum single-wheel ESC brake contribution |

### ABS

For an actively loaded wheel, measure longitudinal slip and vary the
applied service/ESC braking pressure. The controller also limits the
per-step service/ESC braking torque so the rotor does not cross the
configured rolling-slip threshold in a single fixed step. ABS deliberately
does not override handbrake or engine drag. Each wheel retains its own
pressure state across fixed updates; if ABS is disabled, that pressure
is reset to 1.0.

### TCS

Evaluate the driven wheel's prospective slip from rotor angular speed,
wheel radius, surface contact speed and requested drive torque. If
positive slip in the torque direction exceeds the configured threshold,
smoothly reduce the delivered wheel torque. It cannot change the
wheel's transform or linear velocity and does not inject tire force.

### ESC

Compute desired yaw rate from steering angle, longitudinal speed and
wheelbase. Compare it to measured chassis yaw rate. For a corrective
positive or negative yaw moment, select the appropriate left/right
wheel and front/rear axle. The ESC contribution is a caliper torque
passed through the wheel's rotational state and normal tire friction
budget. No `physics_apply_torque`, direct yaw angular velocity edit, or
transform override is used. It is intentionally suppressed during
manual handbrake maneuvers.

## Append-only Behavior telemetry

Existing output ports **0–52 are unchanged**.
The following new blocks use six outputs per wheel:

| Ports | Wheel | Fields, in order |
| --- | --- | --- |
| 53–58 | LF | service, handbrake, engine drag, ESC, ABS pressure, TCS cut |
| 59–64 | RF | same six fields |
| 65–70 | LR | same six fields |
| 71–76 | RR | same six fields |
| 77 | all | total requested ESC braking torque |

Torques are in N·m; ABS pressure and TCS cut are fractions in [0, 1].

## Verification

The `graphon_behavior` tests exercise service brake bias, brake
rotation clamping in both movement directions, selective handbrake,
handbrake-turn combined tire grip, engine braking vs neutral, ABS
lock prevention, TCS torque reduction on low friction, ESC wheel
selection and zero intervention with assists disabled.

Run on the connected development machine:

```text
cargo fmt --all -- --check
cargo test -p graphon_behavior vehicle
```

These are controller-level tests, not track-level vehicle dynamics
acceptance measurements. Full-vehicle acceptance should include a
moving chassis with angular inertia, mixed-friction surfaces and
quantitative stopping distance, yaw correction and lap stability
measurements.

## Physical model limitations

The control algorithms are simplified continuous pressure/torque
controllers evaluated at fixed-step frequency. There is no separate
hydraulic pressure simulator, thermal brake fade, engine inertia
constraint solver, individual ABS valve cycle or robust torque-vectoring
centre differential. Electronic aids should be tuned on the actual
chassis and tire coefficients, and checked under variable frame rates.
