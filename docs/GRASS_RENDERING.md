# GraphonEngine — исследование: рендеринг травы

Дата: 2026-11-07. Статус в движке: **системы нет** (grep по `grass`/`vegetation`/
`foliage`/`scatter` — ноль релевантных совпадений; `.geterrain` отсутствует;
smoke-фикстуры террейна `assets/scenes/test_terrain.ges` — единственная связь).
Документ — обзор индустриальных подходов и вывод «что переносить в wgpu».

---

## 1. Таксономия подходов

От дешёвого к дорогому:

1. **Текстурирование террейна** — «трава» как часть материала земли. База,
   на которую всегда опираются дальние LOD.
2. **Билборды/карточки** — крест-накрест плоскости, GPU Gems 1 гл. 7.
   До сих пор основа среднего пояса в AAA.
3. **Кластеры (меши 100–150 вершин)** — штатный путь Unity terrain details
   и UE4/UE5 grass tool; 80.lv «Creating Next-Gen Grass In UE4».
4. **Сплошные треугольные травинки + инстансинг** — c0de517e (PS4): дорого
   звучит, но сплошное покрытие *заменяет* многослойный шейдинг земли —
   получилось **быстрее, чем без травы**.
5. **Процедурные травинки на GPU** — травинка = кривая Безье, геометрия
   разворачивается в compute/vertex/mesh-шейдере. Современный AAA-стандарт
   (Ghost of Tsushima, HZD, AMD GPUOpen).

## 2. Доклады (первоисточники)

### «Procedural Grass in Ghost of Tsushima» — Wohllaib & Rockenbeck, GDC 2021
- Vault: https://gdcvault.com/play/1027033/ (за подпиской);
  разбор: https://csarko.sh/research/grass-and-trail-realism
- Травинка = **кубическая Безье**, генерируется compute'ом на тайл.
- LOD: 15 вершин близко / 7 далеко, позиции **блендятся через переключение**.
- **Blade folding:** свободные вершины короткой травинки строят вторую
  травинку из той же геометрии.
- **Voronoi-кластеры:** высота/цвет/наклон варьируются на уровне кластера,
  не травинки — пространственная корреляция читается как «естественно».
- Дальние тайлы **удваиваются в размере при том же числе травинок** (3 из 4
  выкидываются); травинки **растягиваются в view space**, если повёрнуты ребром;
  дальний террейн **блендится к цвету кончиков** — густота сохраняется.
- Ветер: **Vector + Noise + Vorticles**; вихри-сферы brute-force; одно поле
  ветра сэмплят трава, фолиадж, ткань, ~100k частиц.
- Тени: **dithered-depth импосторы + screen-space**, полного shadow-пасса нет.
- Одна система карт террейна драйвит тип травы, кластеризацию, размер,
  материал земли.
- ⚠️ Цифра «83 000 травинок за 2,5 мс» из вторых рук — неподтверждена.

### «Between Tech and Art: The Vegetation of Horizon Zero Dawn» — Sanders, GDC 2018
- Слайды: https://media.gdcvault.com/gdc2018/presentations/gilbert_sanders_between_tech_and.pdf
- Node-based vegetation-шейдеры; ярусы LOD травы; ветер в vertex-программах;
  **кастеры теней отдельны от визуальных мешей**. Первоисточник ветровой
  модели для AMD-статьи (§3.4).

### The Witcher 3 — GDC 2014 (CDPR, RedEngine 3)
- Трава **автораспределяется по материалу террейна**; у каждого вида своя
  сетка куллинга; **разнесённые дистанции отрисовки** (стаггер против
  синхронного хард-ката). Цель: «трава сливается с террейном».
- Middleware: SpeedTree (интервью 80.lv про RedEngine 3).

## 3. Vulkan-варианты (что доступно на нашем бэкенде)

### 3.1 Классика
- GPU Gems 1 гл. 7 (instancing): https://developer.nvidia.com/gpugems/gpugems/part-i-natural-effects/chapter-7-rendering-countless-blades-waving-grass
- GPU Gems 2 гл. 3 (geometry instancing), гл. 1 (botany, атласы вариаций).

### 3.2 Безье-травинки + compute-физика + тесселяция (учебный канон)
- https://github.com/wayne-wu/vulkan-grass-rendering (CIS565) + клоны.
- Травинка = 3 контрольные точки; compute: гравитация/восстановление/ветер;
  куллинг: **orientation** (плоска вдоль взгляда), **frustum**,
  **distance-бакеты**; tessellation ~10 уровней.
- ⚠️ Тесселяции в wgpu нет → переносить как VS-оценку Безье или compute-
  генерацию геометрии (см. §5).

### 3.3 GPU-driven инстансинг тайлов: голосование + компактификация
- https://giordi91.github.io/post/grass/ — самый практичный разбор.
- Тайлы с **blue noise** (офлайн, 100×10k точек): любое подмножество
  выглядит естественно → естественный LOD.
- Compute: vote на тайл → wave-scan → compaction; follow-up ядро пишет
  буферы indirect; 4 LOD-бакета = 4 indirect-вызова; один VS на все LOD.
- Цифры: ~14M вершин ≈ 1,5 мс; куллинг ускорил шейдер в 3 раза.
- Ловушки: indirect-буфер требует полноценного transition (не хватает
  write→read barrier); атомики в compaction — contention.
- Близкий вариант: https://thegeeko.me/blog/foliage-rendering/ (2 indirect
  вызова: high/low LOD).

### 3.4 Mesh-шейдеры
- https://gpuopen.com/learn/mesh_shaders/mesh_shaders-procedural_grass_rendering/
- Патч = до 32 травинок × 8 вершин (потолок 256 выходных вершин);
  квадратичная Безье из позиции/направления/высоты; ширина 1.0→0.7→0.3;
  6 треугольников на травинку.
- **Дробный LOD-дроб:** 32→2 травинки по дистанции, остаток дробной части
  компенсируется шириной; общая ширина `maxCount/count` — переходы скрыты.
- Ветер по HZD + `MakePersistentLength` (сохранение длины кривой).
- ⚠️ `VK_EXT_mesh_shader` в wgpu недоступен → маппинг на compute+VS (§5).

### 3.5 Прочее
- vkguide «clutter draws» (particle-инстансинг через VertexID) —
  https://vkguide.dev/docs/ascendant/ascendant_geometry/
- AMD-статья прямо описывает маппинг mesh-shader → VS-инстансинг /
  compute-препасс: вся математика (ветер, LOD, рассеяние) переносима,
  меняется только кто пишет вершины.

## 4. Экосистема Unity (для сравнения моделей)

- **Nature Renderer** (Visual Design Cafe, $99): заменяет рендер terrain
  details; GPU instancing, frustum-куллинг по патчам, **distance fade**,
  тени у мелких деталей, ветер/translucency/вариация (Nature Shaders),
  multi-terrain/camera, floating origin.
- **Nature Instances** (компонент): расстановка >2000 инстансов префабами,
  при этом рендер **сливается с террейн-вегетацией** — два пути расстановки,
  один пайплайн. Рейтинг на сторе 3.0; конфликты с HDRP/GPU Instancer.
- **GPU Instancer** — GPU-driven indirect через ComputeBuffer (ближе всего
  к §3.3). **Stylized Grass Shader** (Staggart) — шейдерный путь.
- В Unity 6 встроенный **GPU Resident Drawer** обгоняет кастомный инстансинг.
- Вывод для GE: модель «компонент расстановки + единый травяной бакет»
  — рабочая и воспроизводимая без GameObject-ов.

## 5. Переносимость в wgpu / GraphonEngine

Доступно: `draw_indirect` (уже используется в двойной тесселяции), compute,
SSBO-эквиваленты (storage buffers), screen-space цепочка (тени-импосторы
лягут в существующий стек).

Недоступно: тесселяция, mesh-шейдеры, subgroup/wave-операции.
Следствия:
- Безье считать в **vertex shader** на инстанс травинки (как советует AMD)
  или генерировать геометрию **compute-проходом** перед draw.
- Compaction без wave-scan: атомики ( contention! ) либо фиксированные
  LOD-бакеты с count из compute в draw_indirect — проще и предсказуемее.
- Тайловый терраин (`terrain.rs`, HeightGrid) даёт высоту и нормаль посадки
  в tangent-фрейме; маску сплатов придётся вводить (сейчас отсутствует).

## 6. Сводка «что забирать»

1. Травинка-Безье, compute на тайл, VS-оценка (GoT + AMD).
2. Voronoi-кластеры как носитель вариации; блендинг дальнего террейна к
   цвету кончиков; view-space растяжение ребром к камере.
3. Дробный LOD счётом травинок + компенсация шириной (AMD).
4. Единое поле ветра (vector + noise + vorticles) на трава/фолиадж/частицы.
5. Тени без shadow-пасса: dithered импосторы + screen-space.
6. Два пути расстановки (рассеяние по маске + «Nature Instances»-список),
   один instance buffer.
7. Правила гигиены (c0de517e): NaN в позициях убивает треугольники;
   геометрия — для покрытия, не реализма; все хаки затухать с дистанцией;
   при сплошном покрытии трава может быть дешевле террейна.

## 7. Ссылки — переиздания кода (референс-реализации)

- Unity по GoT: https://github.com/harlan0103/Grass-Rendering-in-Modern-Game-Engine
- https://haoranliang.com/grass-rendering
- Godot: https://github.com/2Retr0/GodotGrass
- three.js: https://github.com/momentchan/r3f-procedural-grass
- Веб: https://jarl-game.com/blog/2d-gpu-grass-rendering/ (атомиковый
  depth-тест, 2D-вариант)
