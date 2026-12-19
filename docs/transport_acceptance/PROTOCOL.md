# Transport reuse: reproducible GPU acceptance

Build locally in Debug: `cargo build --locked -p graphon_app --bin transport_scene_probe -j 12`. Start in the repository root without inherited `GRAPHON_*`/`TRANSPORT_*` overrides. No scene assets are edited. Use a new output directory per experiment.

```powershell
# Linear quality, fallback/invalidations and sampled-link diagnostics.
./scripts/transport_ab.ps1 -Scene cornell -Change occluder -Diagnostics -Feature gi -Trials 1 -Out artifacts/gi-occluder
py -3 scripts/transport_report.py artifacts/gi-occluder
py -3 scripts/transport_verify.py artifacts/gi-occluder gi

# Quantitative whole-frame and trace-stage timing with sample diagnostics off.
./scripts/transport_ab.ps1 -Scene terrain -Feature gi -Trials 3 -Warmup 8 -Frames 16 -Out artifacts/gi-terrain
py -3 scripts/transport_report.py artifacts/gi-terrain
```

- **Scenes:** `terrain` uses the full authored `test_terrain.ges`, unmodified material bindings, fixed camera, 1280×720. The 320×180 synthetic fixture `cornell` selects proxy indirect GI and faces the open side of the authored Cornell scene. `cornell-tri` instead selects software triangles and adds a second local light to exercise the exact segment mask path. `cornell-volume` adds an authored heterogeneous volume graph. Do not equate any synthetic result with terrain or with a hardware RT backend.
- **Modes:** `-Feature gi|visibility|volume|combined` switches only the requested subsystems in separate processes using the same executable, authored scene, shader set, viewport, matrices, lighting state, RNG frame sequence and material setup. Inputs are hashed before every launch. The runner alternates order by trial. No sorting/ranking of noisy unpaired samples as if they were independent timed trials.
- **GPU clock:** separate timestamps bracket all submitted commands of each frame; `frames.csv` excludes warm-up. `passes.csv` consumes resolved query labels from the same submitted frame after the GPU wait; one-off record/invalidation passes are not attributed to the next frame. The older v2 preflight used the previous-frame report and omitted the final frame's stage reports. For tuned GI count both `pathtrace trace` and `transport link publish`; whole-frame timestamps also include the bucket-clear command before the publish timestamp. The probe drains each frame for attribution; this is serialized offscreen GPU timing, not editor FPS or CPU throughput. Time the production path with diagnostics OFF. Keep trial-level medians/P95 and a matched exact-off run per trial. Unstable clocks, alternate performance bands or an inactive cache are **not** an optimization result.
- **Memory:** logical suffix bytes are the actual GPU allocation beyond the raw PT buffer, not total driver allocation. The Windows runner separately samples WDDM process-dedicated usage *after* timed rendering and before capture allocation (performance runs only). WDDM may pool/round; absent samples remain blank, not zero.
- **Quality:** a diagnostics run captures the linear raw PT sample **before** temporal/spatial filtering, resolved PT, pre-tonemap light/fogged, G-buffer and display output at three matched frame indices. Raw.xyz is the contemporaneous estimator, not a noiseless ground truth. Report signed bias, absolute MAE, RMSE, relative L2, P95 pixel error and maximum. Approximate hits must also be examined *only over hit pixels*; a tiny hit fraction can hide artifacts in full-frame averages. Do not treat a matching tonemapped PNG as linear PT equality.
- **Mutations:** `light`, `occluder`, `sky`, `cut`: same authored camera/state until midpoint in both arms. First changed frame must not use a stale link; subsequent frames may reuse refreshed links. `medium|thick|zero|dynamic|shadow` exercise the volume fixture; use `scripts/validate_volume_transport.py` for direct, replay, and rejection evidence. Rendered fogged output alone does not prove a cache hit.
- **Counters:** raw alpha in the diagnostic-enabled GI arm is a class, not opacity: 0 background in these fixtures, 1 fresh trace while history is eligible, 2 accepted link, 3 unavailable history (including visible receivers in a completely bypassed scene). A hit can replace at most the tail of one of four rays and still requires first-contact validation; never report hit-pixel fraction as the fraction of all rays eliminated. Visibility-only tests require passing the independent positive traversal/mask gate in addition to output equality.

Do not enable a path by default based on this protocol alone. Report the measured workload, raw errors, actual activity and supported/unsupported cases.
