# Screen-space Contact Shadows (этапы 1–2)

Опциональная полноразмерная R8Unorm маска видимости направленного света, без аппаратного RT. Настройки вложены в существующий ShadowSettings, поэтому проходят через .ges, World, RenderPrefs, RenderSnapshot без второго источника истины. Старые сцены по умолчанию выключены. Пример секции settings.shadows.contact (остальные поля shadows оставлять без изменений):

```yaml
contact:
  enabled: true
  ray_length: 0.5
  max_distance: 30.0
  thickness: 0.02
  normal_bias: 0.005
  intensity: 1.0
  max_steps: 24
```

Длины в метрах; max_steps ограничен 1..128. Грязные параметры санитизируются перед загрузкой GPU. Используется актуальная непрозрачная глубина, не merged glass. Perspective-correct DDA с ограниченным бюджетом, slab intersection и аналитическим уточнением первого пересечения, normal/ray bias и затухание по дистанции/краям. Ортографическая проекция поддерживается отдельно.

Маска трассируется в начале shadow_taa; после CSM march/blur объединяется MIN blending с shadow_vis до штатного resolve. Выключение или отсутствие солнца очищает маску белым без трассировки. Настройки контактных теней включены в ключ сброса существующей истории. Форматы нормалей и ресайз пересоздают привязки. Существующий render graph не меняет порядок стадий: это два подпрохода shadow_taa, использующие его зависимости. GPU timestamps имеют отдельные имена.

Ограничения этапов 1–2: только солнце и непрозрачная геометрия, видимая в depth; ограниченный бюджет может пропускать тонкие окклюдеры; без независимого denoise/Hi-Z, per-light масок, RT fallback, UI, специальных нод SG и отдельного debug view. Контактная маска использует текущую CSM history, не отдельную temporal историю. Для проверки включить настройку в тестовой .ges и сравнить итоговый HDR/кадр с OFF при одинаковых условиях; проверить перспективу, ортокамеру, смену размера и формата нормалей. Реальные GPU-результаты не утверждаются без прогона.

## Этап 3

Отдельные RG32Float MIN/MAX пирамиды для opaque depth (contact) и merged depth (SSR). Пустые ячейки имеют min > max; power-of-two padding сохраняет края нечётных размеров. GTAO/occlusion MIN pyramid не меняется. Иерархический обход пропускает непересекающиеся интервалы, спускается до mip 0 и уточняет slab hit; короткие лучи или hierarchical: false используют DDA. Сборка пирамид выполняется перед потребителями, только при активном эффекте. GPU-проверка и замеры ещё необходимы.

## Этап 4
GPU выбирает до четырёх point/spot lights на пиксель из текущего clustered light list, используя оценку прямого вклада, конус и радиус; при равенстве — меньший индекс. RGBA16Uint хранит (индекс+1, UNORM8 visibility) в каждом канале. Lookup по индексу, не по рангу, невыбранные источники получают 1. Маска не переиспользуется между кадрами. В built-in deferred и SSS учитывается MIN с атласом источника, даже без солнца.

```yaml
# In settings.shadows.contact, besides stage 1 parameters:
hierarchical: true
max_local_lights: 4
local_overrides:
  - id: 42
    strength: 0.5
    length_scale: 2.0
```

ID — стабильный ID ноды света; до MAX_POINT_LIGHTS (32) индивидуальных переопределений; нулевой strength отключает контактные тени света. cast_shadows должен быть true. Все остальные источники наследуют глобальные параметры. Forward/custom SG остаются этапами 5/7; Area Light отсутствует в текущей модели источников. Независимая temporal-история — этап 6. GPU smoke не подтверждён.

Memory/performance tradeoff: two padded RG32Float hierarchies are allocated at the current internal size; at 1920×1080 these use about 85.3 MiB together, plus about 15.8 MiB for RGBA16Uint local visibility. Lazy allocation and compact hierarchy layouts are deferred to stage 9. New tests cover odd edges and scene override round-trip; no completed GPU test yet.

## Этап 5
Opaque forward (including generated surface variants) uses the same local visibility lookup as deferred and SSS. Depth/normal/alpha are already filled by the corresponding G-buffer pass; capture cameras bind a neutral integer texture. CSM TAA now writes dedicated csm_hist_a/b; final shadow_hist_a/b remains the existing consumer ABI and receives MIN(CSM resolved, contact visibility) after CSM TAA. This avoids contact feedback into CSM and preserves sun visibility for existing free-light graphs. With no sun the final sun mask is white. Opaque depth includes pre-light material passes; geometry writing depth only after lighting (transparent/fade mismatches, late particles/material passes) cannot cast contact shadows in that frame. Cast Shadows=false is honored through the G-buffer object-hash exclusion list described below. Transparent receiver tracing remains a limitation. Imported free deferred-light graphs bind the resolved local contact mask through the engine resource registry; early free-compute graphs cannot read it. Dedicated Shader Graph nodes are stage 7.

## Этап 6
Half-resolution (ceil-divided) raw sun/local masks, full-resolution geometry-aware bilateral upsampling, separate R8 sun / RGBA16Uint local / RGBA32Uint geometry ping-pong history. Geometry stores device depth, octahedral world normal, full object mask, frame stamp. Velocity reprojects current to prior pixel; previous-camera depth prediction, normal and mask tests reject disocclusion, frame stamp rejects skipped frames. History clamp uses only compatible 3×3 raw taps and matches local light by index; the ordered persistent scene IDs and light transforms/configurations are hashed on CPU, so reordering or light movement resets history instead of crossing IDs. History alpha increases with speed. DDA uses the existing blue-noise tile plus frame phase when temporal is enabled; exact Hi-Z traversal is not jittered. Defaults temporal: true, spatial: true; spatial false uses nearest compatible raw tap (still edge-aware), temporal false uses current-only. Thin geometry with no compatible raw sample stays neutral. CSM accumulation is separate and final visibility remains MIN. Full/quarter trace choices, adaptive budgets and memory optimization are stage 9. GPU testing and image quality confirmation pending.

### Caster filtering and integration review
Mesh instance Cast Shadows=false is honored at exact depth hits using a sorted list of non-caster object hashes; the existing 24-bit G-buffer ID contract remains unchanged. Hash collisions favor casting, and depth-hidden casters cannot be recovered (screen-space limitation). Changing the exclusion list resets contact history. Stage 6 adds about 103 MiB at 1080p for full-resolution history, additional raw half-size masks and CSM history; optimization/lazy allocation is still required. A/B smoke on animated, transparent and multipass materials remains unverified.

## Stage 7 — Shader Graph
Contact Shadow Attenuation (world, index): index -1 selects sun; 0..31 selects the current punctual-light slot. Missing lights, outside-screen positions and capture/early/shadow variants return 1. It is a custom-lighting node for opaque surfaces: deferred uses the existing late custom-indirect redraw, forward uses current visibility. Shadow Attenuation combines CSM and sun contact in those live variants; legacy early-only graphs remain atlas-only unless a late node is connected. Alpha/depth/vertex must not depend on a late visibility node. Late redraw replaces color, not G-buffer attributes; use the node in custom lighting/emissive, not as a material deformation input. Built-in PBR already combines contact visibility automatically. Captures bind neutral textures. The free deferred resource registry also exposes sg_contact_sun and local_contact_mask. No additional sampler is required. GPU validation pending.

## Stage 8 — Hybrid contact shadows
Opt in with contact.hybrid: true and the triangle RT backend. A screen-space hit terminates the ray; only unresolved rays invoke the shared triangle any-hit query, including off-screen/near-plane exits. Query range is the short per-light contact length, limited by light distance and normal bias; RT_SHADOW_MASK honors cast_shadows, shared material candidate evaluation handles supported alpha/hashed cutout. Uses existing hardware ray query dispatch if native scene is ready, otherwise software triangle traversal. No proxy approximation is substituted for missing triangle geometry. The hybrid pipelines are lazily compiled/cached and prewarmed only when requested. RT scene preparation runs even if other RT effects are off; history invalidates on backend switch. Fallback has binary any-hit visibility with camera-distance fade; per-hit distance fade is not evaluated. This is branch-gated fragment fallback, not a separately compacted indirect GPU queue; queue compaction, budgets and timing remain unverified. Missing RT materials/geometry inherit the existing triangle RT limitations. GPU testing pending.

## Stages 9–10 — Quality and editor
Trace resolution is selectable with trace_divisor: 1, 2 or 4; default 2. Optional adaptive_steps limits DDA/Hi-Z work according to projected length and receiver distance. Full-resolution bilateral reconstruction retains the consumer ABI. Raw masks, contact MIN/MAX hierarchy and temporal history allocate only when active and are released when disabled or no eligible lights remain. Hi-Z off uses a 1x1 placeholder. Fixed consumer textures still need a neutral clear and CSM combine each frame; SSR hierarchy is independent. World > Shadows contains quality presets, all global parameters, reset and undo. The contact sun visibility texture is registered for render-pipeline readback. The individual RT queue and indirect dispatch are implemented in the follow-up below. Automatic frame-time quality selection remains pending; GPU timings are not assumed. 

GPU tile classification: one 8×8 workgroup tests the representative opaque depth for each raw pixel. Nonempty tiles are compacted to a storage list with an atomic indirect instance count. Both raster and hybrid use six-vertex indirect tile draws; no CPU readback or fullscreen ray launches for sky-only tiles. Cleared raw masks remain neutral outside tiles. This stage originally compacted tiles only. The follow-up below also compacts individual missed rays and removes fragment RT.

Debug views: Shadows > ContactSun / ContactLocal (mode 67/68, no change to older numeric modes). Local view shows minimum visibility across selected light IDs. `GRAPHON_CONTACT_SMOKE=1 cargo run -p graphon_app --bin point_shadow_smoke` exercises full/half/quarter, sun/local visibility and disabled neutral output. Existing point shadow smoke remains the default.

## Hybrid RT wavefront queue
The screen tile pass encodes eligible misses only (sun R16Uint value 256, local packed bit 15); hits and ineligible receivers never enter the RT queue. The compute classifier compacts individual (pixel, light slot) IDs using a workgroup prefix reservation and one global atomic reservation per nonempty workgroup. Each bounded batch reserves space for all five potential rays per pixel, so it cannot truncate misses. The GPU builds dispatch arguments from the actual count; a separate indirect buffer avoids storage/indirect aliasing. A shared triangle any-hit compute pipeline traces only queued misses (native ray query when ready, software otherwise), with unique output texels in five R32Uint array layers. The filter substitutes those visibility bytes before spatial/temporal reconstruction and strips the miss flag; screen-only mode never reads the dummy RT output. Queue allocation is lazy and recreated on hybrid, extent or resource changes. No CPU readback or per-pixel fragment RT remains. This queue uses the graphics command encoder in the default path, or a dedicated Vulkan compute queue in the native async path described below.

Validation on RTX 4070 Ti / Vulkan: `cargo fmt --all -- --check` passed; `cargo test -p graphon_render --lib`: 869 passed, 0 failed, 4 ignored. `GRAPHON_CONTACT_SMOKE=1 GRAPHON_CONTACT_HYBRID=1 cargo run -p graphon_app --bin point_shadow_smoke` passed with both default software-only device and `GRAPHON_CONTACT_HARDWARE=1` experimental ray-query-enabled device. Both runs reported 2,249 additional shadowed sun pixels and 4,397 local pixels compared with screen-only, exercised full/half/quarter and neutral output after disabling. The hardware smoke now requires the native ray-query feature and a populated native TLAS (three live instances in this scene); it fails rather than accepting an unsupported device or a zero-instance software fallback. The software run checks that there are no native instances.

### Contact RT benchmark (RTX 4070 Ti, Vulkan, driver 581.80)

Set `GRAPHON_CONTACT_SMOKE=1`, `GRAPHON_CONTACT_HYBRID=1`, `GRAPHON_CONTACT_BENCH=1`; run `cargo run -p graphon_app --bin point_shadow_smoke` with `GRAPHON_CONTACT_HARDWARE=0` and again with `GRAPHON_CONTACT_HARDWARE=1`. The benchmark uses a 1280 × 720 frame, half-resolution contact tracing, disabled contact temporal accumulation, 16 warm-up and 60 measured frames per mode. GPU timestamps report the median of each measured pass; frame timing includes CPU encoding, submit and GPU completion.

| Mode | Software contact GPU sum p50 (ms) | Hardware contact GPU sum p50 (ms) |
| --- | ---: | ---: |
| Off | 0.0102 | 0.0102 |
| Screen | 0.3944 | 0.4066 |
| Hybrid | 0.4657 | 0.4616 |

| Hybrid pass | Software GPU p50 (ms) | Hardware GPU p50 (ms) |
| --- | ---: | ---: |
| Ray compaction | 0.0100 | 0.0100 |
| Indirect trace | 0.0542 | 0.0391 |

Indirect trace time decreased by 27.9% in this scene (1.39x). The contact sum is only the sum of timestamped contact passes, not complete GPU frame time. The separate device runs have different off-mode frame baselines, so their total frame times are not a controlled contact-only speedup. Exact queued-ray count is not read back.

### Physical Vulkan compute queue (opt-in)

Enable `GRAPHON_ASYNC_COMPUTE=1` and `GRAPHON_CONTACT_ASYNC=1` before starting the editor. For hardware triangle ray queries also set `GRAPHON_HARDWARE_RT=1` and select the triangle backend plus hybrid contact shadows. Device creation now requests both hardware RT and the dedicated compute family in a single request; if unavailable it retains the graphics fallback. Contact async is off by default. Debug/non-Final views, noncanonical stages, free compute graphs and manually disabled prerequisite stages retain the graphics path.

The native schedule uses the existing Vulkan compute-only family (shared with SSAO, not a third queue):

- D0 graphics prefix: RT scene preparation (BLAS/TLAS), GBuffer, depth hierarchy, screen contact traces and raw masks.
- C0 compute: SSAO plus individual ray compaction, GPU indirect argument generation and ray-query dispatch. Waits for D0 using its timeline value.
- D1 graphics: independent SAO/CSM shadow march, blur and CSM accumulation, environment and probe work.
- D2 graphics tail: reads shared per-ray visibility, automatically joins C0, filters contact shadows, combines with CSM before deferred lighting.

Raw masks, per-ray visibility, queue buffers, contact parameters, RT arena and native primitive map, material arrays are shared across families. Raw render-attachment masks are initialized on graphics before compute encoding, including after divisor or target changes. Native AS backing storage uses concurrent sharing when dedicated compute is present. The vendored core orders AS submissions conservatively device-wide (including BLAS rebuilds, TLAS updates and compaction copies) and keeps referenced BLAS alive until the consuming submission completes. This is safe ordering but not a per-AS read/write scheduler; it can serialize otherwise independent AS operations.

GPU smoke commands:

```powershell
$env:WGPU_BACKEND = 'vulkan'
$env:GRAPHON_ASYNC_COMPUTE = '1'
cargo run -p graphon_app --bin ray_query_hardware_smoke
$env:GRAPHON_CONTACT_ASYNC_SMOKE = '1'
$env:GRAPHON_CONTACT_HYBRID = '1'
$env:GRAPHON_CONTACT_HARDWARE = '1'
cargo run -p graphon_app --bin point_shadow_smoke
$env:GRAPHON_CONTACT_HARDWARE = '0'
cargo run -p graphon_app --bin point_shadow_smoke
```

The AS smoke submits 12 builds/queries without CPU waits or explicit interqueue dependencies, mixing BLAS rebuilds and TLAS-only updates. The contact smoke asserts physical compute submission and actual RT-pass placement, asserts a populated native TLAS for hardware runs, and compares raw full-resolution sun/local masks byte-for-byte on the same device for divisors 1/2/4/2 with moving geometry. It benchmarks 16 warmup and 60 measured half-resolution frames per mode (SSAO on the native queue in both modes; only contact RT placement changes). End-to-end frame latency includes encoding, submit and GPU completion, not a dedicated compute timestamp. GPU overlap duration is not measured by this smoke; native compute timestamps are not yet integrated with the graphics profiler.

#### Native queue validation results

RTX 4070 Ti / Vulkan / NVIDIA 581.80, 1280 × 720, 16 warmup + 60 sampled frames per mode. Both hardware and software tests passed all four byte-exact contact mask comparisons; hardware AS query/refit tests passed 8/8 and 6/6, and the 12 cross-queue builds/queries passed with no explicit waits. The final source compiled and passed `cargo fmt --all -- --check`. The renderer library suite on the preceding implementation passed 869 tests, 0 failures, 4 ignored.

| RT backend | Graphics RT p50 (ms) | Physical RT p50 (ms) | Graphics RT p95 (ms) | Physical RT p95 (ms) |
| --- | ---: | ---: | ---: | ---: |
| Hardware | 16.5113 | 15.8989 | 17.6133 | 16.7998 |
| Software | 28.6215 | 28.6202 | 31.4380 | 29.5659 |

Hardware frame latency fell 3.71% at p50 and 4.62% at p95 in this run. Software p50 was effectively unchanged. The results are scene- and driver-specific; retain opt-in until larger workloads and cross-driver validation have been measured. Logs: `logs/hardware_as_async.log`, `logs/contact_async_final_1.log`, `logs/contact_async_final_0.log`.
