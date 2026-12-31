# Object Component System — GraphonEngine

## Где пользоваться
В окне «Параметры» меш-объекта открыть «Компоненты». Кнопка «Добавить компонент» открывает каталог встроенных компонентов и схем .gcs с поиском. «Поведение» и «Звук» являются фильтрами того же интерфейса. Карточка существует только у добавленного компонента; статический меш без FootstepEmitter не показывает риг шагов. В карточке доступны включение, выключение, удаление, сброс, копирование и вставка значений. Перетащить .geb или аудио-ассет на кнопку можно без предварительного добавления пустого компонента. Мультидобавление — одна Undo-транзакция. Буфер компонентных значений внутренний и типизированный; ссылки на сущности другого владельца не вставляются вслепую.

## Архитектура
- `scene/object_components.rs`: ComponentRegistry и типизированное представление существующих данных. ComponentKey привязан к owner ID; для повторяемых .geb сохраняется local ID. Legacy IDs детерминированы и не материализуются на чтении; новые слоты имеют разделённую область ID. AudioSource использует стабильный ID существующего дочернего AudioEmitter. Прежние поля сцены не заменены вторым хранилищем.
- `world/object_components.rs`, `world/play.rs`: активные слоты .geb, переходы enable/disable, sparse owner lookup, dirty sync по владельцу, диапазоны взаимодействия. При изменении .geb проверяется UID, отсутствующие ссылки сохраняются, чужой UID не подменяет исходный. Незатронутые runtime-экземпляры не перезапускаются ради соседней правки. Существующий набор авторских `script_params` общий для объекта; независимые .geb slots имеют отдельный исполняемый runtime, но не новый независимый набор авторских переменных с одинаковыми именами.
- `editor/inspector/components.rs` и `audio_source.rs`: единый интерфейс, транзакции существующего Undo, раздельные карточки SurfaceBinding и FootstepEmitter. AudioSource — дочерняя сущность в иерархии, а не дублирующий emitter. Два источника с одинаковым именем имеют независимые ключи голосов. Disabled owner/ancestor гасит дочерний компонент. 2D сохраняет стерео; 3D из стерео использует mono downmix и общий кэш буферов.
- AudioSource: AudioClip, Enabled, Play on Awake, 2D/3D, gain/pitch, loop, bus, attenuation reference/max distance, occlusion, reverb/echo. Остановка общего preview при смене сцены или Play/Edit. Occlusion — авторский коэффициент 0–1 на существующем EFX; **не** новый автоматический расчёт геометрической окклюзии. При отсутствии EFX действует старый fallback. Физический голос удаляется в текущем обновлении, логическая запись может сохраняться до следующего update.
- `project/surface_profiles.rs`: SurfaceProfile расширяет каталог проекта «Поверхности». UID, необязательный base UID, aliases, walk/run/land/impact, явные overrides (в том числе намеренная тишина), friction/restitution. Старые строки разрешаются по имени/алиасу; новые могут содержать стабильный `surface:<16 hex digits>`. Цикл/невалидный reference не выбирает произвольный профиль. Физические коэффициенты применяются при создании коллайдера, если заданы явным образом. Не отдельная физика по треугольникам: звук impact связан с body/material default для contact Started, не точным submesh контакта.
- `world/footsteps.rs`: SurfaceBinding описывает материал поверхности, FootstepEmitter — источник шага движущегося объекта. Сохраняются существующие правила выбора поверхности по submesh/Vertex Paint и бюджеты звуковых голосов. События шага не требуют отдельной карточки рига у пола.
- `scene/component_patches.rs`, `world/prefabs`: Apply/Revert свойств, granular graph slot deltas, отказ при реально конфликтующем ID. Вариант добавляет B, последующее изменение базы добавляет C — B и C сохраняются. Unknown future Set не стирается соседней правкой. AudioSource structural Undo ограничен владельцем, не возвращает состояние других инстансов. Копирование и additive load переназначают внутренние entity references, внешние сохраняют.
- `component_cpu.rs` и `profiler_panel.rs`: отдельные CPU-таймеры, диагностические счётчики и CSV. Их семантика, схема нагрузок и воспроизводимость описаны в `OBJECT_COMPONENT_BENCHMARK.md`.

## Ограничения
- Component registry охватывает перечисленные компоненты меш-объекта, не переписывает всё ECS/физику/рендер.
- Совместимый .ges/.gesp/.gcs/.geb/.gproj формат аддитивен; проект не переписывается массово. Старые и новые graph slots различают local IDs; существующие пути override читаются.
- При suspended/pending ownership A-Life несовместимое изменение .geb отвергается, чтобы не потерять checkpoint. После Attach повторный реимпорт допускается; автоматическая отложенная очередь реимпорта в этом режиме не добавлена.
- В Play one-shot interaction может временно отобразить предыдущий enabled в кэшированной карточке до обновления UI; фильтры runtime продолжают проверять актуальное значение. При выключенных mesh-владельцах взаимодействия реестр диапазонов может консервативно сохранить избыточный луч, не неверный hit.
- Нормализация эквивалентных asset paths при graph override может давать лишнюю запись diff; идентификаторы и конфликтующие назначения защищены. Прямой независимый выбор per-slot одинаковых именованных авторских script_params не реализован.
- UI-проверки выполнены через реальные egui input events в dock/floating, а не подмену кнопки тестовыми вызовами. Реальный звук проверен OpenAL Soft Null endpoint без вывода через акустику.

## Приёмка
Проверка всех целей graphon_app и graphon_audio выполнена. Данные и итоговые замеры находятся в QA-архиве проекта; см. итоги ниже. Сборка Debug, без отдельной команды пользователя коммит/push не выполняются.

## Итоговая проверка 2026-12-31 (Debug, master)

- `cargo check -p graphon_app -p graphon_audio --all-targets`: exit 0.
- `cargo test -p graphon_app -p graphon_audio --lib --no-run`: exit 0.
- App: 2554 passed / 3 failed / 40 ignored / 11 filtered в общем проходе; оба теста project_window повторно зелёные отдельно (также воспроизводились на предыдущей версии). SG picker в изолированном CWD: 9 passed, 1 ignored. Итого 2565 различных успешных app-тестов, один известный старый foliage window-growth failure, 41 ignored, 1 исключённый Crystal repo-import.
- Реестр/lifecycle 12/12, Inspector 12/12, AudioSource 5/5, профильный изолированный набор 22/22, prefab 47 passed / 1 ignored (9/9 новых). graphon_audio 53 обычных теста + 2 device tests на OpenAL Null. Наборы являются подмножествами общего, не суммировать повторно.
- `alife_scene_smoke`: первоначальный запуск упал на предусловии (1 регион вместо 3: fixture удалён 14.12 в 94c3edbc4). После побайтного восстановления 5 старых YAML из 318f3e406 строго в изолированной QA-копии, тот же финальный бинарник завершил выданный smoke exit 0: SIMULATION_INDEPENDENT_BEHAVIOR PASS, ALIFE_SCENE_SMOKE PASS. Проверен цикл Detach → sync/reload → Save/Load → Attach. Пользовательский проект не менялся.
- Debug build `cargo build -p graphon_app --bin graphon_app --bin alife_scene_smoke`, exit 0; официальный `target/debug/graphon_app.exe`, SHA256 `1231C4DB202CDC035C7EAE40164FECDE091EB4A5D898CE74C647490BBDA7BB9C`.
- Независимая проверка трёх найденных проблем завершена: A-Life duplicate runtime, owner eligibility AudioSource, потеря graph additions при prefab override. Проверки после исправлений зелёные.
- 4/4 защищённых SHA: test_terrain.ges, .meta, profiler_history.csv, editor_settings.yaml без изменений. `git diff --check` exit 0. `cargo fmt --check` exit 1 (600 diff-hunks по workspace, в том числе старые файлы и новые строки; полное форматирование не запускалось во избежание несвязанных изменений). Коммита/push нет.

## Итоговые замеры

Native PresentMon: test_terrain, камера 1, client 2560×1440, одна и та же сцена/настройки, режим Composed Flip / sync_interval 1. ABBA, 300 presents warmup, 1200 измеренных на запуск; pooled 2400 на версию, без dropped. **Это интервалы Present, не GPU busy time**.

| Сценарий | A p50/p95/p99, мс | B p50/p95/p99, мс |
|---|---:|---:|
| Native test_terrain | 16.2800/18.7283/20.8475 | 15.9862/17.7772/19.7144 |
| AudioFrame: 1000 дочерних источников, 10000 объектов | 18.7648/19.3024/20.5880 | 0.2324/0.2385/0.2556 |
| World update: 10000 статических | 33.0075/35.6410/41.6788 | 32.6262/34.2432/37.2993 |
| World update: 10000 объектов и 1 active .geb | 34.8999/36.5517/40.1798 | 32.7497/34.1653/40.8230 |
| World update: 1000 статических, all traces | 0.4712/0.4876/0.5560 | 0.4733/0.5048/0.7047 |
| World update: 1000 active .geb, all traces | 1.6117/1.6981/1.9663 | 1.6892/1.7873/2.0617 |

CPU ABBA: 22 matched cases, 105600 измерений + 12000 B-only dirty registry samples; дополнительный focused ABBA×2 (по 2 случая, 19200 измерений) для двух сценариев с первоначальной регрессией. Inspector 6/6 в допуске; per-selected empty Behavior UI allocations 159→104, with graph 205→173 (отдельный измерительный кадр). При 10000 объектах изменение одного owner без полного обхода: dirty API p95 0.0128 мс (B only, A equivalent отсутствует).

P2: 21 из 22 CPU случаев в допуске после учёта повторных замеров. 1000 активных .geb в двух самостоятельных focused сериях: +3.61% и +4.40%, pooled all traces +5.25%, на 0.0043 мс выше порога 5%. Не объявлять полное прохождение строгого гейта; разница пограничная, но оставлена в отчёте. Время native p95/p99 улучшилось в измеренной серии, причинный прирост GPU/FPS не доказан. AudioFrame — измерение только сборки аудио-кадра, не времени физического воспроизведения и не FPS.

Артефакты: `C:\Users\Lis\GraphonEngine-QA-archive\2026-12-31\object-components\` (`BENCHMARK.md`, `FOCUSED.md`, `native-comparison.json`, `cpu-comparison.json`, `active-comparison.json`, `focused-comparison.json`, `full-suite-2.log`, `alife-smoke-restored-fixture.log`, `protected-after-final.json`, `debug-build.log`). Все исходные измерения сохранены; ни один исходный ABBA не исключён.
