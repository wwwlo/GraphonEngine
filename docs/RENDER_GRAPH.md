# Render Graph — панель «Конвейер» (этап RG)

Панель визуализирует конвейер рендера как DAG-граф нод — в духе нодовых
композиторов (Natron/Nuke/Blender) и FrameGraph-диаграмм Frostbite (GDC 2017):
**пассы → ресурсы**, стрелки «пишет/читает», бэкдропы-кластеры по категориям,
feedback-петли предыдущего кадра пунктирными дугами (TouchDesigner).

Ресурс `material_data_pools` показывает зависимость `tessellate` от физических
пулов Data. Карта высот выбирается по логическому ID через
[таблицу дескрипторов](NATIVE_GPU_TEXTURE_SAMPLING.md).

В режиме [«Атмосфера»](SKY_RADIANCE.md#atmosphere) узел sky_bake пишет
панораму и пару объёмов aerial. Последние читает volumetric_fog.
Перед planar_shadow стадия cloud_shadow готовит шум и карту cloud_sun
для прямого света, тумана и бликов. Между particles и volumetric_fog
стадия cloud_trace вычисляет рассеяние и глубину облаков. Её подпроход
cloud_resolve читает cloud_history прошлого кадра, восстанавливает полный
размер и пишет новую историю. Объёмное сияние использует те же ресурсы
вместо облаков. Для радуги fog_apply читает shadow_atlas и cloud_sun
у камеры. Эти зависимости уже есть у volumetric_fog. В fog_apply чистый фон основной камеры
берётся из sky LUT. Панорама для IBL и проб от глубины кадра не зависит.
При включённой атмосфере для частиц с записью глубины используется
particle_depth_test текущего кадра. Порядок стадий сохранён.

### Global/Local Fog
Подготовка renderer до запуска DAG выбирает видимые Box и Baked Volume и
передаёт буфер записей среды и четыре обычных 3D-привязки плотности
(R8Unorm/R16Float, группа fog_scatter, binding 8/9/12/13).
Данные read-only внутри `volumetric_fog`: обновление при смене поля/ревизии,
а не на каждый кадр. Неиспользуемые слоты привязаны к валидной заглушке.
Старой heightmap-привязки тумана в активных layout и upload paths больше нет.
Внутри стадии:
- `fog scatter` читает освещение, shadow_atlas, cloud_sun, noise, параметры
  среды и историю; пишет противоположный froxel ping-pong. При включённом
  spatial filter возможен variance-guided à trous.
- `fog apply` читает глубину геометрии/частиц, только валидный текущий
  froxel, atmospheric воздушную перспективу и cloud transport. Пишет
  `fogged` и `fog_mask` даже при выключенных Global и Local.
- `sg volume` / Segment transport — отдельное условие Local Fog, после
  воспроизведения froxel/atmosphere. Затем неизменный порядок
  `particles_distortion` → `material_passes_post_fog` →
  `forward_scene_color_pyramid` → прозрачность → TAA.
Панель не должна маркировать всю стадию пропущенной только из-за
выключения Global Fog: композиция атмосферных ресурсов остаётся активной.

## Открытие

- **Ctrl+R** — тоггл панели (плавающее окно).
- `GRAPHON_PANEL=rendergraph` — смоук-хук: панель открыта со старта и с
  выбранным LightBuffer (скриншот показывает детали + миниатюру).

## Что на графе

| Элемент | Значение |
|---|---|
| Прямоугольники с цветной левой полоской | стадии конвейера (`default_stages`); цвет = категория (геометрия/тени/GI/пост…). Три стадии `material_passes_*` — anchor'ы pass-list многопроходных материалов |
| Пилюли | ресурсы кадра (`RenderTargets` + атлас теней + список куллинга); цвет = формат (легенда в тулбаре) |
| Зелёные рёбра | пасс пишет ресурс |
| Синие рёбра | пасс читает ресурс в этом кадре |
| Оранжевые пунктирные дуги | чтение **предыдущего** кадра (ping-pong TAA/теней, PT-глубина, накопитель → indirect_apply, reflection cube-cache → gbuffer/planar для `Sample Reflection Probe`) |
| Тусклые подложки | категории-кластеры (Natron-style бэкдропы) |
| Приглушённая нода | стадия пропущена в этом кадре (причина — под заголовком) |

Живые данные поверх статической топологии — `FrameReport`: рендер-поток
отмечает в каждом кадре исполненные GPU-пассы (`note_pass`), ранние выходы
(`note_skip`) и CPU-время стадии; панель читает отчёт из `ReportSlot`.
Счётчики честные: «пассов 4» у теней = 4 каскада, у пост-графов — длина
цепочки сцены, у blit — passthrough или пара FSR.

GPU Scatter camera-tile visibility выполняется как `FrameCommands.before_scene`
между GPU upload и `gpu_cull`, **до** графа фиксированных стадий.
Она не создаёт дублирующий culling pipeline и не является отдельной
стадией `default_stages()`. Её запись canonical Object camera-only
visibility должна завершиться до чтения `gpu_cull` в той же graphics queue;
CSM/point-shadow не используют camera-only отбрасывание.
См. [проверенную архитектуру и ограничения](GPU_SCATTER_CAMERA_TILE_VISIBILITY_2026-12-16.md).

## Взаимодействие

- **Драг фона** — панорама, **колесо** — зум к курсору, «Сброс вида» — вписать.
- **Hover** — подсветка всей цепочки ноды (предки + потомки до Present,
  Viewer-семантика Nuke) + тултип (формат/размер; список GPU-пассов стадии).
- **Клик по пассу** — карточка деталей: GPU-пассы кадра, CPU-мс, причина
  пропуска, тогглы на существующих флагах World (тени/SSR/туман/Z-prepass/
  стекло/TAA/CAS/частицы/GI-цикл, слайдеры пост-эффектов).
- **Клик по ресурсу** — писатели/читатели, кнопки «показать в DebugView»
  (для ресурсов с готовым режимом композита) и **миниатюра** — readback
  таргета с рендер-потока (троттлинг 0.5 с; Nuke-style «подключи выход к
  вьюеру»). Глубина — «ближе = светлее», HDR — Reinhard, velocity — модуль.

## Архитектура

- `graphon_render::render_graph` — статическая топология (зеркало
  docs/RENDER_PIPELINE.md §4–5; спек-тест сверяет с `default_stages`) +
  `FrameReport`/`ReportSlot`. Рёбра SameFrame образуют строгий DAG
  (тест на ацикличность); аддитивные аккумуляторы с `LoadOp::Load`
  (light_buffer) зависимостью не считаются — порядок задаёт список стадий.
  У Forward Opaque Base и Resolve общие входы освещения (теневая история,
  локальные и контактные тени, AO, пробы). Resolve получает также те же
  экранные ресурсы, что custom_indirect, включая SH, mask и GBuffer1.
  Чтение gi_applied в этой паре обозначает Load целевого mip.
  GBuffer, Forward Opaque Base и Forward Opaque Resolve читают
  depth_fade после fade_depth_copy для mesh-blend coverage.
  Forward P0 отделяет OpaqueDepth (`rt.depth`), TransparentDepth
  (`rt.depth_transparent`) и CompositeDepth (`rt.depth_merged`).
  `glass_depth` очищает/рисует только прозрачную глубину, а
  `composite_depth` полноэкранно вычисляет min(opaque, transparent)
  перед постобработкой. Оpaque-глубина остаётся GBuffer-matched входом
  AO/SSR/GI и glass screen probes. `particles` тестирует/пишет
  `particle_depth_test` (копия opaque) в цветовой фазе, а depth-only
  cutout дописывает в TransparentDepth. `composite_depth_late` после
  частиц обновляет CompositeDepth для DoF/Depth-debug, не трогая OpaqueDepth.
  `particles_distortion` выполняет отдельный grab `fogged → scene_color`
  для hot-air; позже `forward_scene_color_pyramid` снова снимает
  окончательный HDR фон и mip-цепочку после всех post-fog эффектов.
  По умолчанию `GRAPHON_OIT_DEFER_HDR_MIPS=1` оставляет обязательный mip 0,
  но пропускает обе mip-цепочки при экранно-независимом Weighted OIT (без
  пользовательских Particle Shader Graph). Доказательство учитывает зависимости
  всех Glass entry points по скомпилированному WGSL. При выходе из этого пути
  прошлые цепочки достраиваются до первой графической стадии, в частности до
  чтения GlassDepth. При пересоздании RT прежние цепочки инвалидируются.
  Sorted/Hybrid и произвольный порядок стадий с поздними HDR-записями
  сохраняют полные цепочки. Само резервирование mip-памяти не меняется.
  `forward_transparent` копирует этот immutable background в
  `transparency_color` и смешивает SG Glass Alpha/Additive;
  `forward_refraction` добавляет refractive/default/Replace материалы.
  Для opt-in Glass ZWrite/nonstandard ZTest `forward_refraction` использует
  Sorted и два независимых D32F-ресурса `glass_forward_depth` и
  `glass_motion_depth`, каждый инициализируется копией OpaqueDepth.
  Цвет и motion повторяют одинаковую последовательность draw, depth state
  и alpha discard. Пробы по-прежнему читают неизменный OpaqueDepth;
  scratch не доступен через путь optical depth. Ресурсы ленивые (8 B/пиксель
  только при активном ZWrite), после выключения освобождаются.
  `forward_transparency_resolve` публикует готовый HDR в `fogged`
  и выполняет weighted прозрачные deformable motion vectors перед TAA.
  Граф рёбер помечает оба автора `transparency_color` и обе записи
  `depth_merged` (early/late): они упорядочены SameFrame и не могут
  выполняться конкурентно без барьеров.
- `render_graph_panel.rs` — раскладка (слои по длиннейшему пути SameFrame,
  порядок — barycenter; кэш в сессии, не пересчитывается покадрово), канвас
  на egui Painter, карточки.
- `rt_preview.rs` — общий стор «запрос → ColorImage»: панель просит,
  рендер-поток после сабмита кадра копирует таргет (COPY_SRC у таргетов,
  `RenderTargets::readback` — реестр ручек) в staging-буфер. Copy уходит сразу,
  `map_async` и декод подбираются следующими кадрами через `poll(Poll)` без
  остановки render-потока; один in-flight на панель, троттлинг 0.5 с.
- `GRAPHON_SETTINGS=off` детерминирует смок: `artifacts/rendergraph_ui_smoke.ps1`
  (PrintWindow → `artifacts/rendergraph_ui_smoke.png`).

## Ограничения (сознательные)

- Панель — наблюдатель: не редактирует граф и не создаёт новых настроек/undo.
- Миниатюра — только у выбранного ресурса, целая текстура копируется целиком
  (декод прореживает до 256px на стороне отрисовки).
- Тайминги — CPU-мс стадий и GPU-мс по явным парам timestamp query
  (`sub_pass_pairs`): copy/uninstrumented пасс имеет `None` и не сдвигает
  соседние замеры. GPU-значения приходят readback'ом с лагом в кадр.
- Native async compute (`GRAPHON_ASYNC_COMPUTE=1`, opt-in) не меняет
  топологию панели: `ssao` остаётся одной стадией с абсолютным индексом,
  отчёт сливается как при split-энкоде. GPU-пар для compute-сегмента в v1 нет
  (query-set graphics-семьи), поэтому у `ssao` остаётся CPU-мс.


Directional SH GI (этап 3, opt-in `GRAPHON_GI_DIRECTIONAL_SH=1`):
`gi_trace` дополнительно пишет `gi_sh_0/y/z/x` в том же render-pass
(скрытые по умолчанию RGBA16F-ресурсы). Топология описывает возможные
выходы; в обычном RGB/APV/Webray режиме текстур нет. Readback доступен
по тем же именам, когда ресурсы выделены. Порядок стадий, потребители
RGB-таргета `gi` и таймстамп GI не меняются.


Этап 4 Directional SH: `gi_trace` содержит подпроход `gi SH temporal`
и копию истории. Читает velocity, mask и главную depth; четыре SH-history
и geometry-history связаны с той же стадией через PrevFrame. Новая
стадия в default_stages не добавляется. Внутренний scratch не имеет
внешних потребителей до этапа 5.


Этап 5 Directional SH: после копии temporal history в той же стадии
`gi_trace` выполняется `gi SH spatial` (4 MRT). Читает текущие History
и geometry-history, пишет `gi_sh_filtered_0/y/z/x` в ¼ полного размера.
Эти opt-in выходы добавлены в топологию и доступны через readback.
Внешние потребители появятся на этапе 6; порядок default_stages неизменен.


Этап 6 Directional SH: `gi_apply` в opt-in режиме читает
`gi_sh_filtered_0/y/z/x`, `gi_sh_geometry_history`, opaque depth и SAO;
записывает существующий `gi_applied`. Один full-res resolve заменяет
старый RGB apply, без дополнительного таргета/стадии. RGB GI остаётся
доступен старым Shader Graph screen-indirect нодам.


Этап 7 Directional SH: существующий `gi_apply directional` дополнительно
читает CPU-uploaded APV meta/SH atlas (group 3, без новых текстурных
ресурсов графа). Bind group пересобирается при ensure_probe_capacity.
Внутри того же resolve происходит нормализованный hybrid blend в E,
затем единственное применение diffuse BRDF; topology/default_stages
не меняются.


Этап 8 Directional SH: существующий `custom_indirect` дополнительно читает
`gi_sh_filtered_0/y/z/x`, `gi_sh_geometry_history`, final GBuffer1 и mask.
Только late fragment sample ноды читают актуальный SH; ранние варианты
возвращают ноль. Выход — replace gi_applied, без чтения attachment
новыми нодами. Порядок стадий неизменен.


Этап 9: размер SH Current/History/Filtered, geometry guide и RGB GI MRT
в directional mode определяется quality divisor 8/4/2/1 от full.
Spatial off не запускает spatial subpass (Filtered = temporal result).
Debug 52..61 использует существующие gi_apply и composite, custom_indirect
не перезаписывает gi_applied. Новых стадий нет.

## Variance-guided shadow statistics (stages 1–2)

Optional `settings.shadows.denoiser` runs an 8x8 compute subpass inside
`shadow_taa` after CSM march and before legacy blur/TAA. The graph exposes
`shadow_moments` with a previous-frame feedback edge; no stage order or
lighting consumer changes. See [SHADOW_DENOISER.md](SHADOW_DENOISER.md).

## VGSF temporal and spatial resolve (stages 3–4)

When enabled, `shadow_taa` runs CSM march → temporal moments and motion
reprojection → optional à-trous iterations → R8 CSM resolve → contact combine.
`shadow_moments` carries independent history and `shadow_filtered` is transient;
legacy blur/TAA is bypassed. See [SHADOW_DENOISER.md](SHADOW_DENOISER.md).

## P0: исполнение фактического кадра (2027-01-01)

Ctrl+R по умолчанию открывает **Исполнение кадра**, отдельная вкладка **Схема ресурсов** сохраняет прежний статический DAG. `GRAPHON_PANEL=rendergraph_frame` открывает новый вид; `GRAPHON_PANEL=rendergraph` сохраняет старый режим диагностики LightBuffer.

- В snapshot включается `capture_frame_execution` только при открытой панели. `FrameExecution` записывает фактические последовательности вызовов в command buffer segments, тип реально используемой очереди Graphics/Compute, внешние pre-scene команды и отдельный resolve/copy таймстампов. Визиты ссылаются на диапазоны существующих `StageReport.sub_passes`. Пропуски можно включить; визит с реально записанными подпроходами не скрывается даже с причиной раннего выхода. Порядок HDR берётся из фактической записи, а не из фиксированного списка стадий.
- Линии показывают последовательность записи в одном сегменте, а не GPU wall-clock или произвольную зависимость между независимыми очередями. Не все ресурсы bind group, барьеры и внешние работы инструментированы. Схема ресурсов по-прежнему описывает возможные связи, не выдавая их за фактический read/write каждой команды.
- «Измерять GPU» использует общий переключатель профайлера. Источник чисел — `ResolvedProfilerGpu` с точным `profiler_stream_id`/frame и логическими `PassKey`. В split TAA occurrence продолжается между физическими command buffers, включая untimed labels. Окно хранит до 12 недавних исходных отчётов только при открытой панели, по умолчанию показывает самый свежий кадр с совпавшими измерениями (не старше 11 номеров кадров); «Последний кадр» показывает текущий CPU-отчёт. Пропущенный timestamp = `—`, измеренный ноль = 0. Частичная сумма помечена k/n, это сумма имеющихся интервалов, **не** wall-clock GPU/время кадра. При несовпадении источника, смене сцены/стрима или выключении замеров граф не подставляет чужой тайминг.
- Предпросмотр обновляется новым поколением readback даже при том же размере и том же egui TextureId; повторная загрузка без новой публикации отсутствует. Один in-flight запрос, троттлинг 500 мс, защита от stale A→B→A, смены сцены, замены физической текстуры, отсутствующего ресурса. CPU декодирует не более 256² точек; GPU→CPU копируется полный mip0, так что выбранный live preview не бесплатен. Исправлен overflow R32Uint Material Mask в Debug.
