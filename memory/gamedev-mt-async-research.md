---
name: gamedev-mt-async-research
description: Интернет-исследование 11-15 — асинхронность и многопоточность в
  игровых движках (фибры, task graph, ECS-планировщики, wgpu) — итоги с
  источниками
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_7e187fa4-fa4e-4bd6-806b-55956022c190
---

Исследование 11-15 по запросу пользователя («особенности реализации асинхронности и многопоточности в игровых движках»). Контекст — [[open-issues-status]]: у GraphonEngine классический sim/render сплит, пользователь перебирает ручки потока (PRIO/AFFINITY).

## Спектр моделей (от простого к сложному)
1. **Task graph (Unreal)**: у задачи счётчик нерешённых предусловий; предок завершён → `fetch_sub(1, acq_rel)`, кто увидел 1 — ставит потомка в очередь. Хитрость: старт с «builder hold» (`openPrereqs = 1`), чтобы быстрый предок не улетел, пока граф собирается. UE::Tasks: `Pipe` — сериализация не-потокобезопасного состояния без пиннинга к именованному потоку.
2. **Work stealing (Chase-Lev)**: пер-воркер дек, владелец LIFO с низа, воры FIFO с верха. Гранулярность: джоб ≥ ~1 мкс работы (очередь ~10 нс/op); Naughty Dog — 800–1000 джобов/кадр.
3. **Fibers (Naughty Dog, GDC 2015, Gyrling)**: поток — исполнитель (пин к ядрам), фибр — контекст. 6 воркеров, 160 фибров (128×64 КиБ + 32×512 КиБ стеков), 3 приоритетные очереди. `waitForCounter(n)` паркует фибр и переключает воркера — «ожидание» в любом месте кода без простоя потока; переключение — десятки циклов против ~1 мкс у OS.
4. **ECS-планировщик (Unity DOTS, Bevy)**: параллелизм выводится из декларированного доступа (Query/Res); Unity ловит конфликтные записи в момент schedule (проверки вырезаются в релизе).

Общий потолок: `max(T₁/P, T∞)` — работа/ядра и критический путь.

## Destiny (GDC 2015, advances.realtimerendering.com/destiny/gdc_2015)
Отказ от сплита «game thread vs render thread» — почти весь движок джоб-граф, выделенных потоков минимум. GraphonEngine сейчас на классическом сплите (этот доклад — прямой «следующий шаг» по литературе).

## Асинхронность в геймплее
- Корутины — фреймовый шедулер («проснуться через N кадров»); async/await — I/O и фон. Консенсус: геймплей — фреймовый шедулер, I/O — асинхронный, не смешивать.
- Rust: Bevy сознательно не делает геймплей async; `bevy_tasks` — scoped fork-join; сторонний bevy_defer — однопоточный async-рантайм на главном потоке. Behavior-граф GraphonEngine (Sequence-ноды) — по сути тот же фрейм-шедулер.

## GPU/wgpu (ближе к стеку движка)
Device/Queue `Send+Sync` (arcanization). Паттерн: один CommandEncoder на рабочий поток → собранные CommandBuffer'ы в один submit (Doom Eternal — канон параллельной записи). Render Bundles — предзапись повторяющихся последовательностей. Порядок/зависимости живут на GPU-стороне.

Обновление 2026-11-27 по установленным исходникам wgpu/wgpu-hal 30.0.1 и первоисточникам API: публичная модель — ровно одна `Queue` на `Device`; DX12 создаёт только DIRECT queue/lists, Vulkan — одну graphics-очередь family 0. Публичных async-compute/нескольких очередей, priorities и multi-GPU API нет; `as_hal` не даёт готовой второй очереди и требует ручной синхронизации вне resource tracker. Разные `queue.submit` сериализуются (DX12 — последовательные `ExecuteCommandLists`; Vulkan HAL — relay semaphores). Несколько CB одного submit уходят одним native submission: DX12 может перекрыть command lists внутри `ExecuteCommandLists`, Vulkan submission order сам по себе НЕ создаёт execution/memory dependency. Перекрытие возможно только при отсутствии ресурсных конфликтов и НЕ гарантировано; дополнительные CB порождают Transit-CB/барьеры и могут ухудшить кадр. Первоисточники: Microsoft `ID3D12CommandQueue::ExecuteCommandLists` — https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12commandqueue-executecommandlists ; Vulkan `vkQueueSubmit` — https://docs.vulkan.org/refpages/latest/refpages/source/vkQueueSubmit.html . Проекция на текущий GPU-разбор — [[gpu-parallelism-analysis]].

Терминологическое уточнение 2026-11-27: «wgpu не поддерживает асинхронность» — неверно. Поддерживаются асинхронная работа GPU относительно CPU (`queue.submit` не ждёт завершения кадра), `map_async` + неблокирующие readback/`Device::poll`, а также параллельный CPU encode несколькими encoders. Отсутствует именно dedicated async compute через отдельную compute-only queue и несколько graphics/compute queues на Device; возможное driver-level перекрытие независимых команд одного submission — отдельная, не гарантированная возможность.

## Ловушки
False sharing (пер-воркер счётчики `alignas(64)`); oversubscription (воркеров = ядер −1); SMT (<1.1× на двух воркерах физического ядра — аргумент за GRAPHON_THREAD_AFFINITY); приоритетная инверсия; x86 TSO прощает ordering, ARM — нет (TSan, слабое железо); ABA (теги/эпохи); спин с `_mm_pause()` + таймаут + фолбэк на futex.

## Проекция на GraphonEngine (проговорено пользователю)
Слои «фреймовый пайплайнинг» и «темп от рендер-потока» уже есть. Точки роста по литературе: (а) параллельный CPU encode и (б) джоб-система для prep (packing/uniforms — остаточный гэп). Обновление 2026-11-27: для (а) выбраны независимые encoder'ы на НЕПРЕРЫВНЫХ диапазонах фиксированного списка стадий и один ordered submit — GPU-зависимости не мешают параллельному CPU encode, runtime DAG не нужен. Подробный план и блокеры — [[parallel-encode-plan]].

## Источники
- GDC Vault: Parallelizing the Naughty Dog Engine Using Fibers — https://www.gdcvault.com/play/1022186/
- Destiny's Multi-threaded Renderer Architecture — https://advances.realtimerendering.com/destiny/gdc_2015
- Job Systems from Scratch (детали task graph/work stealing/фибров/ловушек) — https://mightyprofessionalgaming.com/tutorials/job-systems-from-scratch
- Unity DOTS ParallelFor — https://docs.unity3d.com/Packages/com.unity.entities@0.51/manual/parallelfor-jobs.html
- Overwatch ECS (GDC 2017) — https://www.gdcvault.com/play/1024001/
- bevy.org/news/bevy-0-2 (отход от Rayon); crates.io: bevy_tasks, bevy_defer
- wgpu #5322 (multithreaded example), users.rust-lang.org/t/threading-via-wgpu/123625
- ourmachinery.com/post/fiber-based-job-system — домен умер (ENOTFOUND), есть только в архиве
