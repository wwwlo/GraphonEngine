# WebRay / Path Trace: что на самом деле трассируется

**Навигация.** [38 GPU-таймеров и паритет staging](WEBRAY_GPU_PROFILE.md) · [Модель temporal/spatial reuse и ограничения](WEBRAY_ADAPTIVE_GI.md) · [Проверенные счётчики четырёх вариантов](webray_acceptance/path-counts.json). Профилировочный и адаптивный варианты опциональны: не включать их вместо основного estimator на основании одного scene/backend.

## Как читать результаты

- **WebRay GI.** Видимая поверхность уже известна из G-buffer. Очередь первичных лучей камеры не создаётся. В исходном estimator на каждом пикселе с глубиной < 1 запускаются четыре косинусных пути. Небо тратит ноль. Каждый путь делает до четырёх closest-hit запросов (индексы 0–3), плюс отдельные NEE any-hit к подходящим источникам. Глубина отскоков не равна числу исходных лучей. В адаптивном режиме число новых путей видно в отдельной диагностике.
- **DebugView::PathTrace** запускает один jittered путь из камеры на пиксель. MAX_BOUNCES=4 означает до пяти closest-hit запросов (индексы 0–4); для camera + triangles отдельный opt-in GRAPHON_RT_WAVEFRONT=1 может компактировать очередь. Это не GI WebRay. При отсутствии wavefront или в proxy mode используется fused shader.
- Размер compute-сетки = ceil(internal_width / 8) × ceil(internal_height / 8), workgroup 8×8. Проверка textureDimensions(pt_display) отбрасывает хвост. На снятом authored test_terrain viewport и внутренний PT **1280×720**, 160×90 workgroups, 921 600 пикселей. Столбец CPU encode не измеряет время шейдера.
- При **Proxy** пересечения считаются в compute по одному дереву аналитических sphere/OBB. SoftwareTriangles обходит TLAS, затем локальный BLAS mesh, пересекает треугольники, проверяет material/alpha и учитывает теневые лучи от NEE. EXPERIMENTAL_RAY_QUERY на устройстве ещё не значит, что он использован: необходимы triangle mode, готовая native AS и включённый mapping. Native fixture дополнительно требует ненулевые native_instances и наблюдаемые ray-query candidates; внутренние проверки AABB/треугольников драйвер не предоставляет. Возвращаемый native candidate **не** равен всем primitive tests.
- Число кандидатов/узлов не является временем GPU. В split профиле traversal включает стоимость получения hit/material, в зависимости от backend; shading включает NEE, а с ним теневые traversal. Это расписание diagnostic dispatch, не разрез одного fused GPU-таймера. Ошибочно складывать вложенные подытоги и добавлять к ним время целого кадра.
- Исторический пользовательский CSV: 300 строк, только 82 ненулевых GPU-замера. На них p50/p95 path_trace = **645.294/787.976 ms**, GPU кадр = **653.350/795.721 ms**. Во всех строках triangle acceleration counters = 0. Отсутствие timing pair не означает бесплатный кадр. [Сводка и ограничения](webray_acceptance/historical-profile.json).
- Отдельный preflight на старом Debug-бинарнике: RTX 4070 Ti / Vulkan 581.80, 4 warm + 8 измерений, полностью исходная сцена, 11 640 экземпляров, 4 Surface + 1 Sky Graph, 0 punctual lights, backend Proxy. Медиана fused trace 1096.58 ms (p95 nearest-rank 1104.51); GPU кадр 1102.37/1110.00 ms. Это **не** A/B нового алгоритма. [Флаги и размеры](webray_acceptance/preflight/manifest.txt), [query pairs](webray_acceptance/preflight/passes.csv).

## Аппаратный smoke (финальный Debug, 80×48)

На RTX 4070 Ti / Vulkan 581.80 SHA-256 исполняемого probe начинается с e4ffc82f. На Cornell, кадр 6 из отдельного diagnostic run: 3 725 видимых приёмников → 14 900 новых GI-путей. Числа **closest-hit вызовов** на глубинах 0/1/2/3: 14 900 / 11 071 / 9 707 / 8 724. Суммарно 215 081 посещение узлов proxy BVH и 566 666 проверок аналитических примитивов (включая прямую освещённость). В отдельной triangle/native сцене с двумя огнями, 8 native instances и одним общим BLAS: 37 690 попаданий + 6 828 промахов, отдельно 57 779 запросов тени, 54 457 кандидатов, показанных rayQueryProceed. Это другой backend и fixture, не сравнительная скорость. Возьмите манифесты и счётчики рядом: [proxy](webray_acceptance/smoke/work/0006-audit.csv), [hardware](webray_acceptance/smoke/native/0006-audit.csv).

## Что доминирует на авторском test_terrain

Кадр 6 из диагностического запуска, входы неизменны: из 921 600 пикселей 403 542 имели поверхность и запустили 1 614 168 начальных GI-путей. Closest-hit вызовы по глубине: 1 614 168 → 1 150 840 → 890 077 → 690 651. Всего 4 345 736 = 3 264 197 попаданий + 1 081 539 промахов. Отдельно 1 639 968 NEE-проверок тени. Все запросы вместе посетили **763 891 662 узла аналитического BVH** и провели **329 159 408 тестов сферы/OBB**. На этом виде нет triangle TLAS, BLAS и native ray query. Исчерпание бюджета на глубине 3 не эквивалентно фактическому продолжению пути после неё. [Подсчёт работы](webray_acceptance/path-counts/terrain-work/0006-audit.csv), [попадания/тени](webray_acceptance/path-counts/terrain-rays/0006-audit.csv).

Две независимые diagnostic копии дали побитно одинаковые таблицы счётчиков для индексов 9, 10 и 11. Например, на кадре 9: **766 427 627 узлов, 332 101 739 примитивных тестов** в обоих процессах. На том же индексе в трёх **других**, performance-only, процессах диспетч fused trace занял **957.11 / 1098.73 / 1107.35 ms**. Разная стоимость при воспроизводимом входе не позволяет приписать всю вариацию счётчику лучей. Это не синхронное чтение пары «время — счётчики» и не доказательство конкретной причины в драйвере. [Повторы и суммы по кадрам](webray_acceptance/repeated-fixed-frame.json).

## Сравнение backend на контролируемой сцене

Cornell-tri 320×180, кадр 6, два огня, восемь instances, общий BLAS 12 треугольников. Software: 7 558 523 посещения TLAS, 3 874 160 BLAS, 3 482 578 вызовов rt_triangle; 491 189 hits и 108 873 misses, 809 452 дополнительных теневых запросов. Hardware: ни одного посещения software-дерева; 642 616 кандидатов, показанных rayQueryProceed, 491 187 hits и 108 874 misses, 809 448 NEE. У native на последней глубине одного запроса меньше, результаты backend не заявляются побитно равными. На software отдельный staged run (не счётчики) дал p50 traversal + получение материала около 1.90 / 2.28 / 1.98 / 2.17 ms на depths 0..3. В shading включены теневые лучи, поэтому это не стоимость всех пересечений, и делить эти времена на общие primitive tests как «цену одного triangle intersection» некорректно.

Camera PathTrace в той же scene/backend, кадр 6: 57 600 начальных путей (по одному для всех 57 600 пикселей), 52 426 / 36 533 / 30 515 / 25 969 closest-hit вызовов на последующих четырёх глубинах. Это отдельный режим без G-buffer receiver mask.

## V2: качество, бюджет и производительность

Финальный Debug-пробник SHA-256 **f6cdb74286bc3d7dd861c831a7fafaedff2fe878338570fcc259c7f9716fc01a** на том же RTX 4070 Ti / Vulkan 581.80. Одиночные пуски не смешиваются с физическими счётчиками и image readback. Для каждой строки ниже p50/p95 — по GPU timestamps; p95 — nearest rank, не доверительный интервал.

| Проверка | Fixed | Adaptive |
|---|---:|---:|
| Cornell 320×180, 3 запуска, p50 GPU кадра, ms | 1.211 / 1.212 / 1.212 | 1.324 / 1.325 / 1.326 |
| Там же, p50 fused trace, ms | .371 / .372 / .370 | .478 / .479 / .479 |
| Там же, p95 fused trace, ms | .373 / .376 / .374 | .493 / .489 / .490 |
| Статические кадры 19/20/31, raw RMSE к независимому приближённому эталону | .12055 / .12129 / .12841 | .10478 / .10580 / .11321 |
| Те же кадры, resolved HDR RMSE к этому эталону | .04061 / .04237 / .04460 | .04080 / .04224 / .04414 |

Экономия исходящих лучей составляет **16.56 / 16.66 / 17.31%**, но в этой дешёвой proxy-сцене включение P1 **увеличивает p50 кадра на 9.3%**. Обе оценки используют одинаковый экранный фильтр; качество на display примерно сохранилось, а не улучшилось в разы. Исходная реализация была отклонена: она давала display RMSE .105–.113; исправление сохранения дисперсии/валидации подтверждено повторным независимым прогоном. [Полные сравнительные метрики](webray_acceptance/quality-v2-cornell.json), [три пары каждого режима](webray_acceptance/quality-v2-cornell-perf.json), [отклонённый V1](webray_acceptance/rejected-v1/static.json).

При смене света, окклюдера, неба или камеры на контрольном кадре все видимые приёмники снова выпустили по 4 луча, 0 приняли temporal/spatial source. Глубина совпала, raw RGB и **pt_display RGB побитно совпали** со свежим renderer, построенным непосредственно на том же RNG/frame index. Fogged и конечный экран с пустыми историями всего renderer различаются: это не общий тест на отсутствие шлейфа за пределами WebRay. [Проверка холодного сброса](webray_acceptance/quality-v2-cold.json). Нечётные размеры 81×91: последний столбец во всех трёх кадрах содержал 3 приёмника с 1 лучом и 88 с 4, ни одного с 7. Суммарный бюджет любой полной пары не превысил 8. [Контракт края](webray_acceptance/odd-edge-v2.json).

**Авторская test_terrain**: проверенный произвольный Sky Graph → fail-closed, 0 заимствований, все покрытые пиксели по 4 луча. Включение флага всё-таки резервирует дополнительные **88 473 616 B** sample history (на Cornell +5 529 616 B); по умолчанию дополнительный хвост 0 B. Raw GI, resolved HDR и финальный экран совпали; ранее существующие нечисловые значения в downstream fogged одинаковы в обоих вариантах, поэтому этот буфер не является безусловно валидным HDR. Три чистых V2 p50 fused trace fixed → adaptive: 188.31→199.09 / 187.29→199.32 / 187.96→198.88 ms, то есть около 6% дополнительных затрат без экономии лучей; p95 fixed **192.44 / 828.65 / 196.23**, adaptive 206.02 / 202.32 / 205.82 ms. Столь сильный одиночный выброс сохраняем в результатах. Причина смены кластера GPU-времён между сборками не установлена. [Качество terrain](webray_acceptance/quality-v2-terrain.json), [все три пары timings](webray_acceptance/quality-v2-terrain-perf.json).

**Чувствительность к разрешению, не новый алгоритм.** На одной камере, при неизменных 16:9, authored scale=1, fixed estimator, p50 fused trace при 1280×720 = 185.81 / 186.50 / 186.16 ms, при 640×360 = 144.75 / 144.15 / 145.78 ms. В этой серии в 4 раза меньше пикселей дали около 22% экономии времени trace. Вместе изменились сетка G-buffer и trace; это не реализация отдельного half-resolution GI. [Измерения по запускам](webray_acceptance/quality-v2-scale.json).

**Eligible software triangles.** В отдельном Cornell-tri 320×180 (2 огня, восемь instances, один общий BLAS) изолированная A/B-пара 8 warm +16 measured дала p50 trace 23.064 → 22.542 ms, p50 GPU кадра 24.046 → 23.547 ms. p95 при этом хуже: trace 23.831 → 24.338, кадр 24.810 → 25.337 ms. Это один контроль, а не воспроизводимое преимущество на любых мешах. Не переносить абсолютную RMSE proxy-эталона на этот backend. [GPU queries](webray_acceptance/quality-v2-triangle-perf.json); [фактические лучи и отклонение относительно fixed, не абсолютная ошибка](webray_acceptance/quality-v2-triangle.json).

**Почему не обещаем многократное ускорение.** В замороженном V1 стадийный profiler на terrain показывал около 3.7× меньшую медиану кадра против данного fused binary. На финальном V2 при тех же входах и двух независимых no-readback запусках AB/BA картина иная:

| GPU whole frame ms, 8 warm + 8 измерений | Fixed fused p50 / p95 | Staged diagnostic backend p50 / p95 |
|---|---:|---:|
| AB | 191.005 / 202.435 | 184.474 / 185.240 |
| BA | 192.482 / 194.291 | 184.295 / 186.601 |

Это **3.4–4.3%** разницы медиан полного кадра, а не 3.7× на итоговой сборке. Все 16 пар кадров имели меньшую стоимость стадийного варианта, но p95 при n=8 — максимум, а один адаптер и одна камера не доказывают универсальной выгоды. Для итогового V2 внутри профайлера: raygen 1.07 ms; traversal+material по четырём глубинам 129.87–129.90 ms; shading с отдельными NEE visibility запросами 48.12–48.22 ms; финальное сведение 0.168–0.169 ms; temporal accumulator 0.108 ms (p50 по отдельным прогонам). Вторичные глубины 1–3, **уже включённые** в эти числа, имеют p50 140.89–141.12 ms. Сумма 38 независимых GPU диапазонов на кадре имеет свою p50 179.32–179.40 ms. Fused trace без temporal и иной staging — 185.98/187.51 ms; это не равные наборы операций. [Полная таблица и состав фаз](WEBRAY_GPU_PROFILE.md).

**Первичные данные финальной серии.** [Скачать evidence-v2.zip](webray_acceptance/evidence-v2.zip): GPU timing CSV, manifests, хеши входов и независимый HDR-референс. Время из диагностических readback-процессов не использовать вместо perf-only. В архиве сохранены форматы/размеры, используемые backend и feature flags; это не executable и не скриншоты редактора. SHA-256: 4883fe51aa6fdf1931ef7722ff65236d4373d01328db9c8128e35a81562f56e3.

## Повторение

Из корня репозитория, после Debug-сборки transport_scene_probe, без наследуемых GRAPHON_* и TRANSPORT_* переменных:

    py -3.12 scripts/webray_audit.py counts target/webray/counts
    py -3.12 scripts/webray_audit_report.py counts target/webray/counts --out target/webray/counts.json
    py -3.12 scripts/webray_audit.py reference target/webray/ref
    py -3.12 scripts/webray_audit.py adaptive target/webray/adaptive
    py -3.12 scripts/webray_audit_report.py quality target/webray/adaptive --reference target/webray/ref/cornell --out target/webray/adaptive.json
    py -3.12 scripts/webray_audit.py perf target/webray/perf
    py -3.12 scripts/webray_audit_report.py performance target/webray/perf --out target/webray/perf.json

terrain-quality и terrain-perf используют авторскую камеру без подмены её геометрии, материалов, неба или масштаба. counts отдельно сравнивает work и rays на одинаковых последовательностях кадров; скрипт требует совпадения общего числа closest-hit запросов и суммы hits+misses. reference на статическом Cornell усредняет 128 полноскоростных сырых кадров, начиная с индекса 40; это приближение, не аналитический эталон. Кадры приёмки имеют другие RNG-индексы. Времена диагностических readback, reference и счётчиков не использовать как benchmark.
