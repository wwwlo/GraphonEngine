# Многопроходные материалы (MaterialPass)

Версия 1 · 2026-12-05

Многопроходный материал — `.gmat` с pass-list. Базовый `shader` остаётся
обычным Surface/Glass-проходом; дополнительные проходы ссылаются на графы
класса `MaterialPass` и рисуют ту же геометрию с собственными целями,
форматами, blend/depth/stencil и чтением целей (в том числе целей другого
`.gmat`).

## 1. Формат `.gmat` v2

```yaml
version: 2
name: coat
shader: { uid: 11, path: shader_graphs/base.gsg } # опционален
base_pass: true
targets:
  - name: coat
    format: rgba16f
    scale: 1.0
passes:
  - name: coat_overlay
    shader: { uid: 12, path: shader_graphs/coat_pass.gsg }
    phase: post_lighting
    cull: off
    # after: [42/prepare] — явная зависимость от прохода другого .gmat (uid)
    color:
      - target: gi_applied
        load: load
        store: store
        blend: alpha
        write: { r: true, g: true, b: true, a: true }
      - target: { custom: coat }
        load: clear
        store: store
        blend: replace
        clear: [0, 0, 0, 1]
    depth:
      target: { custom: coat_depth }
      compare: less_equal
      write: true
      output: false
      load: clear
      store: store
      clear: 1.0
      stencil:
        reference: 1
        read_mask: 0xff
        write_mask: 0xff
        front: { compare: always, pass: replace, fail: keep, depth_fail: keep }
        back:  { compare: always, pass: replace, fail: keep, depth_fail: keep }
    reads:
      - name: prev_coat
        target: { custom: coat }
        access: load
      - name: other_mask
        material: { uid: 42, path: materials/other.gmat }
        target: { custom: wet }
        access: sample
    params: { intensity: 0.8 }
```

- `base_pass: false` отключает базовый gbuffer/glass-проход; материал
  целиком определяется pass-list'ом. Такой инстанс исключается из indirect
  color/depth, CPU surface-бакетов, базовых теней и GI/PT-прокси.
- Старый `.gmat` v1 читается с дефолтами и при загрузке/сохранении
  мигрирует на `version: 2`; pass-list не записывается под версией v1.
- `targets` — material-local D2 render targets (`rgba16f`, `rgba8unorm`,
  `rgba32f`, `r32float`, `r16float`, `rg8unorm`, `r8unorm`, `r32uint`,
  `rgba8uint`, `depth32float_stencil8`, `depth24plus_stencil8`).
- `phase` — `pre_lighting` (после gbuffer, до decals), `post_lighting`
  (после forward_lit, до particles), `post_fogging` (после
  particles_distortion, до forward_transparent).
- `execution` — `geometry` (дефолт: повторно рисуется геометрия материала)
  или `fullscreen` (один полноэкранный треугольник на pass/material).
  Поле `geometry` не сериализуется, поэтому старые `.gmat` сохраняют
  прежнюю семантику без миграции версии.
- Имена проходов внутри одного `.gmat` уникальны: `after` и runtime-кэш
  адресуют проход по имени; дубли считаются ошибкой.
- `after` — явные зависимости; `uid/pass` или имя прохода того же
  материала. Внутри материала порядок pass-list уже задаёт зависимость.
  Ссылка на более позднюю фазу или более поздний проход той же фазы
  отклоняется при extract, а не превращается в циклический runtime-порядок.
- `reads.name` — имя ноды `pass-target-read`; `material` — внешний `.gmat`
  (его custom target). Порядок `reads` = binding'и group(2).

## 2. Класс графа `MaterialPass`

`.gsg` с `kind: material-pass`, выходной нодой `material-pass-output` и
опциональным `depth`. Пины выхода соответствуют color targets пасса по
порядку; формат пина — `vec4f`, кодоген адаптирует под формат target.

- Нода `pass-target-read` (`name`, `access`) читает цель из `reads`.
  Дефолтный UV — экранный UV пикселя. `sample` допустим только для
  filterable float; depth/integer/non-filterable — `load`.
- Mesh-входы (`uv`, `world_pos`, `normal`, `view_direction`, параметры
  объекта, текстурные ноды материала), точечные огни, APV и reflection-пробы
  доступны по общему surface-контракту.
- Неявный screen-stack (`SceneColor`, `SceneDepth`, `TextureLoad`,
  `SampleTextureLevel`, `TextureDimensions`) в MaterialPass недоступен:
  чтение кадра объявляется через `reads` + `pass-target-read`. Палитра скрывает
  эти ноды, а загрузка старого графа даёт явную ошибку класса.
- Vertex-стадия — тот же `VertexOutput`, что у Surface.
- `.gsf`/Branch/Repeat/параметры/константы работают через общий кодоген.
- Рукописный `.wgsl` класса требует `vs_mesh`, `vs_mesh_skinned`,
  `fs_material_pass`; v1 принимает ровно один vec4 color без reads и
  остаётся `execution: geometry`-only. Fullscreen/MRT/layout group(2) —
  через узловой `.gsg`.

## 3. Исполнение

- `material_passes_pre_light` идёт после `gbuffer` и до `decals`.
- `material_passes_post_light` — после `forward_lit`, до `particles`.
- `material_passes_post_fog` — после `particles_distortion`, до стекла.
- Каждый пасс — отдельный render pass. `execution: geometry` использует те же
  mesh/section/LOD draw-бакеты; для order-dependent blend
  (`alpha`/`premultiplied`/custom) инстансы сортируются глобально
  back-to-front до повторного батчинга соседних одинаковых draw-state.
- `execution: fullscreen` выполняется ровно один раз, если MaterialPass
  draw-list содержит хотя бы один активный инстанс этого материала.
  Vertex/index buffers не используются: рисуется fullscreen triangle. Один
  репрезентативный активный инстанс сохраняет общий object/material контракт
  SG; `UV` в этом режиме — экранный UV, а mesh/local/world-атрибуты
  синтетические и не должны использоваться как per-instance данные.
- Чтение внешнего custom target выполняется только если его producer реально
  имеет исполняемый draw в текущем кадре; target-cache не выдаёт молча данные
  прошлого кадра после исчезновения producer'а.
- Внутри фазы pass'ы сортируются как DAG (`after` + порядок материала);
  цикл откатывает порядок к каноническому с WARN.
- Ошибка компиляции/layout'а пропускает пасс, остальные живут; базовый
  материал не отменяется.

## 4. Ограничения

- Только главная камера: planar/probe capture/PathTrace используют базовый
  материал; у `base_pass: false` его нет, поэтому pass-only инстанс в этих
  представлениях отсутствует.
- Пользовательские ресурсы — D2 render targets, не storage/3D-текстуры;
  MSAA нет.
- Глобальная `rt.depth` — D32Float; stencil доступен в custom depth-target
  с `depth32float_stencil8`/`depth24plus_stencil8`.
- Лимиты: 128 pass-draw слотов на кадр, 128 значений SG-страниц; custom
  targets живут в кэше `FrameResources` и не вытесняются по материалу.
- Тени/velocity по умолчанию даёт базовый проход; pass пишет их только
  явно.

## 5. Редактор

В инспекторе объекта с материалом `.gmat` секция «Проходы материала»
позволяет включать `base_pass`, добавлять и перемещать проходы, выбирать
имя, фазу, `geometry|fullscreen` и шейдер, открывать граф. Раскрывающиеся
разделы содержат:

- **Render Targets**: создание, имя, формат и масштаб 0.25–1.0; переименование
  обновляет локальные ссылки, удаление цели с существующими ссылками блокируется.
- **Расширенные настройки прохода**: `cull`, `Color Attachments` (MRT, цель,
  load/store/clear, режимы blend, кастомные color/alpha factors и RGBA mask),
  Depth/Stencil (цель, compare, write/output, load/store/clear, reference,
  маски и операции для front/back).
- **Зависимости `after`**: выбор существующих проходов того же материала и
  загруженных внешних материалов; исключаются ссылки на более поздние фазы
  и проходы той же фазы, удаляются устаревшие ссылки. Внешние зависимости
  в `.gmat` имеют вид `uid/pass`.
- **Чтение буферов**: собственные и внешние material targets,
  `Sample|Load` с ограничением `Sample` для filterable float, имя
  `pass-target-read`, назначение и снятие внешнего `.gmat`.
- **Параметры/Keywords**: типизированные overrides графа, сброс,
  статические bool-keywords, UV transform текстур и массивы.

Состав пинов `material-pass-output` должен соответствовать числу цветовых
вложений; несовместимые цели маркируются предупреждением. Для невалидных
комбинаций, которые не блокируются виджетами, сохраняется runtime-валидация
`World`/рендерера. Расширенные поля по-прежнему можно редактировать вручную
в YAML `.gmat`; формат файла не меняется.

## 6. Смоук

`cargo run -p graphon_app --bin material_pass_smoke` — базовая сцена +
geometry writer в custom RGBA16F + custom depth/stencil, затем fullscreen
reader читает custom target и пишет `gi_applied`. Отдельный A/B проверяет,
что смешанный
sectioned/whole-mesh мир с `base_pass: false` и пустым pass-list совпадает
с миром без этих инстансов. Результат — `artifacts/material_pass_smoke.png`.

## Экспорт typed target в Free Graph (PreLighting)

`targets[].sample_count` в `.gmat`: 1 (по умолчанию, отсутствует в старых
ассетах) или 4. Все color/depth attachments **одного** render pass должны
иметь одинаковые размер и число samples. Кадровые targets по-прежнему используют
один сэмпл на пиксель; для 4× используйте material-local attachments.
Например, в существующем материале:

~~~yaml
targets:
  - name: mscolor
    format: rgba8unorm
    sample_count: 4
  - name: msdepth
    format: depth32float
    sample_count: 4
~~~

Пишущий MaterialPass должен быть активен в `pre_lighting`, а его color/depth
выходы должны ссылаться на эти targets. Инициализируйте цель через
`load: clear`, завершите `store: store`. Следующие записи с `load: load`
допустимы после инициализации в этом же кадре. `discard`, поздний, отсутствующий
или отключённый producer не предоставляет Free Graph старое содержимое.
Для чтения в Free Graph назначьте ресурсу `texture: target:<числовой uid .gmat>:mscolor`
или `target:<uid>:msdepth`. Для 4× укажите `texture_multisampled_2d<f32>`
или `texture_depth_multisampled_2d` и `textureLoad(texture, xy, sample_index)`
(0..3, **не** mip). Для 1× требуется соответствующая single-sample декларация.
Это реальные GPU attachments, не файлы, не 4× копии single-sample RT и не
автоматический resolve. Форматы используют гарантированные возможности
созданного устройства; неподдерживаемые сочетания не аллоцируются.

Регрессии: `material_target_sample_count_round_trip_and_mixed_attachments`,
`material_target_samples_export_requires_current_initialization_and_valid_store`;
аппаратный сквозной тест: `material_target_samples_full_frame_gpu` в
`graphon_app --lib` с `-- --ignored --nocapture`.
