---
name: shadows-topic
description: CSM/point/SG shadows — действующие инварианты и открытые улучшения
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Тени

Сжато 2026-11-29; критический пакет обновлён 2026-12-02.

## Инварианты
- `ShadowSettings` в `.ges`→World→snapshot→frame: max distance/cascades/splits/atlas size/bias/soft/blur (`aca3faa`,`5f71a2e`). Debug mode numbers append-only.
- CSM fit использует 4+4 NDC corners, не zero-padded `[Vec3;8]`: мировой origin не должен раздувать cascade. Split distances обязаны оставаться монотонными.
- `cascade_split_far(3)` читает `frame.csm_splits.w`, не `frame.misc.y`: иначе SG ShadowAtten при четырёх каскадах теряет max_distance-гейт. SG UV клампится в свой tile с полутексельным inset; Repeat-сэмплер остаётся общим.
- Point atlas 4096², tiles 512², до 6 lights; linear dist/r depth. `POINT_FACE_AXES` CPU и `point_shadow_factor` WGSL должны совпадать; cluster slot — 32 bytes.
- Point mesh/skinned/SG/particle VS возвращает настоящий clip position без ручного `clip.w<=0`; точную дистанцию после интерполяции world пишут отдельные `fs_point_shadow`/`fs_sg_point_shadow`/`fs_particles_point_shadow` через `@frag_depth`. `sel` в `bgl_shadow_vp` b1 и `bgl_shadow_sg_vp` b2 должен быть `VERTEX_FRAGMENT`.
- `shadow_cull` стартует с `INITIAL_SHADOW_SLOT_CAPACITY=1024`, но растёт независимо по mesh_count и фактическому Σ `shadow_mesh_slots`; `section_base` монотонен без старого `.min().max(prev+1)`. Whole-mesh fallback не использовать для секций: он смешивает alpha-материалы и усиливает LIST_CAP.
- `ensure_shadow_cull_capacity` обязан идти ДО upload `point_face_ids`/VP: ensure может пересоздать буферы и bind groups. Независимый review поймал однокадровый нулевой `sel` при обратном порядке; исправлено.
- Теневой SG `build_shadow_geometry_sg_group` биндит `GRAPH_SLOT_BYTES=1024`, один 256-словный slot, не полный cull-list 64 КиБ. Обычные geometry/glass groups сохраняют 64 КиБ.
- SG alpha shadows `4f7ef6a`; free SG graphs могут идти default shadow pipeline без graph codegen — хвост.
- Дубли CPU↔WGSL (`POINT_ATLAS_STEP`, `MAX_VOLUMES`, `ARGS_STRIDE`, `LIST_CAP`) — риск молчаливого расхождения, обновлять парой и тестом.

## Particle casters (2026-12-01)
- `cast_shadows` включает cutout CSM и point-shadow для built-in и Particle SG; порог общий с depth-write `alpha_cutoff`, default OFF. Shadow graph редуцируется только до alpha, soft/coverage/lighting не применяются. `Screen Position` получает отдельный main-camera `camera_pos`; Particle `DepthFade` читает `g_depth` основной камеры (`bgl_particles` b2). При активном caster с DepthFade ранние `tessellate → depth_prepass → fade_depth_copy` выполняются до CSM/point-shadow.
- Pipeline layout `[bgl_shadow_sg_vp, bgl_particles]`. Для point face group0 требует `point_face_offset(face,0)` в b2 `sel`, иначе второй+ огонь читает позицию/радиус первого. Upload/getter используют `mesh_count.max(1)` для particle-only сцены.
- Caster runs фильтруются по видимости, не-Distortion и `cast_shadows`; глобальная color-сортировка не меняется. Extended `vfx_smoke` проверяет CSM A/B и два point light с разными позицией/радиусом.

## Критический пакет 2026-12-02 — реализован, uncommitted
- Исправлены OOB после 1024 секций, SG binding начиная со slot 65, point depth/clipping и четвёртый CSM split. Добавлены unit/source/golden регрессии и обновлены `docs/RENDER_PIPELINE.md`, `docs/SHADER_GRAPH.md`.
- `point_shadow_smoke` содержит длинный кастер через плоскость грани и `GRAPHON_SHADOW_STRESS=1`: 9×129=1161 section slots и 66 SG shadow-бакетов. SG-часть сохраняет 16-mesh library, чтобы capacity==mesh_count и старое 64-КиБ окно действительно не проходило; синтетические кастеры вне camera pass, но внутри point radius.
- Проверено: `graphon_render` 793 passed/4 ignored; app shadow 7 passed; debug `cargo build`, fmt, clippy renderer lib и point smoke зелёные. `--all-targets` блокируют старые unrelated `approx_constant` в gsgdump/mesh/sao.
- GPU: point A/B probe 0.700, control 1.000, seam probes 0.876/0.957; stress без validation errors; Particle SG VFX и Custom Lighting `max_distance=40`, splits 4/8.6/18.4/40 зелёные. Артефакты `point_shadow_on/off.png`, `vfx_smoke_particle_sg_extended.png`, `phase1_final.png`.
- Коммит не выполнялся. Существующие пользовательские assets не входят в пакет; smoke-side-effect `test_fx.ges.meta` возвращён, см. [[running-editor-dirties-meta]].

## Открытые дефекты после критического пакета
- **Planar:** uniform всегда сообщает 2 каскада, хотя при world `cascades=1` строится один; пасс рисует 2 тайла. Гейт `planar_shadow` не совпадает с условной подготовкой по `planar.enabled/debug_view` — скрытая работа на stale/zero данных.
- **Point radius:** VP/sel клампят `radius.max(0.05)`, lighting uniform и `point_shadow_factor` используют сырой radius; при `<0.05` запись и сравнение глубины в разных шкалах.
- **YAML robustness:** `ShadowSettings::sanitized` при `cascade_size=0` выполняет u32 `0-1`: debug panic при загрузке `.ges`, release получает 128.
- **Fog:** `fog_scatter.wgsl` CSM tap не проверяет shadow max_distance и не клампит jitter в tile; ClampToEdge спасает только край атласа.
- **Alpha parity:** built-in shadow режет alpha лишь при `cutoff>0 && layer>0`; view учитывает vertex alpha без layer и depth-fade. Теневой силуэт расходится для layer=0 vertex-alpha и Mesh blend/DepthFade.
- **Perf:** `shadows_enabled=false` гасит только shading multiplier, но CSM/point/cull/march/TAA продолжают работать. SG-кастеры рисуются во все каскады/грани без per-volume cull. `shadow_cull` near plane `row(3)+row(2)` использует GL-конвенцию вместо NDC z[0,1], поэтому near-cull консервативно неэффективен.
- Дополнительно: particles не получают тени и их point-caster billboard зависит от камеры; SG Custom Lighting использует жёсткий один tap вместо `shadow_vis`; point selection не отфильтровывает intensity=0/radius<=0; shadow TAA history не сбрасывается при исчезновении солнца; `shadow_key` не включает `near_pad`/sun direction.
- Dynamic shadow_cull теперь ограничен физическими `max_buffer_size`/storage limits GPU; патологически большие библиотеки требуют отдельного явного поведения, не молчаливого whole-fallback.
- **Не повторять как дефекты:** `shadow_march half_tex` корректно удерживает bilinear footprint в tile; PCSS `offset*0.5` — перевод tile→atlas UV и даёт правильный мировой радиус `gap*soft`. Возможный 2× заниженный slope-bias `world_step` требует отдельной проверки.

## Открыто / улучшения
- `test_terrain.ges near_pad=256` — компенсация исправленного NDC corners bug; кандидат сбросить 16–32 с visual smoke.
- Debug ShadowAtlas: рамка XY slice каскада предложена, не реализована.
- SG free graph shadow codegen.
- Кандидаты без реализации: atlas 8192, rotating dither+shadow TAA point lights, SDSM splits, Far Shadow analogue. Static shadow cache отложен из-за TAA.


## Contact Shadows — этапы 1–2 (2026-12-06)
- `ShadowSettings.contact` → существующий scene/world/snapshot контракт; default OFF. Отдельная R8Unorm маска и MIN-композит в `shadow_taa`. Поддерживается направленный свет. Документ: [CONTACT_SHADOWS.md](../docs/CONTACT_SHADOWS.md).
- GPU smoke и сборка ещё не подтверждены. Hi-Z, локальный свет, независимый temporal, Shader Graph, RT и UI — следующие этапы.

## Contact Shadows stages 3–4
- Separate opaque/merged MIN/MAX hierarchies and GPU-ranked point/spot visibility in deferred/SSS. Fixed four-entry per-pixel ID/visibility mask, stable-ID configuration overrides. CI/GPU validation pending; forward/SG and other stages remain open.

## Contact Shadows stages 5–6
- Opaque forward and deferred/SSS use local visibility; neutral captures; independent CSM and contact history; sorted non-caster object hashes; half-resolution raw + bilateral/temporal resolve with depth, normal, ID, velocity, frame stamp, per-light matching. GPU verification pending; late depth writers and dedicated SG nodes remain limitations.

## Contact Shadows stages 7–8
- ContactShadowAtten node (world, index=-1 sun), late deferred/forward read current masks, early/caster/captures neutral. Existing ShadowAtten combines contact in live variants. Hybrid opt-in uses existing triangle/native RT on screen misses, no separate compact queue; GPU verification pending.

## Contact Shadows stages 9–10
- Quality divisor 1/2/4, optional projected-length budget, lazy contact history/hierarchy, neutral consumer masks and World inspector controls. GPU compact queue and automatic timing feedback not yet implemented.

- GPU 8×8 raw tile classification + compact active tiles and indirect draw shared by sun/local and hybrid. Per-ray RT queue remains pending.

- Hybrid contact RT now uses individual screen-miss compaction, bounded GPU batches, GPU-generated indirect dispatch and per-slot result array before filtering (no fragment RT). Reuses shared hardware/software any-hit.

- GPU validation RTX 4070 Ti/Vulkan: screen+compact queue Software BVH and hardware-ray-query-enabled device smoke both exit 0; 869 render tests passed, 4 ignored, fmt check passed. Native TLAS population and perf not separately measured.

## Обновление 2026-12-18
- Contact Shadows: этапы 1–10 и hybrid wavefront валидированы на RTX 4070 Ti, byte-exact маски, 869 тестов (docs/CONTACT_SHADOWS.md §Validation). Tile 8×8 compute-компакция, компакция отдельных miss-лучей, GPU indirect dispatch, 5 слоёв R32Uint, без fragment RT; async — `GRAPHON_ASYNC_COMPUTE=1` + `GRAPHON_CONTACT_ASYNC=1`.
- VGSF: `shadow_moments` с PrevFrame внутри `shadow_taa`, à-trous, R8 CSM resolve, contact combine; блок `dithering` независим от `denoiser`; strict camera resolve владеет temporal (docs/SHADOW_DENOISER.md). Открыты forward-node, alpha-hash, displacement, multi-light, CSM seam и semaphore-wait тесты; end-to-end speedup не доказан.
