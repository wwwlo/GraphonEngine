# Ambient Cube: Hybrid placement, visibility and six-lobe irradiance

The opt-in Hybrid + Ambient Cube path retains screen-space detail. It is not a new SSRTGI backend or a replacement for the existing default. The update and receiver use the published P0.4/P0.5 exact terrain+analytic scene arena. Cached variants can additionally sample the matching generation-validated R16Float clipmap. A missing page is never free space.

### Which point emits each probe's rays?

Trilinear weights and toroidal tags stay anchored to the absolute 1/2/4 m world grids. Test the anchor first; if unavailable, try offsets +Y, −Y, +X, −X, +Z, −Z at 3/8 of the spacing. All candidates remain inside the original cell. The first valid candidate becomes the origin for the radiance rays and the visibility segments. If none are valid, the probe supplies no light.

A positive unsigned clearance witness larger than 11 mm plus reconstruction error allows omission of the distance-to-triangles test, **not** of the height/sign test. The exact column rejects underground heightfield points and ambiguous points beneath known sheets. A true hole with no blocking surface is not filled. An invalid tile rejects the candidate; cold, stale or absent clip pages use the conservative tile field and exact micro-BVH refinement. Analytic spheres, including grass proxies, and OBBs still block near/inside placement. They have not been removed to improve coverage.

The probe stride is unchanged at 160 bytes: tag (absolute XYZ and epoch), flags, eight candidate IDs, six linear RGB faces. In flags.x the lower 8 bits are the occupied octants; bits 8–10 encode the offset in the order above (0 = anchor). flags.y saturates at 9 (overflow, first 8 valid); flags.z is a terminal rejection (1 sphere, 2 box, 3 stack safety, 4 terrain/invalid tile, 5 invalid incident batch). flags.w is the integration pass, 0…4. Face order is +X/−X/+Y/−Y/+Z/−Z. Terminal or wrong-epoch probes are never sampled.

### Radiance and visibility

Each update workgroup estimates six cosine-weighted irradiances **E/π** from the same 64 antipodally paired, equal-solid-angle directions. Four differently rotated batches give 256 directions per saturated probe, not six individual axis rays. Each direction makes one bounded shared closest-hit call when its range exceeds the normal 1 cm minimum; normal, exact primitive/triangle, material and emitted/direct light are consumed from that winner. Shadow/NEE rays test distinct light segments. A verified miss samples the sky. A malformed query or non-finite result invalidates the probe instead of silently turning into sky, black light, or a biased partial hemisphere.

Candidate bounds cover the complete anchor-centred interpolation support, which also encloses every relocated origin. Empty octants are a geometric certificate for the anchor. Relocated probes test every potentially occupied direction; their old octants are not reused. Try the first eight candidates even on overflow. A blocker rejects immediately; an overflowing list whose tested entries are clear **does not** prove visibility. That case checks a bounded, mixed Hybrid ray and accepts only a verified miss. Exact triangles have no receiver exemption. The receiver endpoint is open by one FP32 step (no blanket distance bias). For a cached analytic OBB only, a narrow same-facing, entering-face tolerance accepts tiny depth reconstruction errors when the endpoint is still inside that box. The overflow traversal is deliberately stricter and may discard such a donor rather than leak light.

Before donor enumeration, an in-range Hybrid receiver can reject **all** donor links at once if an exact retained sphere strictly contains the receiver. Every current usable probe was placed outside every such sphere. Starting outside and ending inside forces the segment through its boundary before the endpoint. The proof shrinks the radius by max(1 mm, coordinate/size-scaled FP32 margin). Tangency, unknown or borderline positions grant no rejection. The mixed-BVH point walk ignores boxes/terrain as blockers, uses at most 96 node visits and a 16-entry stack (stackless for threaded trees). Budget/stack exhaustion declines the shortcut; ordinary segment visibility still runs. This performs at most one point lookup per receiver, none in the Near zone or outside all cascade supports. No sphere, visibility limit, SSRTGI ray, irradiance, or probe data is removed.

SSRTGI Near has zero cube weight. Its existing 2 m smoothstep, cascade edge taper, receiving normal orientation, trilinear support, and geometric confidence determine far weight. Hybrid additionally fades partially integrated donors using passes/4; only full weight bypasses per-pixel SSRTGI. Probe radiance is mixed **once** in E/π space, not substituted for individual ray radiance. RGB and YCoCg use the same receiver/update code.

### Measurement contract

`GRAPHON_SSRTGI_AUDIT=ambient-cube` is a diagnostic frame: receiver flag, first accepted cascade, final weight, donor count. For exact saved SSRTGI work use `ambient-hybrid-routes` (page 13): actual launched rays, screen hits, Hybrid world callbacks, and skipped configured SSRTGI rays at the full-weight early return. A half-float intermediate weight rounded to 1 is **not** evidence of skipping. Pages 10–12 retain their original P0.5 no-cache traversal accounting. Use clean frames for timings. Source-level toggles, filled page counts, and geometric probe residency alone are not proof that a receiver used a probe.

Hardware regression: `cargo test -p graphon_render --lib hybrid_probe_relocates_and_preserves_a_thin_wall -- --ignored --nocapture`. The test uses a real Vulkan adapter and directly reads the compute output, not presentation timing. Scene/performance acceptance is reported separately.

### RTX 4070 Ti / Vulkan regression evidence

- Before relocation, the 4 mm wall fixture produced an unusable centre (reason 2); afterwards the donor moved +0.375 m in X, stayed visible on its own side only, and a near-grazing segment which passed through an adjacent box face still counted as blocked.
- Across 256 actual directions all 18 components agreed with an independent CPU wall/sky oracle. Maximum absolute error: 0.0000002384. +X was (0.18720, 0.26423, 0.39446); −X was (2, 0, 0). A fifth submitted visit left all 160 probe bytes unchanged. An invalid material table did not publish sky.
- The first eight candidates missed while a ninth sphere blocked an intersecting link and a receiver inside it. A clear oblique link was accepted.
- Real triangle source, cold then partially resident R16Float clipmap: the deep point remained rejected, its shallower neighbour moved up, a hole remained usable, and the point above the surface was usable. Positive unsigned witnesses were observed both underground and above. A real triangle 50 µm before the receiver blocked the link; 50 µm after the receiver did not.

- In a mixed scene a retained sphere continued to expel the probe and block the receiver segment even when the real resident clipmap certified positive terrain clearance inside that sphere.

Raw output: `target/ambient-hybrid-shader/combined-final.log`. Test binary SHA-256: `62aa637240a902d94f26c9abf97fec62ef9fd89ba9bfc2017d82697abe83d6fd`. These are correctness tests, not FPS measurements.

### Why the strict sphere-interior shortcut exists

In the terrain camera readback, 10,738 far receivers had 9,180 receiver positions with any eligible grid link. All 9,180 were more than 1 mm inside at least one retained sphere. Visibility had been correctly zero, but testing each donor still incurred real GPU time. An independent point-walk replay of the exact published BVH found all 9,180 sphere certificates: 24/37/85 visited nodes at p50/p95/maximum; maximum pending stack count 10. Finding a containing sphere among the first eight stored donor IDs alone would only prove at most 2,861 of these receivers. The new bounded point query accelerates this rejection; it does not change the geometry or the no-leak decision. These figures are from this camera, not a guarantee of other scene coverage.

The strict-sphere hardware fixture ran against the normal, near-first (fractional link) and threaded (escape link) BVH layouts. A point 2 mm inside passed the certificate. Tangent, exterior, 0.5 mm inside, AABB-only and OBB-only points did not. The positive downstream irradiance/visibility fixtures remained unchanged. Raw: `target/ambient-hybrid-shader/fast-enclosed-physical.log`, test executable SHA-256 `d569e33081f639d80dbd22ced1cf2f982e4d3d116132d3f74e003381ddf3a741`.
