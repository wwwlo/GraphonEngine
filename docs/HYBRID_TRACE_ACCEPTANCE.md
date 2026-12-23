# Hybrid Trace Backend P0.4 — приёмка

**Результат:** реализован самостоятельный GPU-resident backend ближайшего попадания. Это P0.4, не интеграция в SSRTGI (P0.5) или Ambient Cube GI (P0.6). Политика по умолчанию обычных проходов не менялась.

- [Контракт, алгоритм, WGSL и физические тесты](HYBRID_TRACE_BACKEND.md).
- [Renderer scene provider, измерения и воспроизведение](HYBRID_TRACE_SCENE.md).
- [Независимый f64 oracle](../scripts/hybrid_trace_oracle.py).

### Точность и гарантии

Один смешанный BVH, с ограничением текущим ближайшим hit_t. SDF только рельефа; остальные Sphere/OBB не пропускаются. Для каждого terrain interval используется консервативная оценка clearance по валидному lattice witness, с вычетом ошибки R16, дискретизации и FP32. Евклидов шар должен строго покрывать пропускаемый участок. Пограничные, тонкие, недоказанные и неизвестные интервалы проверяются точными треугольниками через micro-BVH. Неизвестная область не считается пустой. Позиция, нормаль именно пересечённой грани, stable u64 object_id, primitive/face ID и PBR-запись материала возвращаются в 96-байтном HybridHit. Material record — не textured hit shading. Если исходная точная геометрия ещё не подготовлена (а не только страница SDF), provider честно выдаёт Pending/Unavailable.

Реальные проверки RTX 4070 Ti Vulkan 581.80:
- Синтетика: 342 луча × 7 состояний, тонкая поверхность 4 мм, дырки, неверная старшая половина generation/source key, forced seam, 192 м cut, нулевой step budget, inside sphere/OBB, tmin/tmax, one-ULP и равноглубинные tie cases. Все принятые hit payload совпали побайтно. Устройство с 4 storage bindings проверено с exact fallback.
- test_terrain: камера 1, 78 480 изначальных треугольников, 11 607 сохранённых sphere и 55 OBB прокси. Финальный direct harness: 36 диагностических групп × 4096 лучей = 147 456 сравнений (включая control/step sweep), 0 несовпадений, 0 invalid. Результат clean и diagnostic pipeline совпадает. Cornell без рельефа: 8 исходных прокси, 3×4096, 0 несовпадений, без clipmap allocation.
- Независимая проверка по исходным треугольникам, полному перебору аналитических прокси и исходному material CSV: warm 3640 / moving_edit 2048 / cut192 1439 = **7127** выборочных лучей, 0 ошибок; максимальная |Δt| 0.000078515 м, min dot normals 0.999999867. JSON: target/hybrid-trace/scene-terrain-nearest/{warm,moving-edit,cut}-root-oracle.json. Дополнительный независимый oracle после edit recovery: 1024 луча, 0 ошибок, max |Δt| 0.0000125 м.
- После cut + возврат требуется 1535 следующих update frames до полной residency; после изменения исходной геометрии, публикации exact source и первого нового обновления полный fill за 1536 frames. При этом все проверенные холодные/промежуточные/полные hit payload совпали. При 10 м/с simulated travel 140 fps backlog в конце 420 frames: axis 3712, diagonal 4172 pages. Это не измерение FPS редактора.

### Производительность, не кадры в секунду

Direct GPU query, 4096 одинаковых лучей, чистый ABBA с выключенными counters/diagnostic readback. Proxy-only (иной набор геометрии) p50 1.055 ms — только контекст.

| Режим | Точный terrain + Proxy p50 / p95 / p99, мс | Hybrid, мс |
|---|---:|---:|
| Cold | 1.586 / 1.784 / 1.936 | 1.609 / 1.782 / 1.969 |
| Warm, 128 samples/mode | 1.586 / 1.757 / 1.784 | 1.705 / 1.875 / 1.897 |
| Warm, cap 1 | 1.585 / 1.764 / 1.779 | 1.659 / 1.717 / 1.856 |

При прогретом поле 1113 целых terrain intervals отклонены сертификатом; exact fallback всё ещё нужен 2964/4096 (72.36%) лучей. В режиме cap 8 прирост времени p50 +7.5%; cap 1 +4.6% (дешевле, но выигрыша нет). Поэтому backend готов как **явный API**, не как новая настройка по умолчанию. Цена прямых запросов не равна цене полного кадра. Для P0.5 нужен реальный профиль потребителя и устранение остаточного traversal/fallback bottleneck. Режимы SSRTGI/AC в данном этапе не подключены.

Логические allocations для opt-in provider: immutable mixed arena 9 809 952 B, provenance IDs 108 856 B; terrain payload совместно используется clipmap, отдельная legacy typed GI arena может дополнительно существовать, только если включена независимым режимом. P0.3 dense textures =12 MiB, отдельно от metadata/staging/index. Результат HybridHit — 96 B на луч.

### Сборка

master, HEAD 10c255af, без коммита или push. Официальный Debug build успешно завершился за 7.15 с. Штатный exe test_terrain smoke: responding HWND, корректный заголовок GraphonEngine / test_terrain / debug, exit 0. EXE/ PDB SHA-256:

- target/debug/graphon_app.exe: 05FDABE0CEED5C1A5164048D80A1000A169CE74542AF5D4FCBEC583804D70C7A
- target/debug/graphon_app.pdb: 8BAE63C3E2C478A9126F888AA2EEEE8281F3305AF716888E0194D42B6F35A1D8

Резервная копия предыдущего Debug: target/hybrid-trace/before-install/. Файлы обеих сцен (и .meta), реальный editor_settings.yaml и profiler_history.csv проверены SHA-256, не изменились относительно начала задачи.

Full renderer: 1120 passed / 2 известные до P0.4 ошибки demo_glass / 56 ignored. Отдельные hardware tests запущены вручную. Полные логи target/hybrid-trace/core и scene-terrain-nearest/summary.json, scene-terrain-recovery.log, official-build.log, editor-smoke.log.


Дополнительная финальная физическая проверка всех уровней: 18 816 точек f64, 801 сертифицированных L0, 2716 L1, 3645 L2, 6496 положительных clearance, 11 654 корректных unknown; 0 небезопасных шагов. После сдвига камеры обратно весь тест 342×7 снова GREEN. Лог target/hybrid-trace/core/all-levels-fixture.log. Суммарно 8151 независимых лучей test_terrain вместе с recovery.
