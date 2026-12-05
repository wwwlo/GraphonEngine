# Шейдер-графы GraphonEngine (этапы SG1–SG17)

Версия 0.4.4 · 2026-10-29

Узловые шейдер-графы как ассеты `.gsg`, компилируемые в WGSL на лету.
Классы включают **surface** (поверхность GBuffer), **glass** (forward-пасс
прозрачных), **post** (fullscreen-эффекты до тонмапа), **particle**
(цвет/альфа billboard-частиц) и **material-pass** (проход многопроходного
материала, см. `docs/MATERIAL_PASSES.md`).

## 1. Модель

- Граф — чистый dataflow-DAG (пул-модель, без exec-линий); типы портов:
  `f32/vec2/vec3/vec4`. Скаляр на векторном входе сплатится.
- Узлы и портовые таблицы — `crates/graphon_render/src/shader_graph.rs`;
  выходных нод ровно одна (`surface_output` / `glass_output` / `post_output` /
  `particle-output` / `material-pass-output` и выходы остальных классов).
- Файл `.gsg` — YAML (`serde_yaml_ng`), канонический писатель (узлы по id,
  рёбра отсортированы, параметры по имени) — byte-stable диффы, как у
  `.ges`. Формат v2 (SG8): секция `params` — именованные параметры графа.
  Sidecar `.meta` (uid, kind: ShaderGraph). Демо-ассеты:
  `assets/shader_graphs/*.gsg`, регенерация —
  `cargo run --bin gsgdump -p graphon_render`.

## 1a. Параметры графа (SG8/SG9) и статы (SG11b)

- `params:` — таблица `SgParam { name, default, is_static }`; значение —
  untagged: число / RGBA-массив / путь текстуры. Узлы `param-scalar`,
  `param-color`, `param-texture` читают значения из uniform-страницы кадра
  (`sg_params.data[i]`, строка = позиция имени в сортированной таблице;
  лимит 16).
- Значения НЕ структурны: `ShaderGraph::structure_key` (хэш варианта)
  обнуляет дефолты динамики — смена значения/дефолта не перекомпилирует
  вариант (паттерн UE preshader). Текстурные параметры резолвятся в слои
  при extract — смена текстуры без перекомпиляции.
- Оверрайды материала (SG9): `material.sg_params` в `MeshInstance` /
  `params:` в `.ges` (только отличия — Unigine .mat / UE MaterialInstance).
  extract мержит дефолты ← оверрайды; ключ страницы группирует дро-слоты
  (одинаковые значения → один draw). Кэш страниц — `World.sg_param_cache`.
- Статические параметры (SG11b, `static: true` в .gsg / чекбокс «стат» в
  панели): значение — ЧАСТЬ СТРУКТУРЫ (`structure_key_with`) → смена =
  честная перекомпиляция. Узел `static-switch` эмитит только живую ветку
  (мёртвый подграф не эмитится вовсе). Варианты ключуются (uid, стат-хэш)
  — `SgFrameGraph.statics`, `MaterialSnapshot.sg_statics_key`.
- UI: секция «Параметры» в панели графа (тулбар), виджеты оверрайдов в
  Details (метка «•» = переопределено, «сброс»), параметры пост-графов —
  в панели настроек под строкой цепочки (`Command::PostParams`).
- Hot-reload (SG11a): внешняя правка .gsg → вотчер → `reimport_asset`
  перезагружает граф (uid тот же), вариант перекомпилируется на следующем
  кадре; превью-шар инвалидируется.

## 2. Кодогенерация

Сшивка выражений: каждая достижимая нода — `let sg{id}_{порт} = …;` в
топологическом порядке (детерминированном по id); константы инлайнятся
литералами; валидация типов при генерации + naga (синтаксис/типы) до GPU.
Исключение — внутренний `RepeatCore` (SG12): много-стейтментная форма
(рекурсивно при вложенности, SG12-v2), эмитится как `var …_acc` + `for`
+ let'ы тела внутри (§9). Редакторская пара `Repeat Input/Output` перед
этим собирается в `RepeatCore` общим `prepare_graph` (§8).

- Surface: блок между маркерами `//%SG_BEGIN%/%SG_END%` в `mesh.wgsl`
  заменяется телом графа; блок обязан определить
  `sg_albedo/sg_rough/sg_metal/sg_emissive/sg_normal`, `n_view`
  (эпилог TBN — `shader_graph::SURFACE_EPILOGUE`, SG7b) и `sg_shading_model`
  (SG12: `0.0` — стандартный deferred-свет). Пустой граф регенерирует
  дефолтную поверхность (нормаль — геометрическая, бит-в-бит).
- Glass: те же маркеры в `glass.wgsl`, итог `sg_glass_color` (умножается
  на смесь преломления/отражения через tint) и `sg_glass_alpha` (порт
  `alpha` выхода; оживает при «Смешение = Alpha» в настройках графа).
  Нода `depth-fade` («Затухание по глубине», glass и particle): мягкий стык
  прозрачного с геометрией сцены — `smoothstep(0, distance, scene_z −
  frag_z)` по копии глубины `g_depth` (безусловный textureLoad пикселя) и
  глубине фрагмента `in.pos.z`; 0 в контакте, 1 на дистанции `distance`
  (дефолт 0.5). У particle копия — opaque `depth_fade`, поэтому depth-write
  частицы не читают собственный attachment. Подавать на `alpha` либо на
  particle `coverage`.
- Post: шаблон `post_graph.wgsl`, итог `sg_color`.
- Particle: общий блок в `particles.wgsl` обслуживает color и Distortion.
  Выход `Particle Output`: `color`, `alpha` (прежние порты 0/1), затем
  tangent-space `normal`, множитель `lighting`, экранный `distortion` и
  дополнительный `coverage`. Неподключённая normal берёт inline normal-карту;
  неподключённый lighting следует уже итоговой normal (sun+hemi либо 1 для
  unlit), а неподключённый distortion сохраняет встроенное смещение. Явно
  подключённые порты заменяют соответствующий хост-результат; coverage
  умножается на soft-depth.
  Входы — `Particle Color`, `Particle Lifetime`, `Particle UV` (atlas-safe
  flipbook), `Particle Flow` (две управляемые фазы UV + blend), `Particle World
  Normal`, обычные UV/Time, Screen Position, Sun/Ambient, math и baked/param
  текстуры. Object/mesh-входы, `Scene Color`, point-light/probe-ноды, vertex
  stage и рукописный particle WGSL не поддерживаются. Ошибка или чужой класс
  используют встроенный pipeline. Depth/shadow/motion variants включаются
  настройками particle system и обычно используют её `alpha_cutoff`; они не
  активируются неявно самим наличием графа. `alpha_hashed` у Alpha-системы —
  исключение: автоматически включает depth+motion, заменяет cutoff общим
  `hashed_alpha_keep` от мировой позиции после итоговых SG alpha/coverage и
  soft-depth, даёт бинарное покрытие и пишет mask-бит для TAA. Встроенная
  albedo-альфа и тень используют общий `alpha_cut_lod`; произвольные texture
  samples в пользовательском графе управляются самим графом. Shadow codegen редуцирует граф
  только до `alpha`. `Screen Position` в shadow-варианте читает отдельный
  `camera_pos` varying (clip-позиция основной камеры), поэтому координаты
  shadow-atlas в граф не протекают. Для Particle `DepthFade` использует тот
  же main-camera `g_depth` из `bgl_particles b2`; активный caster с таким
  графом форсирует ранний Z-prepass + копию `rt.depth_fade` до CSM/point-shadow,
  чтобы depth была из текущего кадра.

## 3. Рантайм

- Варианты пайплайнов — `FrameResources::ensure_surface_variants`:
  кэш по (uid, hash графа); ошибка компиляции не роняет кадр — вариант
  рисуется дефолтным пайплайном, текст ошибки доступен панели.
  `identity_hash` считается app-стороной только на cache miss по ревизии
  графа/функций, статикам и версиям texture/env-библиотек; render-thread не
  канонизирует граф повторно каждый кадр.
- Surface-инстансы исключаются GPU-куллом (`params2.z` — флаг в Object),
  рисуются по CPU-спискам в хвосте cull-буфера (слоты по 256 записей,
  динамические offset'ы). При сборке camera-списков действует консервативный
  frustum + far-cull по сфере инстанса; scatter использует заранее собранную
  чанковую visibility-маску, остальные SG — per-instance сферу. Окклюзия
  применяется следом. Теневые SG-списки не фильтруются камерой. При активном planar или capture
  reflection-пробы camera-cull отключён: эти проходы используют те же бакеты
  от других камер. A/B отключения оптимизации: `GRAPHON_SCATTER_CULL=0`.
- Glass-инстансы — то же для trans-списков (forward-пасс).
- Particle-варианты собирает `ensure_particle_variants` по тому же
  identity/static-hash контракту. `.gmat` назначается particle-ноде и даёт
  shader, overrides и непустые texture/normal overrides; пустые слоты не
  стирают inline-текстуры системы. Динамические страницы занимают отдельный
  регион `graph_params_buffer` по слоту на систему (`bgl_particles` b4).
  Глобальный back-to-front массив не группируется по материалам: color и
  Distortion идут по последовательным runs и вызывают
  `draw(0..6, first_instance..end)` со своим SG params offset; без графов и
  дополнительных variants сохраняется один instanced draw. Отдельно
  компилируются opt-in cutout depth, velocity и CSM/point-shadow pipelines;
  ошибка shadow-редукции не отменяет валидный color-вариант.
- Пост-цепочка — стадия `shader_post` перед `post_composite`: ping-pong
  `post_a/post_b`, последний граф пишет выход TAA (композит не меняется);
  одиночный граф — через post_a + readback-блит.
- A/B-фототесты: `GRAPHON_SHADER_GRAPH=путь.gsg` (всем инстансам),
  `GRAPHON_POST_GRAPH=путь[,путь…]`, `GRAPHON_POST=0`.

## 5. Текстуры и нормал-карты (SG7a/SG7b)

- **Мульти-текстуры без новых биндингов**: нода `constant-texture { path }`
  — сэмпл по пути ассета («assets/textures/x.png», как у материалов). При
  сборке кадра `World::extract` переписывает клон графа в `baked-texture
  { layer }` — слой библиотеки текстур становится константой WGSL; мировая
  копия остаётся сырой. Нет пути в библиотеке — белый слой 0 + warn один
  раз. Запечённый слой входит в хэш варианта → смена слоя (или другой
  порядок слоёв в новой сессии) перекомпилирует пайплайн автоматически.
- **Normal map (screen-space TBN)**: выход `normal` (vec3 tangent-space,
  дефолт `(0,0,1)`) у `surface-output`; эпилог строит cotangent frame по
  производным (`dpdx/dpdy` мировой позиции и UV) и переводит нормаль в мир.
  `(0,0,1)` — «карты нет»: `select` возвращает геометрическую нормаль
  без изменений (select, не ветвление — деривативы требуют uniform control
  flow). Нода `sample-normal` сэмплирует слой материала с приближённой
  поправкой `pow(1/2.2)` против sRGB-декода массива. PT/GI/glass нормал-карт
  не видят (у PT свои прокси-материалы; SSRTGI читает gbuffer — выигрывает).

## 6. Редактор (SG6)

Плавающее окно «Шейдер-граф» на egui-snarl 0.12 (Ctrl+G, чекбокс в главном
окне, `GRAPHON_PANEL=shadergraph`). Правый клик по фону — палитра нод по
категориям; по ноде — удалить; константы правятся в теле ноды. Вкладка
«WGSL» — живой сгенерированный исходник с ошибками naga. Структурные правки —
в undo снапшотами YAML (`Command::ShaderGraph`, слияние цепочки по ассету).
Запись — кнопка «Сохранить» (канонический .gsg).

Кнопка **«Упорядочить»** (Ctrl+Shift+A на верхнем холсте под указателем)
использует общее с Behavior Graph ядро `graphon_behavior::arrange`: слои слева
направо, уменьшение пересечений, пин-в-пин сдвиги и разводка наложений. При
выделении ≥2 нод раскладывается только подмножество, центр масс сохраняется.
Команда работает в основном графе, открытом подграфе и теле `.gsf`; позиции
входят в отдельный несливаемый undo-шаг и сохраняются в ассете. Repeat
Input/Output раскладываются как направленная пара даже без проводов между
ними; выделение одной половины автоматически включает другую.

Назначение материалу: DnD `.gsg` из Content Browser на выделенный объект
(или строка «Граф» в Детали). Класс графа обязан совпадать с веткой рендера:
surface — непрозрачные, glass — прозрачные (чужой класс рисуется дефолтом).
Персистентность — `material.shader` в `.ges` (uid-ссылка, как у текстур).

Для частиц материал назначается в «Параметры → Рендер»: переключатель
«Встроенный / Shader Graph», picker `.gmat` со списком и DnD, кнопка
«Открыть» ведёт к актуальному `.gsg` по uid. Класс `particle` выбирается в
«Деталях» шейдер-графа; палитра допускает обычную «Текстуру (путь)» без
clamp/sampler override. Выбор режима без ассета не пишет пустую ссылку в
сцену. Неверный класс, неподдерживаемая нода и ошибка codegen/naga
показываются под picker'ом и логируются с именем системы и путём графа;
рендер при этом сохраняет встроенный fallback. Демо —
`assets/materials/demo_particle_alpha.gmat` →
`assets/shader_graphs/demo_particle_alpha.gsg`: стандартный `Particle Output`
и `smoke1.png`, эквивалентные встроенному textured alpha-пути.

## 7. Пост-стек и превью (SG7c/SG7d)

- **Пост-цепочка сцены**: `settings.post_graphs` в `.ges` — упорядоченные
  uid-ссылки на .gsg класса Post (пустая не пишется). Пополнение — ПКМ по
  тайлу .gsg → «В цепочку пост-эффектов»; состав/порядок — секция
  «Пост-эффекты» главного окна (▲/▼/✕, очистка). Undo —
  `Command::PostStack` (схлопывание подряд идущих правок списка).
- **Превью материал-шара**: тайл .gsg в браузере показывает сферу,
  отрендеренную полным конвейером на мини-Renderer'е 128² (ключ
  `sgpreview:{uid}` в PreviewStore, ≤2 кадра в секунду кадра). Тяжёлые
  стадии и TAA выключены флагами снапшота; меши — процедурная библиотека
  (сфера), текстуры — библиотека мира (запечённые слои SG7a валидны).
  Сохранение графа в панели сбрасывает кэш превью — тайл перезапрашивает.

## 8. Кастомное освещение и циклы (SG12)

Аналог Unity ShaderGraph-Custom-Lighting + Repeat-зоны: материал сам считает свет, с
доступом к данным огней кадра и теням. Демо —
`assets/shader_graphs/demo_toon.gsg` (cel-полосы, тень атласа, цикл
точечных; `GRAPHON_SHADER_GRAPH=assets/shader_graphs/demo_toon.gsg`) и
`assets/shader_graphs/cloth_custom_lighting.gsg` (ткань: Lambert, Charlie
sheen, thin-surface SSS по направлению взгляда, тени солнца/точечных).

**Подмена света.** Свет в движке отложенный, поэтому surface-граф,
посчитавший свой свет в `emissive`, обязан объявить это: новый порт
`custom_lighting` у `surface-output` (0 — стандарт; 1 — граф заменил
прямой свет; 2 — гасится и GI). Значение пишется в свободный канал
shading model `gbuffer2.b` (RGBA8 unorm хранит [0,1] — код ×0.5);
`fs_deferred_light` при ≥1 пропускает солнце/точечные/ambient, а гейт
режима 2 в `gi_apply`/`indirect_apply` гасит и непрямое (полный
Unlit-режим Unity). SSR/туман/тонмаппинг остаются (отражают уже
кастомный цвет). Прозрачные (glass) вне deferred — у glass-графа и так
полный контроль. Движковое GI поверх режима 1 отключается трюком
albedo → 0.

**Ноды освещения** (категория «Освещение», surface-шаблон; в glass/post
дают ошибку naga — биндингов там нет): `sun-direction`, `sun-color`
(радианс × интенсивность), `ambient-sky`, `ambient-ground`, `camera-pos`,
`num-point-lights`, `point-light-by-index` (pos/radius/color/dir/spot/cone —
динамическая индексация uniform `point_lights`, b1 bgl_frame; dir — ось
конуса dir_kind.xyz, spot — 0 точечный / 1 прожектор, cone — vec2 косинусов
внешнего/внутреннего конуса),
`shadow-atten` / **Shadow Attenuation** — полная raw-видимость CSM по `world + normal`
(b6/b7 `bgl_geometry_sg`). Общий с движком модуль `csm_visibility.wgsl` учитывает
normal/depth bias из настроек мира и наклон приёмника при сравнении каждого текселя.
Жёсткая тень использует PCF 2×2, мягкая — поиск блокеров и диск из 12 выборок PCF.
Сохраняются переходы каскадов, затухание по дальности и сила теней. Граф исполняется
до `shadow_vis`/TAA и использует стабильную в мировых координатах ориентацию диска. В ShadowCaster
используется neutral stub = 1 (атлас там является depth-target), так что alpha/cutout
цепочка сохраняется без feedback. Вне диапазона каскадов, включая четвёртый split из
`csm_splits.w`, или при глобально выключенных
тенях — 1),
`spot-atten` — угловое затухание прожектора по индексу огня (входы index,
l; обёртка `spot_factor` — smoothstep по косинусам конусов; у точечного
огня всегда 1),
`point-shadow-atten` — тень точечного огня по индексу (входы index, world,
n; хелпер `sg_point_shadow` — атлас граней 38d на b24 bgl_geometry_sg,
инжект `SG_POINT_SHADOW_DECLS`; сравнение глубины ручное через
material_sampler — бюджет сэмплеров фрагментной стадии 16/16 не пускает
comparison-сэмплер; логика зеркалит `point_shadow_factor`: normal-offset,
выбор грани, кламп 4 тапов в свой тайл, bias 0.004; у огня без тени
(cone.z = 0) всегда 1). Ось конуса в данных кадра — направление НА огонь
(to-light, как sun_dir): конус открывается против оси, pitch +90 светит
вниз.

**Ручной непрямой свет.** `sample-irradiance` («Sample Irradiance / Baked GI»;
входы world, normal) возвращает сырой diffuse irradiance запечённых APV:
SH L2, трилинейная выборка восьми проб, кроссфейд вольюмов и тот же масштаб
`4π`, что `probes.wgsl`; albedo умножается отдельной нодой графа. Вне вольюмов
результат чёрный. `sample-reflection-probe` (world, normal, view, roughness)
возвращает сырой radiance cube-array проб с весами сферы/бокса, box projection,
LOD по roughness и per-object Blend/Off/Simple (`object.params6.w`); BRDF,
Fresnel и AO остаются в графе. Ресурсы — b26/b27 APV и b28/b29 reflection в
`bgl_geometry_sg`, инжекты `SG_APV_DECLS`/`SG_REFLECTION_PROBE_DECLS`, общий
`material_sampler`. Это не SSRTGI/SSR: экранные данные текущего кадра ещё не
существуют в gbuffer-фазе. Realtime rolling-слот читается последним готовым
кадром, baked/custom-слоты — текущими данными; захват использует capture-safe
dummy cube. Для ручного indirect ставьте `custom_lighting = 2`, иначе движок
может добавить свой GI повторно. Для полностью ручного specular дополнительно
выключайте SSR: общий SSR сохраняется и в режиме 2. Внутри `.gsf` все входы
этих нод передавайте через `FunctionInput`: дефолты `in.world`, `geom_n`,
`frame` и `object.params` вычисляются только в теле surface-шаблона. Per-object
`object.params6.w` для reflection-пробы кодоген протягивает отдельным скрытым
аргументом, включая вложенные `.gsf`; обратный импорт не создаёт для него пин.

**Экранный непрямой свет (поздний custom-indirect проход).** `sample-screen-gi`
(«Sample Screen GI») и `sample-ssr` («Sample SSR»; вход `uv`, дефолт — экранные
UV пикселя) читают экранные данные ТЕКУЩЕГО кадра, которых в gbuffer-фазе ещё
не существует. Поэтому материал с такими нодами компилируется в два варианта:

- **Ранний (gbuffer)** — direct-only: ноды возвращают 0 (заглушки), а
  `custom_lighting` принудительно становится 1 (граф сам считает прямой свет;
  движковой direct не добавляется, чтобы ранний цвет совпадал с поздним
  пересчётом). Объект остаётся источником для SSR/GI остальной сцены.
- **Поздний (стадия `custom_indirect`, между `gi_apply` и `forward_lit`)** —
  отдельный `fs_gbuffer_late` пересчитывает тот же граф с настоящими
  текстурами: нода GI читает ¼-буфер `rt.gi` (сырой irradiance, depth-aware
  апсемпл без нормали/AO), нода SSR — накопленную `ssr_delta` (паритетная
  группа 3 `bgl_sg_screen_indirect`: gi + ssr_delta + depth). Цвет ЗАМЕЩАЕТСЯ
  целиком (replace в `gi_applied` через единственный `@location(0)`; пасс и
  пайплайн имеют один attachment, gbuffer0/1/2, velocity и mask не
  прикрепляются), глубина read-only LessEqual — redraw ровно по ранним пикселям.
  Движковой GI/SSR на этих пикселях не учитывается дважды: он затирается,
  а сам служит источником нод — гасить его не нужно.

Контракт и ограничения:

- Подключайте экранный вклад **аддитивно**: в раннем проходе нода = 0, поэтому
  мультипликативное использование (`base × ssr`) в раннем кадре занулит цвет.
- Нода GI — сырой irradiance (как `sample-irradiance`): albedo умножается в
  графе. Нода SSR — **готовый specular-вклад с движковым BRDF** (не сырой
  radiance: его движок не хранит; Fresnel/BRDF второй раз не применяйте).
- При выключенном GI/SSR нода возвращает 0 (фолбэк соберите из
  `sample-irradiance`/`sample-reflection-probe`). В forward/fill/shadow/
  planar/probe_capture вариантах — тоже 0 (поздний проход только deferred).
- Материал с `zwrite = false` поздний проход не перерисовывает (глубины его
  нет — тест LessEqual отбрасывает): остаётся ранний direct-only цвет.
- Демо-проверка — `screen_indirect_smoke` (режимы off/gi_off/gi_on/ssr_off/
  ssr_on, A/B на финальной картинке).

**Repeat-зона (аналог Blender Repeat).** Пункт `Repeat Input` категории
«Циклы» создаёт сразу две ноды с общим `zone`: `Repeat Input` принимает
`Iterations` и `Initial_0…N`, отдаёт в тело `Index` и `State_0…N`;
`Repeat Output` принимает `Next_0…N` и опциональный `Continue`, отдаёт наружу
`Result_0…N`. `State` — значение в начале текущей итерации, `Next` — значение
следующей, `Result` — состояние после последней. Состояний может быть 1..8;
`Continue=false` завершает цикл до записи следующего состояния.

Свёртки записываются обычными нодами: сумма — `Next = State + Value`,
минимум/максимум — соответствующей нодой. Каноническая форма `State op Body`
распознаётся при понижении и не создаёт лишних вычислений. Тело зоны
определяется только рёбрами `Input → … → Next/Continue`, а не попаданием ноды
в нарисованную рамку. Рамка строится по этим рёбрам и на семантику не влияет.
Пара создаётся/копируется/дублируется/удаляется целиком (один шаг Undo); при
вставке `zone` переназначается, сворачивание в подграф не разделяет половины.
Одиночная половина, дубль партнёра или различие формы — `SgError::BadRepeat`.

**Внутренняя форма `RepeatCore`.** Перед кодогеном `prepare_graph`
разворачивает подграфы и собирает каждую Repeat-пару во временную ноду с
аккумуляторами. Она существует только внутри компилятора: редактор, YAML и
оба импортёра возвращают исключительно Repeat Input/Output. Эмиссия:
`var sg{id}_acc0 = init0; … for (var sg{id}_i = 0u; …) { let sg{id}_prev0 =
acc0; … <let'ы тела> if (!(cont)) { break; } acc0 = fold(acc0, body0); … }
let sg{id}_out0 = acc0; …` — тело инлайнится внутрь for-блока.

Тип `Result/State` выводится из Initial/Next, скаляр сплатится до доминирующей
ширины. Валидации (`SgError`): узел тела потребляется снаружи цикла
(`loop-body-leak`); `Index` или `State` прочитан вне тела (`loop-index-leak` /
`loop-prev-leak`); `Result` прочитан из тела (`loop-out-leak` — внутри берите
`State`); Iterations — не скаляр; Continue — не Bool. Вложенные Repeat-зоны
легальны. Типовой паттерн: `num-point-lights → Iterations`, затем
`Index → point-light-by-index → … → Add(State, вклад) → Next`.

**Миграция старого `loop`.** Отдельной ноды Loop в модели, палитре и ассетах
больше нет. При чтении старого `kind: loop` `from_gsg_str` автоматически
строит Repeat-пару; Add/Min/Max превращаются в явные ноды `State op Body`, Set
подключается к Next напрямую. При записи сохраняется только эта новая форма.
Обратный импорт WGSL также возвращает Repeat-пары. Семантика и прежний WGSL
сохраняются, включая golden Custom Lighting.

**Кросс-класс (SG12-этап «везде»).** Repeat — чистая управляющая
конструкция: классовых ресурсов не читает, эмитится в любой шаблон
(surface/glass/post/compute/sky, в т.ч. vertex-цепочку). Ограничение
одно — тело обязано состоять из нод своего класса (палитра фильтрует,
кодоген валидирует `NodeKindForbidden`). Демо: `demo_loop_post.gsg`
(кольцевая свёртка scene_color, 12 тапов по окружности); тесты
`loop_node_in_post_graph_codegen_validates`,
`loop_node_in_compute_graph_breakable_prev`.

**Вложенность (SG12-v2, рекурсивные области видимости).** Прямой
Repeat-в-Repeat в одном графе легален. Регион зоны — её прямая
область видимости: обход предков портов Next/Continue останавливается на
границах зон — зона, достигнутая через `Result`, вложена в это
тело и вставляется в регион предка (эмитится рекурсией глубже, с отступом +4);
зона, достигнутая через `Index`/`State`, — предок: не входит в регион,
её let'ы читаются по скоупу WGSL.
Регионы не пересекаются; имена WGSL уникальны по id нод на любой
глубине. Чтение `State`/`Index` предка во вложенном теле — легально
(let'ы предка объявлены выше); чтение `Result` предка во вложенном теле —
`loop-out-leak` (раньше дырка v1: ловилась только naga'ой).
Гист-инварианты: источник Iterations/Initial/Continue, попавший в регион,
поднимается — вложенной зоны: в ближайшую область-родителя ВНЕ блоков циклов,
чьи Iterations/Initial/Continue его читают (var-строка идёт раньше let'ов региона).
Инвариант, читающий `Index`/`State` своей или вложенной зоны, не
поднимается — истинно циклический граф даёт честный `Cycle`.
Тесты: `nested_loop_codegen`, `nested_loop_ancestor_prev_index_in_body`,
`nested_loop_outer_out_in_inner_body`,
`nested_loop_inner_body_node_consumed_in_outer_scope`,
`nested_loop_siblings_shared_node`, `nested_loop_invariant_emitted_once`,
`nested_loop_count_from_inner_body_is_leak`,
`nested_loop_prev_to_count_self_edge_is_cycle`,
`nested_loop_in_post_graph`, `nested_loop_in_compute_graph_breakable_prev`;
roundtrip — `sg12_v2_nested_loop_roundtrip`.

**Вложенность через .gsf (паттерн SG12×SG19).** Остался механизмом
переиспользования тела: внешняя Repeat-зона графа зовёт FunctionCall,
тело .gsf содержит свою Repeat-зону (`for` внутри `fn sg_fn_*` — валидный
WGSL, коллизий имён нет).
Референс: `assets/shader_graphs/examples/example_nested_loop_post.gsg` +
`functions/ring_blur.gsf` (кольцевое размытие: внешний цикл по кольцам,
внутренний — тапы окружности) и рукописный близнец
`example_nested_loop_post.wgsl`. Цепочки .gsf→.gsf с циклами легальны
(глубина — MAX_FN_CALL_DEPTH=8, волна 5.3). Гист инвариантов: источник count/init/cont,
попавший в регион (питает и счётчик, и тело — типично аргумент .gsf),
поднимается из региона — let эмитится ДО for, тело читает по скоупу
(без гиста Кана мертвился: `Cycle`). FunctionCall в теле цикла эмитится
внутрь for-блока (общий хелпер с emit_body). Тесты:
`sg19_nested_loops_via_function_{surface,post,compute}`,
`sg19_fn_chain_with_loops`, `sg19_fn_body_loop_prev_leak_rejected`,
`sg25_loop_count_source_hoisted_from_region`,
`repo_example_nested_loop_post_validates`. Roundtrip: экспорт→импорт
восстанавливает цикл внутри .gsf Repeat-парой (тест
`sg19_function_with_loop_roundtrip`; парсер спана fn считает глубину
скобок — циклы в теле fn не обрезаются).

**Ветвление if/else (`Branch`, runtime).** Нода «Ветвление (if/else)»
категории «Логика»: `cond` — строгий скалярный `bool`, `then`/`else` —
float-значения (сплат/неявная ширина, как у `select`), один выход —
доминирующая ширина `then`/`else`. В отличие от `Select` (считает оба
входа) ветвление **ленивое**: кодоген эмитит

```wgsl
var sg7_0: vec3f;
if (sg4_0) {
    let sg5_0 = …;      // exclusive-узлы then
    sg7_0 = sg5_0;
} else {
    let sg6_0 = …;      // exclusive-узлы else
    sg7_0 = sg6_0;
}
```

Области: `prepare_graph` его не трогает; кодоген сам строит области
`then`/`else` (как регионы `RepeatCore`). Условие и **общие** предки веток
эмитятся до `if`; exclusive-предки — внутри своего блока. Узел области с
потребителем ВНЕ ветки поднимается (fixpoint): его `let` эмитится до `if`,
чтобы не оставлять значение вне скоупа. Настоящая утечка scoped-значения —
`SgError::BranchBodyLeak { node, branch_node }`. Вложенные ветвления и
`RepeatCore` поддержаны рекурсивно (`branch_lines` ↔ `emit_body` /
`loop_lines`): ветка внутри тела цикла эмитится в for-блоке; цикл внутри
ветки эмитится в блоке `if`, а источники его тела/счётчика, лежащие вне
области ветки, поднимаются до `if` (ветка ждёт их — иначе `let` тела
оказался бы вне скоупа). Порядок детерминирован (Кана по id).
Динамические параметры структуру не меняют: как и у других нод, их
значения едут uniform-страницей (`structure_key` не содержит
`Branch`-значений — их у ноды нет).

**Uniformity (обязательно, до naga).** naga 30 не проверяет uniformity
фрагментных производных/неявных LOD, поэтому это делает кодоген.
Консервативно: uniform-параметры/константы/frame/object-uniform и чистые
операции — `Uniform`; varyings (UV/мировые/экранные/интерполяторы),
текстурные сэмплы, `textureLoad`/экран, object-varying буферы
(`SurfaceParameters`/`MaterialParameters`) и кастомный WGSL/вызовы —
`NonUniform`. В ветке с неоднородным условием (и во вложенных в неё
областях, включая тела циклов) запрещены `textureSample` режимов Standard/
Bias (неявный LOD), `dpdx/dpdy/fwidth`, барьеры compute и узлы,
зависящие от них в той же области — `SgError::BranchFlowForbidden`.
Разрешены явный LOD (`textureSampleLevel`), Gradient/свой ddx/ddy,
`textureLoad` и сэмплы, поднятые ДО ветвления (общий sample вычисляется в
однородном control flow и безопасен). V1: без `discard`/сайд-эффектов,
матриц и хэндлов; bool/матрица/handle в `then/else` — `SgError::BadBranch`.
Регрессия: тест `naga_accepts_but_compiler_rejects_implicit_sample_in_
nonuniform_branch` доказывает, что naga принимает нарушающий WGSL, а
кодоген — нет.

**Обратный импорт (SG14).** Генераторный `var sg{id}_0: T;` + `if`/`else` +
присваивания распознаётся в шаблонном, vertex- и `.gsf`-блоках и
восстанавливается в ноду `Branch` (вложенные блоки — рекурсией); ширина
объявленного `var` сверяется с доминантой веток. Round-trip:
`branch_surface_roundtrip`, общий `round_trip_all_repo_gsg_assets` (демо
`assets/shader_graphs/branch_surface.gsg`: однородное условие `time < 0.5`,
`then` — Standard-сэмпл, `else` — явный LOD).

## 8a. Compute-графы и стек сцены (SG15)

Класс `compute` — полный экран одним вычислительным пассом. Шаблон
`shaders/compute_graph.wgsl`: `@workgroup_size(8,8)`, boilerplate-кламп за
экраном, финальный `let sg_color` пишется `textureStore` в `chain_out`.
Группа(1) — фиксированные биндинги (`bgl_sg_compute`): `g_depth`,
`g_normal_rough`, `g_depth_pyramid`, `chain_in` (вход цепочки), `chain_out`
(storage rgba8unorm), `sg_params` (страница SG8). Сэмплеров нет —
`textureSample` в compute запрещён WGSL, только `textureLoad`.

**Ноды (категория «Compute»):** PixelCoord (`vec2f(gid.xy)`), DepthLoad /
Gbuffer1Load / PyramidLoad / ChainLoad (textureLoad по пикселю), TextureLevels,
FovTan (`frame.fog.z`), CameraAspect (`frame.misc.z`), LinearDepth
(хелпер `linear_depth()`). ScreenSize в compute читает глубину. Ноды чужих
классов запрещены валидацией (`NodeKindForbidden`) — фрагментные ресурсы в
compute-шаблоне не биндятся и наоборот; палитра фильтруется по классу.

**Стек сцены:** `settings.compute_graphs` (упорядоченный список .gsg;
контекст-меню тайла «В стек compute (AO)», undo `Command::ComputeStack`).
Шаг i читает `chain[1−p]`, пишет `chain[p]` (p = i%2, пинг-понг
`sg_chain_a/b`); **последний граф пишет сразу `rt.ssao`** — потребители
(light b7, композит mode 3, gi_apply) не меняются. Непустой стек заменяет
built-in GTAO целиком; битый вариант — built-in GTAO + warn (fallback
once). Кап стека — 8, страницы параметров — за пост-цепочкой в
`graph_params_buffer`.

**Ноды и нод-словарь:** порт GTAO — `assets/shader_graphs/gtao_graph.gsg`
(2837 нод, сгенерирован бином `sg_gtao_dump`) + два денойза
(`gtao_denoise_{a,b}.gsg`, beta параметром). Max-редукция горизонтов НЕ
выражается одной Repeat-зоной (свёртка без чтения аккумулятора, сброс каждый
срез) — интеграл развёрнут в статический DAG 9×3×2; приёмка: расхождение
с built-in 1.4% энергии после усреднения 24×24 (разные фазы sticky-шума).
Обратный импорт .wgsl поддерживает compute (шаблон + формы новых нод).

## 8b. Рукописные .wgsl (SG16)

Полный .wgsl-файл — полноценный шейдер материала наравне с .gsg: свои
`#import` (common/objects/proxies), свои декларации биндов group(0)/group(1),
своё тело (функции/циклы/if — всё, что выражает WGSL). Класс опознаётся по
entry-пойнтам: Surface = `vs_mesh`+`vs_mesh_skinned`+`fs_gbuffer` (6 MRT),
Glass = `vs_glass`+`fs_glass`, Post = `fs_post` (vs_fullscreen из common),
Compute = `cs_main` с `@workgroup_size(8,8,1)` (зафиксирован диспетчем).
Файлы с маркерами `%SG_BEGIN%` — экспорты графа, в raw не принимаются
(их территория — обратный импорт SG14).

**Договор (валидация `shader_code.rs`, до создания пайплайнов — wgpu на
расхождение паникует):** каждый бинд обязан лечь в слот BGL своего класса
с тем же классом ресурса и размером (uniform ≥ min_binding_size); входы
вершинки — подмножество vertex-буферов; выходы фрагмента — точно в таргеты
пасса. Остаточные ошибки (рассинхрон varying vs↔fs, интерполяции) ловит
error scope вокруг создания пайплайнов: битый шейдер = error-вариант с
fallback-пайплайном, кадр живёт. Неизвестный `#import` — ошибка валидации,
не паника (`try_resolve_imports`).

**Рантайм:** вариант компилируется из текста целиком (`compile_raw_variant`),
ключ кэша — FNV-1a текста: правка файла вотчером перекомпилирует шейдер на
следующем кадре. Параметров (sg_params-страниц) и статов у raw нет — страница
нулей (объявить `sg_params` можно, значения будут нулевые). uid — тот же
механизм .meta (MetaKind::ShaderCode): material.shader и пост/compute-стеки
ссылаются на raw тем же uid, что и на графы; сцена сохраняет/читает путь
через `shader_rel_of`.

**Редактор:** двойной клик — «Импорт как граф» (ошибка теперь в окне
отчёта), драг на выделенного — назначить материалом (класс проверяется),
контекст-меню: Проверить / Назначить выделенному / Открыть во внешнем
редакторе; меню папки «Новый рукописный шейдер ▸» пишет стартер договора
(`shaders/starter_{surface,glass,post,compute}.wgsl` — они же эталоны в
тесте `wgsl_shaders_parse`). Инспектор помечает назначенный raw —
`[рукописный <класс>]`.

**Архитектура и примеры:** гайд по устройству рукописного шейдера (секции
файла, разделение vertex/fragment/post/compute, таблицы биндов, рецепты,
ловушки WGSL) — `docs/HANDWRITTEN_WGSL.md`; рабочие примеры четырёх
частей — `assets/shader_graphs/examples/` (валидны тестом
`repo_examples_validate`).

## 8c. Константы в uniform-странице (SG17)

**Константы в странице (SG17a).** Узлы ConstantScalar/ConstantColor/Vec2
больше не инлайнятся в WGSL: первые `MAX_SG_CONSTS` (16) по возрастанию id
получают строки 16..31 uniform-страницы (страница выросла 16 → 32 × vec4,
512 Б), кодоген читает `sg_params.data[r].x/.rgb/.xy` — и в let, и в
точках использования (src_expr). `structure_key` обнуляет значения
слотированных констант: **правка константы меняет страницу, не вариант**
(0 перекомпиляций). Константы сверх лимита — прежний инлайн-фолбэк,
остаются структурными. `params_use` истинен и для графов только с
константами (декларация sg_params нужна). Раскладка страницы зависит
только от графа (не от статов/достижимости) — единый источник
[`ShaderGraph::buffered_consts`] для кодогена, structure_key и
params_page. **Экспорт в .wgsl** (`fragment_source_export`) инлайнит
литералы: сырой шейдер получает нулевую страницу, чтения дали бы нули и
ломают реверс-импорт; импортёр на чтение строки ≥ 16 отвечает явной
ошибкой.

**Материал-инстанс .gsm (SG17b/c) — УДАЛЁН (11-24).** Формат был
подмножеством .gmat (родительский граф + оверрайды params) и не
использовался (ни одного ассета, ни одной цепочки gsm→gsm). Модель
материалов теперь двухслойная: шейдер = .gsg/.wgsl, материал = .gmat
(шейдер + sg_params + PBR/карты); слои значений: дефолты графа < .gmat <
оверрайд объекта/поверхности. Вариант материала на том же графе — просто
ещё один .gmat (контекст-меню .gsg «Создать материал (.gmat)»,
«Дублировать» у .gmat). Старые ссылки `shader: *.gsm` резолвятся как
потерянный шейдер (розовый дефолт).

## 8d. Функции (.gsf, SG19 + волны «универсальных .gsf» 1–5)

Аналог Unity Sub Graph / UE Material Function: тело функции — отдельный
ассет `.gsf` (YAML `ShaderGraph` с `kind: function`), потребитель вызывает
его нодой **FunctionCall** в любом шаблонном классе (кросс-класс:
surface/glass/post/compute/sky) и в свободных графах.

- **Модель**: `FunctionInput{name, ty, default}` (аргумент), `FunctionOutput{
  outputs: [SgFnPin]}` (возврат), `FunctionCall{name, uid, path, args, rets}`
  (снапшот сигнатуры; uid 0 — резолв по пути), `CustomExpr{code, inputs,
  outputs}` — Raw WGSL-стейтменты (UE Custom): код присваивает выходы через
  `let {имя} = …;` (промежуточные let свободны, выходы могут строиться друг
  на друге), `{имя}` входа заменяется выражением ребра, `{имя}` выхода —
  именем let результата (`sg{id}_{порт}`; первое вхождение — объявление,
  остальные — ссылки). Число выходов любое (пины редактируются в
  «Деталях», ✕/＋); handle-типы (sampler/texture) выходами запрещены —
  только входы; имя выхода не совпадает с именем входа. Legacy волны 5.2
  (`out_ty` + код-выражение) мигрирует при загрузке: `outputs = [out]`,
  код оборачивается `let {out} = (…);`. Только в .gsf. Порты функциональных
  нод — owned (`SgPortVal`).
- **Канонический порядок аргументов** — возрастание id нод FunctionInput
  (тот же, что у кодогена); снапшоты вызовов обязаны ему соответствовать.
- **Кодоген**: тела эмитятся как `fn sg_fn_<имя>(args) -> T`; несколько
  выходов — return-структура `SgFnOut_<имя>`. Тела вставляются на уровень
  модуля потребителя — биндинги вызывающего (material_tex, сэмплеры,
  object/frame) видны в теле. Ресурсные типы на границе функции:
  `sampler` (значение = имя пресета от ноды SamplerState; непоключённый —
  `material_sampler`) и `mat4x4f` (арифметика через полиморфные ноды,
  `m*vec4` легален; деления матрицы WGSL не определяет). Текстура на
  границе функции — два пути: хэндл-пин `texture_2d_array<f32>` (волна
  «Texture2D-пины», ниже) или слой `i32` + `SampleTextureLayer` в теле.
  Текстура-объект — хэндл-пин:
  `texture_2d_array<f32>`; продюсер — нода **TextureObject** (material_tex /
  material_data_tex, только surface-хосты), потребитель в теле — нода
  **SampleObject** (tex/uv/layer/smp, Lod-сэмпл). Хэндлы в let не
  заворачиваются (значение ребра инлайнится — механика SamplerState);
  текстурный аргумент вызова обязан быть подключён (дефолта-значения у
  хэндла нет); через рерут хэндл проходит (let-suppression type-driven).
  Handle-типы (sampler/texture) возвратами запрещены — честная ошибка.
- **Сверка вызовов**: устаревший снапшот (имена/арность) — `BadFunction`
  «сигнатура вызова устарела» до naga + WARN при загрузке .gsg в мир;
  rets-имена сверяются только при ≥2 выходах (одиночный return имени в
  WGSL не несёт). «Обновить сигнатуру» в «Деталях» переписывает снапшот.
- **Лимиты**: глубина цепочки вызовов ≤ `MAX_FN_CALL_DEPTH` (8) — честная
  ошибка; structure_key включает тела функций **хэшами** (правка .gsf
  перекомпилирует потребителей, ключ не раздувается).
- **Валидация до сохранения** (панель, Ctrl+S): ровно один FunctionOutput,
  имена входов/выходов — идентификаторы WGSL без дублей; секция
  «Сигнатура» в Blackboard (входы/выходы, ↑↓/✕/＋) подсвечивает то же
  живьём. Дефолты vec3f/vec4f с именем-цветом (color/tint/цвет) правятся
  color-виджетом; произвольное WGSL-выражение — текстом.
- **Создание и навигация**: ПКМ браузера «Создать шейдер-функцию» (.gsf);
  палитра спавнит FunctionCall сразу с сигнатурой по загруженным телам
  (группа = подпапка `shader_graphs/functions/<кат>/`); дроп тайла .gsf
  на холст — то же; двойной клик по вызову (или кнопка «Открыть функцию»
  в «Деталях») открывает тело в той же панели — стек кадров с крошками,
  выход возвращает вызывающий граф (включая открытый подграф) с правками;
  несохранённые правки тела переживают drill-out в кеше повторного входа
  (инвалидируется внешней сменой файла и перечиткой).
- **Резолв и автозагрузка**: при загрузке .gsg/.gsf (в том числе
  undo/redo) недостающие тела вызовов грузятся из мира рекурсивно —
  работает и в плеере (тот же World от корня `data/`), env
  `GRAPHON_SHADER_FUNCTIONS` остался только смокам. `structure_key`
  и кодоген получают тела через `SgFnSource`; free-путь (материал
  свободного графа с вершиной) — замыкание `used_fn_bodies` (прямые +
  транзитивные тела).
- **Библиотека** «сначала ищи — потом создавай»: при импорте .wgsl тела
  функций ищутся в `shader_graphs/functions/*.gsf` по имени графа; не
  нашлось — создаются (+.meta). Сборка пака: .gsf-зависимости вызовов
  доезжают транзитивно (RefsIndex сканирует и .gsf, и .gsg).
- **Импорт рукописных .wgsl** («Импорт как граф»): если файл не вывод
  кодогена — разбор по контракту SG16. Локальные let/var —
  синтетические узлы; вложенные вызовы — отдельные узлы; циклы в теле
  fn — Repeat-парой .gsf. Непредставимое — ошибка с номером строки.
- **Кросс-класс, валидация по хосту**: тело .gsf компилится в контексте
  ВЫЗЫВАЮЩЕГО графа — классовые гейты (`fragment_only`/`compute_only`),
  сэмплер (post/compute → `linear_sampler`) и compute-режим (ScreenSize →
  g_depth, SG15b) применяются по нему. Фрагментная нода в .gsf, вызванной
## 8e. Многопроходные материалы (MaterialPass)

`.gmat` v2 несёт `passes`/`targets`; каждый проход — `.gsg` класса
`material-pass` или raw `.wgsl`. `execution` выбирает `geometry` (дефолт,
повтор mesh draw) или `fullscreen` (один fullscreen triangle на material/pass;
узловой `.gsg`, raw v1 остаётся geometry-only). Выход `material-pass-output`
— по пину на color target плюс опциональный `@builtin(frag_depth)`;
`pass-target-read` читает цель из `reads` (group 2, экранный UV по умолчанию). Pass-list
исполняется в трёх фиксированных anchor-стадиях:
`material_passes_pre_light`, `material_passes_post_light`,
`material_passes_post_fog`. Поддерживаются MRT, custom RGBA/uint/depth
targets, blend/write-mask, depth test/write и stencil на custom
depth-форматах, чтение целей другого `.gmat` и явные `after`-зависимости.
Неявные screen-stack ноды (`SceneColor`, `SceneDepth`, `TextureLoad`,
`SampleTextureLevel`, `TextureDimensions`) заменяются явным `pass-target-read`;
точечные огни используют общий frame-binding Surface.
Подробности формата и ограничений — `docs/MATERIAL_PASSES.md`.

## 9. Ограничения и следующие шаги

- SG12: тени кастомного света — жёсткие (один тап атласа); сглаживание
  потребует биндинга `shadow_vis` позже по кадру либо марша в gbuffer.
  break/continue закрыты SG25 (предикат cont, fold Set, shift-регистры);
  вложенные циклы в одном графе — SG12-v2 (рекурсивные области, §8);
  Repeat — кросс-классовый (§8).
- Нормал-карты: screen-space TBN не работает на вырожденных UV
  (плоскости без UV-градиента — NaN-производные); вершинные тангенты
  (glTF vec4, блок TANG в .gem) — запасной путь, не реализован.
- Пост-графы не входят в PT/GI-накопление (стоят после path_trace).
- Отладчик нод (значения в точке) — вне v1.
- Ссылки .gsg→текстуры не индексируются refs_index (индексируются только
  material.shader из сцен — SG7e).
- Переменованные ноды (SG10a) и параметры/статы покрыты юнит-тестами
  кодогена; GPU-смоук — sg_smoke (surface+post за один кадр).
