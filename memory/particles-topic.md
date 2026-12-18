---
name: particles-topic
description: Система частиц GE — VFX, Particle SG 1–6, quality hashed alpha, depth/shadow/motion/TAA контракты
metadata:
  node_type: memory
  type: project
  originSessionId: sess_fabd0102-c085-45c8-ac78-f2931ab7cee3
---

# Система частиц

## Текущее состояние (2026-12-04, этапы 1–6 и particle hashed alpha закоммичены `943c25ed`)
Демо — `assets/scenes/particle_vfx.ges`, GPU A/B — `cargo run -p graphon_app --bin vfx_smoke`, артефакты `artifacts/vfx_smoke_*.png`. Flame использует `bonfire_flame_1.png` (4×4, additive); Smoke — `smoke1.png`, `smoke1_nmap.png` и RG flow; HotAir — `hot_air_seq.png` и скалярную маску.

- GPU-запись частицы — 112 Б / 28 f32: текущие параметры плюс `prev_pos` и предыдущие мировые оси квада. Оси запечены CPU с прошлыми size/rotation/stretch/camera basis, поэтому сортировка не требует стабильного particle id. Stretch использует планарную проекцию скорости, как VS.
- Параметры системы — **80 Б / 20 f32**, максимум 16 систем. Первые 16 f32: слои/анимация/flags и `depth_write`, `cast_shadows`, `motion_vectors`, `alpha_cutoff`; пятый vec4 `hashing`, x=`alpha_hashed`. Обычные opt-in флаги default OFF и не сериализуются.
- Alpha и additive без графов/variants идут одним instanced-draw с premultiplied `One / OneMinusSrcAlpha`; additive выводит alpha=0. Прозрачность мешей теперь глобально сортированная плюс Weighted Blended OIT с resolve `forward_transparency_resolve` до TAA; в редакторе есть override `TransparencyMode` (10940bec, ccbb2125; docs/RENDER_PIPELINE.md). Скрытые системы продолжают симуляцию.
- Flipbook — atlas-safe level 0 + inset; flow использует фазы `lifetime_t` и `lifetime_t+0.5` с triangular crossfade. Distortion идёт после `volumetric_fog`, до `forward_transparent`, через grab `fogged → scene_color`; собственный attachment не сэмплируется.
- `.gecv` предзагружаются через `World::load_particle_curve_assets`; общий `ParticleParams::for_each_curve_asset` обслуживает preload и инспектор.

## Particle Shader Graph (этапы 1–6)
- `GesParticles.material` — опциональная `GesRef` на `.gmat` с `.gsg kind: particle`; `.gsm` не использовать. None, потерянный или неподходящий граф → built-in. Непустые texture/normal слоты материала заменяют inline, пустые сохраняют текстуры ноды.
- `Particle Output`: `color=0`, `alpha=1`, далее append-only tangent-space `normal`, `lighting`, экранный `distortion`, `coverage`. Неподключённая normal берёт inline normal-карту; неподключённые lighting/distortion следуют итоговой normal; `coverage` умножается на soft-depth.
- Входы: Particle Color/Lifetime/UV/Flow/World Normal, UV/Time, Screen Position, Sun/Ambient, math, baked/param textures и DepthFade. Object/mesh, Scene Color, point-light/probe-ноды, vertex stage и raw particle WGSL запрещены. Particle varyings входят в nonuniform analysis для Branch.
- `ensure_particle_variants` собирает color, Distortion, depth, merged-depth, motion, hashed и CSM/point-shadow pipelines. Ошибка shadow-редукции оставляет built-in shadow, но не отменяет валидный color. Per-system SG pages — `graph_params_buffer`, `bgl_particles` b4 dynamic offset; color/Distortion сохраняют глобальный back-to-front runs.
- В `particles_shadow.wgsl` граф редуцируется только до alpha. `Screen Position` читает отдельный `camera_pos` основной камеры; `DepthFade` читает main-camera `g_depth` через `bgl_particles` b2. Активный caster с DepthFade форсирует ранние `depth_prepass` + `fade_depth_copy` до CSM/point-shadow, поэтому depth текущего кадра, а не прошлого. Встроенная albedo-альфа hashed использует mip-floor; произвольные texture samples в пользовательском SG остаются ответственностью графа.
- В «Параметры → Рендер» есть `.gmat` picker с DnD/undo и диагностика. Generic `.gmat.alpha_hashed/alpha_cutoff/fade_distance` particle extract не переносит: источник истины для particle hashed — системный `ParticleParams`.

## Depth, shadows и motion
- Перед color всегда копия `rt.depth → depth_fade` для любой видимой системы, включая distortion-only. `g_depth=depth_fade`, поэтому depth-write частицы не читают собственный attachment.
- `depth_write` включает cutout-запись в `rt.depth` и поздний depth-only проход в `depth_merged` с Load после стекла. SSR/GI ретроактивно не меняются; DOF/debug получают объединённую глубину.
- `motion_vectors` пишет NDC-дельту из текущего/prev clip. Velocity attachment присутствует всегда, pipelines без motion имеют write mask NONE. Distortion не пишет depth/velocity/mask.
- CSM/point shadows — opt-in; обычный путь cutout по `alpha_cutoff`, hashed — общий world hash/mip-floor. Soft/coverage/lighting в тенях не применяются, поэтому силуэт тени может быть плотнее view при soft/coverage<1. Point VS сохраняет настоящий clip position, FS пишет `length(world-light)/radius` через `@frag_depth`; `sel` виден fragment и выбирается по `point_face_offset`.

## Quality hashed alpha для Alpha-частиц (реализовано 2026-12-04, закоммичено `943c25ed`)
- Переиспользуется `shaders/alpha_hash.wgsl`: статический мировой scaled two-octave IGN `hashed_alpha_keep` и `alpha_cut_lod`; второго механизма нет. Общий mesh depth prepass на частицы не распространялся — их там не было.
- `ParticleParams.alpha_hashed` действует только при `blend: alpha`, default false и опускается в YAML. Для Alpha производно включает `depth_write` и `motion_vectors`; Additive/Distortion игнорируют флаг. При смене blend с Alpha инспектор очищает скрытый флаг, чтобы он не остался в YAML и не включился неожиданно позже.
- Main `ParticleVsOut` получил world varying. Hash применяется после particle color, SG alpha/coverage и soft/DepthFade. Выживший фрагмент возвращает `(color.rgb, 1)` — повторное premultiply на исходную alpha давало бы двойное ослабление. Все samples/derivatives выполняются до discard.
- Color/depth/motion/merged-depth делят `particle_fragment_color`. Dedicated hashed depth+motion pipeline имеет targets `gi_applied`, `velocity`, `rt.mask`; пишет velocity и `MASK_BIT_ALPHA_HASH` только у выживших фрагментов. Остальные pipelines имеют mask write NONE.
- Семантика mask: выживший бинарный фрагмент — новый передний surface и заменяет ID/post/forward-биты фона на bit30; отброшенный сохраняет фон через Load. `taa.wgsl` не менялся: relax уже работает по current OR previous bit30.
- UI — «Дизеринг альфы» в «Параметрах» только для Alpha; depth/motion disabled с объясняющими tooltip при активном hashed, cutoff скрыт. Undo использует общий entity edit.

## Проверки и оставшиеся ограничения
- `GRAPHON_PARTICLE_HASHED=1` — отдельный hashed smoke: автоматические depth/motion, TAA off/on, temporal mean против Alpha blend, velocity/depth A/B, caster on/off и **hashed-shadow против cutoff-shadow**, CSM+добавленный point light. С `GRAPHON_PARTICLE_SG=1` тот же сценарий идёт через SG. PNG — `artifacts/vfx_smoke_particle_hashed_*.png` и `vfx_smoke_particle_sg_hashed_*.png`.
- Финальные метрики: built-in static TAA `0.003/255`, temporal mean vs Alpha `2.120/255`; SG `0.011/255` и `2.163/255`. Default, SG basic/extended, оба particle hashed и mesh `hashed_alpha_smoke` зелёные. Particle SG 18 тестов, app particles 33, WGSL/topology/serde/UI dock+floating, debug build, fmt и clippy libs+vfx зелёные.
- Review закрыл mask semantics, скрытый UI-флаг и недостаточный shadow A/B. A/B diff сам по себе доказывает наличие эффекта, не правильность знака; финальные PNG просмотрены. TAA-off сохраняет ожидаемое видимое зерно.
- `clippy --all-targets` больше не блокирует `approx_constant`: в `crates/` его нет (grep пуст). Живой редактор вручную не запускался.
- Normal lighting по-прежнему sun+hemi либо custom graph, не полный PBR/point-light path. Random/Custom и Mesh particles не добавлены.
- `assets/scenes/test_terrain.ges(.meta)` и чужие правки `particle_vfx.ges` не откатывать. См. [[running-editor-dirties-meta]].

Связано: [[sg-topic]], [[render-core-topic]], [[shadows-topic]], [[taa-postfx-topic]], [[materials-topic]], [[editor-ui-topic]], [[verify-render-bugs-on-final-image]], [[code-review-after-stage]].
