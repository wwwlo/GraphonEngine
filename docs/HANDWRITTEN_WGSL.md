# Рукописные .wgsl-шейдеры GraphonEngine: архитектура и примеры (SG16)

Версия 1.0 · 2026-10-04. Договор валидации — `crates/graphon_render/src/shader_code.rs`
(модульная дока), краткая сводка — `docs/SHADER_GRAPH.md` §8b. Этот документ —
как УСТРАИВАТЬ рукописный шейдер: секции файла, разделение vertex/fragment
и других частей, рецепты и ловушки WGSL.

## 1. Модель: один файл = один класс

Рукописный .wgsl — полный файл по контракту одного из пяти классов
(как движковые bloom.wgsl/gtao.wgsl). Класс опознаётся по entry-пойнтам:

| Класс | Обязательные entry | Выход фрагмента | Назначение |
|---|---|---|---|
| Surface | `vs_mesh` + `vs_mesh_skinned` + `fs_gbuffer` | 7 MRT gbuffer | непрозрачные материалы |
| MaterialPass | `vs_mesh` + `vs_mesh_skinned` + `fs_material_pass` | 1×vec4 (v1 raw) | geometry-only; fullscreen/MRT/reads — через узловой `.gsg` |
| Glass | `vs_glass` + `fs_glass` | 1×RGBA16F | прозрачные (color replace) |
| Post | `fs_post` (`vs_fullscreen` из common) | 1×RGBA16F | цепочка пост-стека |
| Compute | `cs_main` @workgroup_size(8,8,1) | storage-запись | стек сцены (вместо GTAO) |

Пользовательских include нет — `#import` понимает только три модуля движка
(`common`/`objects`/`proxies`). Общий код между СВОИМИ шейдерами — копирование
(или в будущем общий модуль в `SHADER_MODULES`). Файлы с маркерами
`//%SG_BEGIN%` — экспорты шейдер-графа, как raw не работают (их путь —
«Импорт как граф», SG14).

## 2. Анатомия файла: секционный порядок

Порядок один во всех примерах (`assets/shader_graphs/examples/`) и стартерах
(`shaders/starter_*.wgsl`) — читается сверху вниз как спецификация:

```wgsl
// 1. Шапка: что делает, как подключить, на что смотреть.
#import "common.wgsl"      // frame/post/vs_fullscreen + хелперы
#import "objects.wgsl"     // struct Object (surface/glass)

// 2. Бинды — ТОЧНО слоты лейаута своего класса (таблицы ниже).
@group(1) @binding(0) var<storage, read> instances: array<Object>;
...

// 3. Свои константы (без магических чисел).
const WAVE_AMPLITUDE = 0.05;

// 4. Свои функции уровня модуля: hash/noise/wave/... — fn внутри тела
//    фрагмента объявлять нельзя, всё наружу.

// 5. Вершинная часть: structs VsIn/VsOut + общая fn + два entry
//    (entry-пойнты WGSL запрещает вызывать — общий код во внешней fn).
//    Канон входа меша: pos@0, normal@1, uv@2, tangent@3, color@6 (П4
//    vertex paint, vec4 — читать необязательно; loc4/5 — скин).

// 6. Фрагментная часть: struct выхода + entry, контрактные выходы.
```

## 3. Разделение обязанностей: vertex vs fragment

| В вершинную часть | Во фрагментную |
|---|---|
| смещение геометрии (волны, ветер, детализация) | альбедо/roughness/metalness/emissive |
| нормали, которые МЕНЯЮТСЯ геометрией (аналитический градиент смещения) | нормали поверхности (карты, процедур) — в surface через контракт графа не попадают: raw пишет MRT сам |
| силуэт/тесселяция эффектов | френель, шум, текстурирование (текстурные тапы — здесь) |
| расчёты на вершину ради экономии (fog-фактор, world-pos) | всё попиксельное |

Нормали после смещения считай в vertex (аналитически или конечными
разностями функции высоты) — попиксельные dpdx по смещённой геометрии дают
фасетки. Пример аналитики — `example_water_surface.wgsl::wave_normal`.

**Память на инстанс:** `object.albedo.rgb`, `object.params` (x roughness,
y metalness, z emissive-фактор), `object.params2.y` (ior, glass),
`object.info.w` (слой альбедо-текстуры, 0 = «нет»), `object.info.y`
(база палитры скиннинга), `object.model/prev_model/normal_mat`.
Время — `frame.params.x` (секунды), near/far — `frame.misc.xy`.

## 4. Другие части: post и compute

**Post** — экранное пространство, вход `VsOut { uv }` (текстурные, y вниз).
Цепочка идёт ДО тонмапа/DoF/bloom — работай в линейном HDR-домене:
мультипликативные и аддитивные операции, никаких `clamp(0,1)` (зажмёт
композит). Разрешение кадра — `vec2f(textureDimensions(scene_color))`.
Реконструкция мира по пикселю: `world_pos(uv, depth)` из common.

**Compute** — полный экран воркгруппами 8×8 (размер фиксирован диспетчем,
`validate_shader_code` проверяет). Сэмплеров нет: только `textureLoad`/
`textureStore`, mip-пирамида читается `textureLoad` вручную. `chain_in`/
`chain_out` — пинг-понг стека; **первому графу стека chain_in не определён** —
начинай с глубины/gbuffer или ставь свой граф вторым. Последний граф пишет
`rt.ssao` (1 = чисто): непустой стек заменяет built-in GTAO целиком.
За экраном — обязательный clamp по `textureDimensions`.

## 5. Слоты биндов (валидация не пропустит чужие)

Group(0) у surface/glass/post — `bgl_frame`: b0 `frame` (uniform), b1
`point_lights: array<PointLight,32>` (uniform), b2 битмаски света (storage),
b3 `material_tex` (D2Array), b4 `material_sampler`, b5 `post` (PostParams).
В шаблоне Glass выборка неба при промахе луча использует дополнительный
`@group(0) @binding(96)` — uniform из 16 `vec4f` (256 байт) с параметрами
Луны, звёзд и атмосферного пропускания. Для рукописного Glass объявление
необязательно. Набор разрешённых пользовательских `#import` не меняется.

У compute group(0) пользовательский контракт по-прежнему включает только b0/b1/b5. Внутренний слот b3 в `bgl_frame` и `bgl_frame_compute` занят картой пропускания облаков.

Group(1) — свой BGL класса:

| Класс | b0 | b1 | b2 | b3 | b4 | b5 | b6 | b7 |
|---|---|---|---|---|---|---|---|---|
| Surface (`bgl_geometry_sg`) | instances | cull² | skin_mats | sg_params² | — | — | shadow_atlas | shadow_sampler |
| Glass (`bgl_glass_sg`) | instances | cull² | scene_color | g_depth | linear_sampler | sg_params² | | |
| Post (`bgl_sg_post`) | scene_color | g_depth | linear_sampler | material_tex | sg_params² | | | |
| Compute (`bgl_sg_compute`) | g_depth | g_normal_rough | g_depth_pyramid | chain_in | chain_out³ | sg_params² | | |

² динамический offset · ³ storage rgba8unorm, write. У Surface дополнительно
b24 — атлас точечных теней, b25 — `prev_skin_mats` (палитра прошлого кадра
для скелетного velocity), b26/b27 — APV table/SH для ручного diffuse GI,
b28 — `texture_cube_array<f32>` reflection-проб, b29 — их uniform params
(16 × 112 байт). Полные таблицы с типами —
`shader_code::expected_binds`; declare-меньше допустимо (лейаут разрешает
неиспользуемые), declare-лишнее — ошибка валидации.

**Тени в surface (raw):** атлас живёт в слотах g1b6/b7 — объяви их сам и
скопируй сниппет `sg_custom_shadow` из `SG_SHADOW_DECLS`
(`crates/graphon_render/src/shader_graph.rs`): `cascade_index`/`cascade_tile`/
`frame.csm` из common. Нужен только для КАСТОМНОГО света (shading model
1/2 в gbuffer2.b) — стандартный deferred-свет читает атлас сам.

## 6. Рецепты

- **Текстура материала:** слой в `object.info.w`; сэмпл безусловно,
  вес ветки — `select`: `let tex = textureSample(...); albedo = mix(a, a*tex.rgb, select(0.0, 1.0, layer > 0));`
- **Трипланар:** `example_triplanar_surface.wgsl` — три безусловных тапа,
  веса `pow(abs(n), k)`.
- **Процедурный шум:** целочисленные хэши (`hash21` в примере воды);
  sin-хэши плывут между GPU и ломаются на больших координатах.
- **Screen-UV в post:** `in.uv` уже текстурные; для пиксельных эффектов
  `uv * vec2f(textureDimensions(scene_color))`.
- **Мир из глубины (post/compute):** `linear_depth(d)`, `view_pos(uv, d)`,
  `world_pos(uv, d)` — common; NDC z ∈ [0,1], никакого `depth*2-1`.
- **Смоки без GUI:** `GRAPHON_SHADER_GRAPH=<.wgsl>` (всем инстансам),
  `GRAPHON_POST_GRAPH=<.wgsl>`, `GRAPHON_COMPUTE_STACK=<.wgsl>` + bin/screenshot.

## 7. Ловушки WGSL (проверено на этом репо)

1. `textureSample`/`dpdx` в divergent control flow — ошибка валидации.
   Тапай безусловно, ветку эмулируй `select`/весом.
2. `select(false, true, cond)` — порядок аргументов обратный чтению.
3. Зарезервированные слова: `smooth`, `target`, `set` и др. — имена локалей
   не пути (`smooth` поймал тест на примере воды).
4. Присваивания свизлингом запрещены: `v.xy = ...` — нет; собирай
   `vecNf(...)` или используй `var`.
5. Нет неявных преобразований: `f32(i)`, `vec2f(p)`, суффиксы `u`/`i`.
6. `dpdy` знак перевёрнут относительно GL (y-вниз экран).
7. `%` — остаток с усечением, не GLSL `mod` (для отрицательных расходится).
8. Целочисленные varying — `@interpolate(flat)` (obj в vertex-выходе).
9. `vec3` выравнен на 16 в uniform/storage — свои uniform-структуры пакуй
   четвёрками (иначе проверка размера не пропустит).
10. compute: `workgroupBarrier` только в uniform flow; дискепанс
    `textureSampleLevel(…, 0.0)` вместо `textureSample` вне фрагмента.
11. naga 30 НЕ проверяет uniformity фрагментных производных/неявных LOD:
    `textureSample`/`textureSampleBias`/`dpdx`/`dpdy`/`fwidth` нельзя
    ставить под неоднородный `if`/`switch` вручную. Для шейдер-графов это
    проверяет кодоген ноды `Branch` (`SgError::BranchFlowForbidden`); в
    рукописном WGSL следи сам — безусловный сэмпл до ветвления либо явный
    `textureSampleLevel`/`textureSampleGrad`/`textureLoad`.

## 8. Бюджет производительности (из практики движка)

FBM ≤ 6 октав · шум/детализация — считай в vertex, если можно · тапы
scene_color в post — ≤ 4 на эффект · compute 2D-воркгруппы — 8×8 ·
зерно/дизеринг перед 8-битным выводом — композит уже делает.

## 9. Индекс примеров и стартеров

| Файл | Класс | Демонстрирует |
|---|---|---|
| `shaders/starter_surface.wgsl` | surface | минимальный каркас, 7 MRT |
| `shaders/starter_material_pass.wgsl` | material pass | один color target, mesh-входы |
| `shaders/starter_glass.wgsl` | glass | forward-прозрачный каркас |
| `shaders/starter_post.wgsl` | post | минимальный пост-каркас |
| `shaders/starter_compute.wgsl` | compute | минимальный compute-каркас |
| `assets/shader_graphs/examples/example_water_surface.wgsl` | surface | ВЕРШИННАЯ часть: волны + аналитические нормали; френель, шум |
| `assets/shader_graphs/examples/example_triplanar_surface.wgsl` | surface | ФРАГМЕНТНАЯ часть: трипланар, сетка-фолбэк |
| `assets/shader_graphs/examples/example_scanlines_post.wgsl` | post | CA, сканлайны, виньетка, зерно |
| `assets/shader_graphs/examples/example_depth_fade_compute.wgsl` | compute | глубина, затухание, цепочка стека |

Примеры валидируются тестом `shader_code::tests::repo_examples_validate`
(класс в имени файла обязан совпасть с опознанным). Создание своего:
браузер → контекст-меню папки → «Новый рукописный шейдер ▸».

### SSS profile attachment

Surface fragments now have an additional `@location(6) sss_profile: vec4u` output (RGBA32Uint).
Handwritten shaders should explicitly initialize this output on every return:
`out.sss_profile = vec4u(0u);` for a surface without a custom profile, or
`pack_sss_profile(weight, color, radius, thickness, custom_diffuse)` from common.wgsl.
Legacy six-output shaders are still accepted by the source validator, but do not
guarantee initialization of the seventh attachment when overlapping other geometry.
Update those shaders before using them with SSS. The starter and bundled examples
have been updated.

Directional relief self-shadowing uses the spare upper half of `sss_profile.w`;
it does not change the attachment format, dielectric F0, or ambient occlusion.
To publish relief visibility, write
`with_relief_visibility(pack_sss_profile(...), visibility)` (0 occluded,
1 visible). A visibility of 1 leaves the entire profile bit-identical. Cleared
profiles and existing packed profiles both mean fully visible. The lower half
of `.w` still holds the HDR blue channel of custom diffuse. Only built-in
directional lighting consumes this visibility; custom lighting must apply the
node's visibility to its own directional term.

### Логические слои материалов

В исходнике сохранены пары binding Color/Data для Frame (3/6), Shadow (4/9
или 3/9) и Post/Sky (3/5). При подготовке пайплайна Naga определяет роль
глобальной `texture_2d_array<f32>` по типу и привязке. Движок переносит её в
слот физического пула. Номера runtime приведены в
[NATIVE_GPU_TEXTURE_SAMPLING.md](NATIVE_GPU_TEXTURE_SAMPLING.md).

Аргумент слоя в `textureSample*`, `textureGather` и `textureLoad` для материал-текстуры
задаёт логический ID. Координаты и mip относятся к выбранной физической текстуре.
Передавать ресурс через параметры обычных WGSL-функций можно без передачи явного
флага Color/Data и без обращения к глобальной переменной из тела функции:

```wgsl
fn fetch_texel(t: texture_2d_array<f32>, id: i32, pos: vec2i) -> vec4f {
    return textureLoad(t, pos, id, 0);
}
// Внутри entry point:
// let albedo = fetch_texel(material_tex, color_id, pos);
// let mask = fetch_texel(material_data_tex, data_id, pos);
```

В материальных пайплайнах Frame, Shadow и Post/Sky каждый вызов специализируется
по ролям его **фактических аргументов**, в том числе через вложенные функции. Если
в этот же helper передать обычную (не material) текстуру, её слой остаётся обычным
слоем WGSL, не логическим ID. Тип и имя аргумента сами по себе роль не задают.
Для размера/числа mip **конкретного ID** используйте `sg_material_dimensions(t, id, mip)`
и `sg_material_levels(t, id)`: обычные `textureDimensions(t)` и `textureNumLevels(t)`
остаются запросами ко всему массиву. Ограничения WGSL для константных смещений,
derivatives и классов texture/sampler не меняются.

Одинаковые комбинации аргументов переиспользуют специализацию. При превышении
лимита (256 вариантов на модуль или 2 МиБ добавленного WGSL) шейдер отклоняется
с диагностикой, а не выбирает произвольный пул. Специализация относится только к
движковым material bindings; отдельные views свободного графа и посторонние WGSL-
модули не получают роли Color/Data. На устройстве без нативных слотов используется
обычный индексируемый пул без генерации специализаций.
