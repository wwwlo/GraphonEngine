---
name: terrain-topic
description: Меш-терраин (тайлы/LOD/бейк/пикинг): состояние, ловушки, гэпы (консолидация памяти 11-14)
metadata:
  type: project
---

# Терраин

Консолидировано 2026-11-14 из 4 файлов памяти. Блоки — по исходным файлам.

### mesh-terrain-implementation
- Статус: закоммичено 2fb2838 2026-11-03; перепроверка 11-04: сплатов/.geterrain НЕТ; scatter теперь работает через GPU procedural tiles (`test_terrain`), `.geterrain` по-прежнему нет
- Суть: меш-терраин: graphon_render::terrain (HeightGrid new/max_corner/height/normal, build_tile, LOD-блоки декимация 2×, юбки закрывают щели разноуровневых соседей), бин terrain_bake (PNG16/EXR → тайлы .gem + скелет .ges: группа+дети, физика static+mesh, Jolt heightfield НЕ используется), пикинг переведён на MeshAsset.bvh (фолбэк брутфорс), смоук terrain_smoke (тайлы в artifacts/), demo assets/terrains/demo_hills + test_terrain.ges. Рендер-ядро не тронуто — тайлы обычные меши. terrain.rs=537 строк, terrain_bake.rs=330; материалы assets/materials/terrain/Ground.gmat + terrain.blend (6badabc).
- Ловушки:
  - `SceneGroup::default()` (derive) даёт scale=[0,0,0] — задавать ВСЕ поля (struct-update от demo-объектов тащит чужой scale/rot)
  - `desc.res - 1 >> level` — приоритет >> выше −: скобки ((res−1)>>k)+1
  - Скриншот-бин: демо-орбита (r≈9.5) + FAR=80 константой — большие сцены «пустые»; снимать GRAPHON_EYE/GRAPHON_LOOK в пределах 80 м
  - Луч вертикально вниз точно на угол тайла (шов 4 соседей) — не покрыт смоками; пикинг бить во внутренние точки
  - test_terrain.ges: 14 узлов на ОДНОЙ позиции — НЕ баг (геометрия разнесена вершинными оффсетами из Blender); не «чинить»
  - Смоки правят test_terrain.ges: id перегенерированы + дельта ~+22.9,−24.6 (след APV-этапа 3) — перед коммитом решить нужность и откатить .meta (mtime-шум)
  - Дальше: стриминг, сплат-слои, scatter, .geterrain-дескриптор

### terrain-implementation-options-research
- Статус: research 2026-11-03
- Суть: классы: 1) heightmap+регулярная сетка+сплаты (классика; минус — нет вертикальных стен/пещер), 2) LOD: geomipmapping устарел, CDLOD стандарт open-world (quadtree по дистанции, морфинг в VS, швов нет by construction), geometry clipmaps, hardware tessellation (мода 2010-х), mesh shaders/Nanite (UE 5.5+), 3) воксели (dense/SVO/marching cubes, Transvoxel стыковка), 4) процедурная генерация (FBM+domain warping+эрозия, куб-сфера, camera-relative), 5) стриминг/RVT.
- Для GE: wgpu без тесселяции/mesh-шейдеров → путь (а) CPU CDLOD+морфинг VS или (б) compute-генерация в storage+indirect; старт = heightmap+сплаты (ложится на SG-материалы и Jolt heightfield); главная боль чанк-LOD — юбки/швы (CDLOD+морфинг убирает); формат — .geterrain со ссылкой на heightmap.
- Ловушки: —

### terrain-sg-uv-zero-diagnosis
- Статус: диагноз 2026-11-11 (вторая сессия; вывод первой «виновато альбедо» был неверен)
- Суть: «SG-сглаживание нормалей не работает» на test_terrain.ges — виноват ПОДфасетный _Terrain.004 (базовая оболочка x −240..428, z −218..473): split-нормали граней в .blend/.glb/.gem — 11145 пар на bitwise-позициях, совпадают 15%, max расхождение 128.9°; остальные 13 тайлов (.005–.017) сварены и гладкие (flat-corners 0–11%). Фикс без кода: ImportSettings.smooth_normals — чекбокс «Сгладить нормали» в браузере → «Применить и реимпорт»; smooth_normals() (mesh.rs:1044): сварка по bitwise-позициям, кластер <60° (SMOOTH_LINK_COS), усреднение, тангенты пересчёт (gltf.rs:160); включено в assets/meshes/Terrain/terrain.blend.meta (смена отпечатка asset_ids.rs:202 устаряет .gem).
- Ловушки:
  - byte-diff двух материалов ≠ гладкость меша (gbuffer1≡plain доказывает лишь идентичность шейдинга); фасеты искать seam-тестом нормалей на совпадающих позициях или видами normal_world/normal_tangent (mode 27, debug_override.wgsl — голый in.normal)
  - UV (TEXCOORD_0) отсутствуют у части тайлов, а не у всех; также отсутствуют два normal map → сплат-текстуры на этих тайлах сэмплят один тексель (средний цвет), warn в load.rs; фикс контентный: развёртка в Blender или трипланар (sg46), см. docs/PERSISTENT_GPU_INSTANCE_DATABASE.md
  - Методика: screenshot-бин GRAPHON_SCENE/EYE/LOOK/VIEWS=27, CWD=корень; закладка 1 test_terrain.ges: free_cam pos (78.73, 4.02, −58.10), yaw −5.4164, pitch −0.5852; .gem: блоки 32 Б (fourcc u32, algo u8, pad3, offset/unc/comp u64), LZ4=lz4_flex с u32-префиксом нежатого размера, IDX8/IDX16, нормали октаэдр i16

### tile-blend-vertex-height-material
- Статус: создан 2026-10-25; дозамыка рёбер 10-26 (uncommitted); генератор удалён
- Суть: assets/materials/Tile/tile_blend.gsg/.gmat: height-based blend UE-стиль `f=smoothstep(0.5−sharp, 0.5+sharp, w+(h_top−h_base)·height_influence)`, w=saturate(luminance(vertex.rgb)·weight_scale), высоты = АЛЬФА-каналы альбедо (Quixel); лерп albedo/rough/metal, нормали лерп+normalize, uv_scale vec2 4×4. 6 ParamTexture; data-карты (MaskMap/нормали) в ЛИНЕЙНОЙ data-библиотеке — нода pow(x,2.2) обхода sRGB нейтрализована (value 1.0, no-op). Рёбра: 44→0 albedo, 45→1 rough, 46→2 metal, 48→4 normal (до 10-26 в surface-output id 49 шла только сырая нормаль 15→4 — альбедо/rough/metal существовали, но не были подключены); A/B тени 557851 px. Назначение: drag .gmat на объект; вес = vertex paint (COLOR_0), без покраски = чистый Concrete.
- Ловушки:
  - Swizzle-маски ТОЛЬКО xyzw (не rgba); рёбра ИНДЕКСАМИ портов SgEdge{from_node,from_port,to_node,to_port}; ParamTexture выходы 0=rgb/1=альфа; SurfaceOutput входы 0 base_color/1 rough/2 metal/3 emissive/4 normal
  - Scalar-порты унифицируются по связи (сплат до vec3) — vec3-лерп работает
  - Построение графа кодом по образцу shader_graph/tests.rs (хелперы n/e); проверка до записи: template_for(SgKind::Surface)→fragment_source→validate_wgsl

### footsteps-by-vertex-paint-2026-11-30
- Реализовано и закоммичено `040ed929c` (2026-11-30): отдельная splat/weight-текстура для звуков внутри тайла не нужна. Ground author ID → короткий targeted LOD0 CPU-BVH raycast → triangle + barycentric → интерполяция RGBA `[12..16]` → нормализованные веса → доминирующий канал project `vertex_surfaces` → клипы. Submesh binding имеет приоритет над paint, затем object/material/asset/project fallback. Физический coarsest LOD/COLS используется только как опора, не как источник surface.
- Белый sentinel проверяется по трём исходным вершинам до интерполяции, иначе f32 bary ошибочно даёт равные веса первому каналу. Короткая/длинная палитра читается fail-safe до RGBA. Действует гистерезис переключения 0.1; отключённые/скрытые сущности не озвучиваются.
- Brush presets включают Paint и влияют также на визуальные RGB/альфу материала — для cutout/прозрачных материалов нужна осторожность. См. [[gameplay-topic]].

## ОТКРЫТО

- Терраин: сплатов/.geterrain нет; scatter идёт через GPU procedural tiles; per-surface materials (surfaces=2) не поддерживаются (fail-open при `surface[0] > 1`), биом-заполнения нет. Дальше — стриминг, сплат-слои, .geterrain-дескриптор.
- terrain-sg-uv-zero: TEXCOORD_0 отсутствует у части тайлов и двух normal map — сплаты на них сэмплят средний цвет; фикс контентный (развёртка в Blender или трипланар SG46).
- tile-blend: дозамыка рёбер 10-26 uncommitted; запуск генератора удалён.
