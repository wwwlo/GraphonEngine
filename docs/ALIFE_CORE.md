# A-Life — Core и конфигурация (этап 2)

Реализация: [419bc97](https://github.com/wwwlo/GraphonEngine/commit/419bc97bd47f7c2b1d13fc892cc7461ef1fbfefd).
Основной план: [ALIFE_IMPLEMENTATION_PLAN.md](ALIFE_IMPLEMENTATION_PLAN.md).
Контракты: [ALIFE_ARCHITECTURE_CONTRACTS.md](ALIFE_ARCHITECTURE_CONTRACTS.md).

## Архитектура

Новый workspace-крейт `graphon_alife` содержит только независимые CPU-примитивы. Runtime dependency — serde (та же версия, что уже есть в workspace), dev dependency — serde_yaml_ng. Нет зависимостей на World, Behavior, Jolt, wgpu, renderer или egui. unsafe запрещён. `graphon_app` зависит от core только ради типизированной проектной конфигурации.

| Модуль | Контракт |
|---|---|
| id.rs | NonZeroU64 newtypes: AgentId, RegionId, PortalId, TerrainId, SmartObjectId, TaskId, SquadId, FactionId, EventId, ItemInstanceId, AssetUid. SimulationTick — отдельный u64, разрешает 0. |
| config.rs | SimulationSettings — authoring data, SimulationConfig — валидированный immutable snapshot, валидация при TryFrom и при serde parse. |
| clock.rs | WorldClock — независимые логические часы; accrue(Duration), accrue_seconds(f64), take_tick(), pending_ticks(), elapsed_micros(). |
| error.rs | AlifeError с диагностикой kind/field/bounds, invalid dt и переполнений. |

ID не конвертируются в f32, не смешиваются с временным EntityId и не имеют невалидного Default=0. Ошибка переполнения тика проверяется до изменения времени. Генератор persistent ID появится на этапе 3; seed конфигурации пока только хранится, deterministic RNG/streams появятся на этапе 4.

## Opt-in настройки проекта

Настройки читаются и сохраняются через существующий ProjectSettings в `project.gproj`. Старые проекты без секции получают disabled defaults; полностью дефолтная секция не сериализуется. Пример:

```yaml
alife:
  enabled: true
  seed: 42
  tick_micros: 100000
  max_catch_up_ticks: 8
  max_work_per_tick: 4096
  max_active_agents: 64
  max_materializations_per_frame: 8
```

| Поле | Default | Допустимо |
|---|---:|---|
| enabled | false | boolean |
| seed | 0 | весь u64 |
| tick_micros | 100000 | 1000..=60000000 |
| max_catch_up_ticks | 8 | 1..=1024 |
| max_work_per_tick | 4096 | 1..=1000000 |
| max_active_agents | 64 | 1..=1000000 |
| max_materializations_per_frame | 8 | 1..=max_active_agents |

Границы — первоначальные проектные решения, не измеренные аппаратные лимиты. Integer fields reject fractional, negative and non-finite YAML values; неизвестные ключи секции отклоняются. Ошибка конфигурации возвращается существующему loader ProjectSettings::load (default project + diagnostic); не вводится отдельный silent fallback.

На этапе 2 опция сохраняется на уровне проекта. Scene-specific overrides, новый editor UI, metadata ассетов — этапы 27–29. Никаких изменений World::update, legacy Play, физики или Behavior в этом этапе нет. enabled=true пока лишь выражает намерение включить A-Life; само выполнение появится при подключении реестра и scheduler.

## WorldClock

- Default quantum = 100000 микросекунд (10 Hz); immutable snapshot на создание часов.
- accrued time и committed SimulationTick разделены. pending_nanos хранится целочисленно, u128 с ограничением u64::MAX микросекунд плюс sub-micro remainder. Дробные наносекунды от f64 сохраняются отдельно.
- accrue(Duration) — предпочтительный точный ввод для replay; accrue_seconds(f64) — adapter для frame delta. NaN, infinity, отрицательные значения и переполнение возвращают типизированную ошибку, состояние остаётся неизменным.
- take_tick() потребляет ровно один готовый тик, не ограничивает backlog и не пропускает время. Scheduler этапа 4 будет ограничивать число потреблённых тиков за frame, учитывать pause/time scale и выдавать метрики debt.
- Точная детерминированность обещается только для одинаковой последовательности integer durations/inputs; произвольные f64 partitions могут различаться в пределах численного округления.

## Проверки и результат

Добавлены 11 unit tests core, один compile-fail doctest на разделение ID, два интеграционных по ProjectSettings (legacy opt-in, round-trip, ошибочные значения). Lockfile обновлён минимально, без изменения версий внешних зависимостей.

Команды:
```text
cargo test --locked -p graphon_alife
cargo test --locked -p graphon_app --lib project::tests::gproj
```

Профильный workflow [alife-core.yml](../.github/workflows/alife-core.yml) добавлен для веток feature/alife-* и master с ограничением по затронутым путям.

Фактические проверки на дату записи: статический code review выполнен; Windows Desktop Commander дважды не ответил (Timeout - no response from device); в контейнере cargo/rustc отсутствуют, загрузка toolchain недоступна. [CI run 48293745817](https://github.com/wwwlo/GraphonEngine/actions/runs/48293745817) завершился failure в обеих jobs; GitHub не вернул step details и вернул 404 BlobNotFound при запросе logs. Поэтому нельзя определить причину failure или подтвердить, что тесты действительно запускались. Не выдавать добавленные тесты за прошедшие. Rustfmt также не запускался; выполнена ручная правка очевидного форматирования.

Статус реализации: этап 2 завершён по коду. В текущей доработке проверки компиляции/tests/format не выполнялись по прямому указанию пользователя; это не является утверждением об успешном тестовом прогоне.
