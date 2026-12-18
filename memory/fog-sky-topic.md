---
name: fog-sky-topic
description: Froxel fog/local volumes/temporal — R8 reactive mask, center reprojection, 8 Z-субсэмплов и открытая живая проверка
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Туман и небо

Обновлено 2026-11-29 после воспроизведения стрейфа на закладке 1 `test_terrain.ges` и исправления temporal-репроекции/локального объёма.

## Действующие правила
- Единый двухпроходный froxel-туман: compute scatter в пару RGBA16F-томов screen/16×64 slices (ping-pong), затем fullscreen apply по 64 slices; `fogged = T·scene + inscatter` идёт в TAA. Плотность менять в scatter, apply модель не знает.
- Глобальный высотный профиль: `density·exp(-max(world.y,0)·height_falloff)`, дефолты `density=0.004`, `height_falloff=0.15`; ниже `y=0` плотность не растёт. Z-сетка линейна по `[near,min(cam_far,max_distance)]`, дефолт 300 м; это не linear start/end.
- Temporal fog: таблица 64 Halton-фаз индексируется **integer-hash номера кадра**, EMA alpha 0.06. Сэмпл освещения строится через текущую `inv_view_proj`; **репроецируется центр фрокселя `center_world`, не jittered world**. История по Z читается как `slice_prev / slices`: `slice_prev` уже непрерывная координата в срезах, дополнительный `+0.5` ставил выборку на границу следующего среза и размывал/гасил объём.
- Регулярный обход `×13 mod 64` создавал когерентную орбиту в EMA и motion shimmer/хвост; не возвращать. При motion < `FOG_STATIC_EPS=0.001` jitter/god-rays seed заморожены, при движении — hashed order.
- **Speed-reset FOG_FAST_LO/HI удалён:** мировая репроекция валидна и на быстрой орбите; reset остаётся по `fog_scene_key` и при истории вне frustum. `wind.w` нужен для static freeze и reactive TAA, а не для отключения EMA по скорости.
- Ping-pong: parity 0 = hist B/out A, parity 1 = hist A/out B; apply читает том текущего scatter. Исходные `groups.rs` и пересоздание `ensure.rs` должны совпадать.
- Дизер после temporal accumulator статический per-pixel; кадровый IGN после EMA даёт дрожание/полосы, особенно для reactive-пикселей.

## Локальные FogVolume и reactive TAA
- Локальная плотность идёт в общую экстинкцию, но **не в белый sun/ambient/point scatter глобального тумана**: сохранять `base_density` до добавления volumes, итог `scatter·base_density + vol_scatter`. Иначе белое освещение перекрывает `tint`; пользователь подтвердил дефект «цвет не работает».
- **Локальные объёмы интегрируются в 8 фиксированных Z-точках каждого среза в центре XY-фрокселя.** При `far=500` срез ≈7.8 м, объём радиусом 4.7 м покрывался 1–2 срезами: один случайный сэмпл то попадал, то терял объём. Фиксированное усреднение убирает зависимость от temporal-фазы и стоя/в движении; глобальный jitter этим не заменяется.
- `fog_apply` имеет два attachment: HDR `fogged` и **R8Unorm `fog_mask`** с `1-transmittance` (с учётом sky blend). Нельзя использовать alpha fogged: у R11G11B10 его нет, а стекло/outline перезаписывают alpha на RGBA16F.
- TAA binding 9 = префикс FogParams с `wind.w`, binding 10 = `fog_mask`. При `wind.w >= 0.001` и `fog_mask > 0.9` используется текущий кадр (`alpha=1`): плотный туман имеет собственный параллакс и froxel-историю. Прозрачный туман, остальная геометрия и статичная камера сохраняют обычный TAA.
- Граф содержит ресурс `fog_mask` с write в `volumetric_fog` и read в `taa`; `docs/RENDER_PIPELINE.md` синхронизирован. Добавление маски не меняет stage order.
- `vol_scatter` не умножать на глобальную плотность повторно. Luma8 uploads требуют bytes_per_row кратности 256; `meta` — reserved WGSL keyword.

## Проверка и диагностика
- `FOG_TRAIL_DIAG=1 cargo run -p graphon_app --bin fog_temporal_smoke` — вертикальный A/B EMA×TAA; `FOG_TERRAIN_DIAG=1` — искусственный terrain fixture; `FOG_TERRAIN_ORBIT=1` — быстрая орбита. Каждая комбинация обязана создавать новый Renderer: общий temporal state контаминирует серии.
- **Точный пользовательский случай:** `FOG_TERRAIN_SAVED=1` загружает `test_terrain.ges`, закладку 1 и render/editor settings, снимает parked/strafe/TAA-off/fog-off. `FOG_SAVED_REFERENCE=1` создаёт статичные эталоны тех же поз и номеров кадров; `FOG_SAVED_OUT=<dir>` разводит A/B. Орбитальная закладка нормализуется в эквивалентную free camera, чтобы `shift_camera` не был молчаливым no-op.
- Движение нельзя оценивать только по raw adjacent-frame MAD: законный параллакс доминирует. Сравнивать одинаковые позы с прогретым статичным Renderer и смотреть ROI/центроид/размер/интеграл объекта плюс финальные PNG.
- Terrain fixture поднимает объём над террейн и уменьшает tint только **в памяти**, отключает flares/пост и использует `photo=true`; исходный ассет не менять. Контроль `density=0` подтвердил, что белый круг был FogVolume, а не гизмо/lens flare.
- Hashed order до center/локального фикса: vertical MAD `12.303→5.253`, основной smoke MAD on/off `0.301→0.092`, parked `0.000`. После center/8Z фикса на закладке 1: parked settled MAD `0.0000`; moving/static red ROI MAD `13.15→1.35`; red integral moving/reference `9.46/9.72` вместо `1.86/14.13`. Стандартный smoke: MAD on/off `0.037`, parked/off `0.041`; 763 render tests, WGSL parse/examples, fmt и профильный clippy зелёные. Набор изменений остаётся uncommitted.
- Не возвращать отклонённые варианты: единая нулевая фаза глобально гасит/смещает огонь; spatial per-froxel фаза хуже hash; alpha-маска fogged недопустима; широкий reactive `>0.01` отключает TAA слишком агрессивно (порог сужен до `>0.9`). Локальные 8Z и center reprojection не являются возвратом глобальной нулевой фазы.
- Основная стоимость при scale 2 была в `fog_apply`, не froxel scatter; кандидат — half-res apply + bilateral upsample.

## Открыто
- **Живой A/B в редакторе после center-reprojection/8Z ещё не выполнен.** Headless GPU на точной закладке 1 зелёный, но пользовательского подтверждения нет. Фикс закоммичен 2026-11-29 (`bcf688e3a`), дерево по fog чистое.
- GI/PT/SSR fallbacks не видят HDRI/sky bake: при добавлении обязательно включить sky key в `gi_scene_key`/`pt_scene_key`.
- HDRI mipmaps против horizon shimmer и IBL; PT продолжает procedural sky.
- Blue noise вместо Halton/hash phases; volumetric shadow maps вместо point atlas sampling.
- Отдельный perspective TAA projection-jitter дефект вынесен в [[taa-postfx-topic]]; он не исправлялся в fog fix.

## Обновление 2026-12-18
- Локальные объёмы: bounding-боксы и RGBA 3D-атласы; SG-ноды position/UVW; освещение берёт CSM и point-shadow. Self-shadow `shadow_steps` default 0 (clamp 8), `shadow_distance` default 8 м (0.1–100); солнце — CSM, локальные источники — максимум 2 дополнительных сэмпла.
- Bindings: b5 sun atlas, b6 comparison sampler, b7 point atlas (`resources/volume.rs`, `volume_graph.wgsl`).
- Открыто: half-res `fog_apply` с bilateral upsample не сделан; volumetric shadow maps вместо point-atlas; GI/PT/SSR fallback не видят sky bake — при добавлении нужен sky key в `gi_scene_key`/`pt_scene_key`.
