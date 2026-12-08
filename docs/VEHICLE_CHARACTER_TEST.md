# Тестовая сцена: персонаж, автомобиль и трасса

- Сцена: `assets/scenes/vehicle_character_test.ges`.
- Персонаж: существующий `fps_controller.geb` с видом от первого лица (игрок ID 10).
- Автомобиль: `vehicle_test_drive.geb` (динамический Rigidbody ID 40).
- Карта: `assets/input/vehicle_test.geim`, назначена в `project.gproj`.
  Оригинальные FPS-действия и оси сохранены, добавлены газ/руль/тормоз и действие выхода.

## Управление

| Управление | Клавиши |
| --- | --- |
| Персонаж: идти / смотреть | WASD / мышь |
| Персонаж: прыгнуть / бег / присесть | Space / Shift / Ctrl |
| Сесть за руль (не далее 3,5 м от центра) | E |
| Выйти (скорость менее 1 м/с) | F |
| Автомобиль: газ и задний ход | ↑ / ↓ |
| Автомобиль: руль | ← / → |
| Автомобиль: тормоз | Space |

Посадка переключает камеру на следящую за кузовом, отключает персонажа и разрешает тягу/руление. Выход переносит персонажа на 2,6 м вправо от кузова, возвращает FPS-камеру и блокирует тягу/руление. Торможение сопротивлением остаётся активным. Проверка свободного пространства при выходе и сглаживание камеры пока не реализованы.

## Что тестируется

- `vehicle_test_drive.geb` остаётся верхним уровнем управления: `on-pre-physics`
  читает input и вызывает один `vehicle-controller`.
- Контроллер разделён на `VehicleInput`, `VehicleState`, `WheelState[4]`,
  `Suspension`, `TireModel`, `Drivetrain`, `Brakes`, `Steering` и
  `VehicleAssist`.
- Все четыре колеса формируют один `physics_raycast_batch`: Jolt делает один
  fused broad-phase обход для четырёх лучей. Нормальная сила, тяга, тормоз и
  боковая сила шины суммируются для конкретного колеса и прикладываются только
  через `physics_apply_force_at_point` в найденном контактном пятне.
- В графе автомобиля отсутствуют прямые `physics-apply-force`,
  `physics-apply-torque` и `physics-force-at-point`: газ больше не
  превращается в силу центра кузова, а руль — в прямой torque.
- Камера автомобиля остаётся отдельным `vehicle_chase_camera.geb` на
  обычном `on-update`; физическая часть работает только в `FixedPre`.

### Публичный Behavior API автомобиля

Wheel solver не обращается к `World` или внутренним типам Jolt. Контракт
доступен через `BgHost` и зарегистрированные Behavior-ноды:

- `physics-raycast-batch` — четыре луча одним запросом; hit содержит body,
  distance, point, normal, material UID, friction и restitution.
- `physics-body-state`, `physics-point-velocity`,
  `physics-force-at-point` — состояние кузова, скорость контактной точки и
  единственный путь приложения управляющих сил.
- `physics-mass-properties` — масса, локальная диагональ inertia tensor и
  inverse inertia.
- `local-to-world-point`, `world-to-local-point`,
  `local-to-world-direction`, `world-to-local-direction`. Direction
  преобразуется только вращением и не наследует неравномерный scale кузова.
- `set-local-transform` — изменение local TRS визуального дочернего колеса в
  обычном Frame update.
- `debug-draw-ray`, `debug-draw-force`, `debug-draw-contact` — временные
  world-space примитивы, отображаемые editor viewport overlay; duration=0
  означает один видимый кадр.

- `move-character`: ходьба, прыжки, ступени, мост, приседание.
- Контакты динамических ящиков, препятствий, пандуса и дорожных неровностей.

Этапы 1–2 используют raycast-колёса, fused batch query и базовую friction-circle модель.
Визуальная анимация вращения/хода подвески, дифференциалы, коробка передач,
ABS/TCS более высокого уровня и настройка параметров из инспектора относятся
к следующим этапам.

## Этап 2 — публичный Behavior API

Wheel solver больше не требует доступа к внутренностям `World`. Публичный
`BgHost` предоставляет fused `physics_raycast_batch` на четыре луча,
surface metadata (normal/material UID/friction/restitution),
`physics_mass_properties`, преобразования local/world для точек и направлений,
запись local transform дочернего wheel mesh и debug draw ray/force/contact.

`VehicleController` использует ровно один batch-запрос подвески на fixed step.
На уровне Jolt четыре луча проходят broad-phase одним обходом дерева с 4-битной
маской лучей на узел; это не обёртка над четырьмя независимыми raycast.

Behavior-ноды для ручной реализации того же solver:
`physics-raycast-batch`, `physics-mass-properties`,
`local-to-world-point`, `world-to-local-point`,
`local-to-world-direction`, `world-to-local-direction`,
`set-local-transform`, `debug-draw-ray`, `debug-draw-force`,
`debug-draw-contact`. Обычный `physics-raycast` дополнительно выдаёт
material UID, friction и restitution append-only выходами.

## Запуск

В редакторе GraphonEngine откройте
`assets/scenes/vehicle_character_test.ges`, затем запустите Play.
Для тестирования без редактора используйте тест
`vehicle_character_test_scene_loads_and_compiles` в `graphon_app`.
