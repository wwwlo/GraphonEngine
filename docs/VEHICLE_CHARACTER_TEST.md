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

Посадка переключает камеру на следящую за кузовом, отключает персонажа и разрешает тягу/руление. Выход переносит персонажа на 2,6 м вправо от кузова, возвращает FPS-камеру и блокирует тягу/руление. Подвеска и сопротивление качению продолжают работать и без водителя. Проверка свободного пространства при выходе выполняется через физический overlap capsule. Камера сглаживается и ограничивается геометрией через collision-aware spring arm (этап 19).

## Что тестируется

- `vehicle_test_drive.geb` остаётся верхним уровнем управления: `on-pre-physics`
  выполняет один `vehicle-controller` каждый физический шаг. Тег
  `vehicle.occupied` передаётся в порт `управление разрешено`, отключая
  только газ/тормоз/руль при выходе; четыре подвески остаются активными.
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

## Этап 3 — четыре независимых колеса

`vehicle-controller` получает настройки четырёх колёс из общего
`vehicle_configs/vehicle_test.gevc` (до этапа 20 они хранились в графе): `wheel_lf.*`, `wheel_rf.*`, `wheel_lr.*`, `wheel_rr.*`.
Каждое имеет `local_position` (в метрах относительно физического базиса
кузова, без mesh scale), `radius`, `suspension_rest_length`,
`max_compression`, `max_droop`, `spring_rate`, `damper_rate`,
`steer`, `driven` и `brake`. Их можно менять отдельно в настройках
Behavior-ноды и сохранять в `.geb`.

Для каждого колеса origin = `body.position + body.right*x + body.up*y -
body.forward*z`, направление луча = `-body.up`, длина луча =
`radius + suspension_rest_length + max_droop`. Коллайдер кузова
исключается (`exclude=vehicle_entity`). Четыре луча выполняются за один
fused batch, но результаты хранятся независимо в `WheelState[4]`:
`contact`, `grounded`, `suspension_length`, `compression`,
`suspension_velocity`, `normal_load` и `applied_force`.
При промахе подвеска уходит в полный droop, compression = 0,
`grounded=false` и `load_bearing=false`. При hit, даже без нагрузки,
`grounded=true`; отдельный флаг `load_bearing=false` запрещает передачу
силы шин. Таким образом факт контакта и способность нести нагрузку не
смешиваются.

В Behavior-ноду добавлены 20 диагностических выходов (по 5 на колесо):
`grounded`, точка контакта, normal, compression и normal load. Первые
четыре старых выхода не изменены.

## Этап 4 — Raycast Suspension

На каждом FixedPre шаге, для отдельного колеса:

- `x = max(0, rest_length - clamp(hit_distance - radius, rest - max_compression, rest + max_droop))`;
- `v = dot(Vchassis_at_attachment - Vground_at_contact, body.up)`:
  **отрицательное** `v` означает сжатие, положительное — разжатие;
- `Fspring = spring_rate * x`, `Fdamper = -damper_rate * v`;
- `Fnormal = clamp(Fspring + Fdamper, 0, (mass/4)*9.81*max_load_factor)`.

Пружина и демпфер не создают тягу у полностью разгруженного колеса
(`compression=0`). Отрицательная результирующая сила отсекается;
экстремальные слагаемые ограничиваются до суммирования, чтобы не получить
нечисловую силу после удара. Нормальная реакция действует вдоль оси
подвески `body.up`, а силы шины — в касательной плоскости контакта.
Все силы передаются в `physics_apply_force_at_point(entity, force, hit.point)`,
никогда не в центр кузова. Тяга и торможение распределяются только между
колёсами с положительной нагрузкой и соответствующими флагами.

Настройка по умолчанию для тестового кузова (25 кг): каждое колесо имеет
`spring_rate=1200 Н/м`, `damper_rate=140 Н·с/м`, `radius=0.30 м`,
`rest_length=1.0 м`, `max_compression=0.40 м`, `max_droop=0.40 м`.
Проверки включают неодинаковую высоту/normal четырёх контактов,
полный отбой, раздельный привод и тормоза, знак демпфирования, ограничение
аномальных сил и детерминированную вертикальную симуляцию приземления
с локальным подъёмом покрытия.

## Этап 5 — скорость контактного пятна

В каждом колесе измеряются три мировые скорости через публичный Behavior API:

- `Vchassis_contact = physics_velocity_at_point(vehicle, hit.point)`, то
  есть `Vlinear + omega_body × (hit.point - body.position)`;
- `Vsurface = physics_velocity_at_point(hit.target, hit.point)` для
  движущейся/кинематической платформы, ноль для неподвижной поверхности;
- `Vrelative = Vchassis_contact - Vsurface`.

Из направления конкретного подруливаемого колеса строятся касательные
`wheel_forward` и `wheel_right` в плоскости `hit.normal`.
`v_long = dot(Vrelative, wheel_forward)`, `v_lat = dot(Vrelative, wheel_right)`.
Поэтому поворот Rigidbody меняет контактную скорость левого и правого
колеса, а движущаяся платформа корректно вычитается из скорости кузова.
Демпфер подвески отдельно измеряет скорость **в точке её крепления**,
что не смешивает vertical damper velocity и planar tire slip velocity.

## Этап 6 — brush-like модель шин

Каждое колесо имеет персистентную угловую скорость `omega_wheel` в
`VehicleWheelDynamics` (локальное состояние Behavior-нод). Двигатель
прикладывает вращающий момент к приводным колёсам; тормоз прикладывает
противодействующий момент, не переводя его напрямую в силу кузова.
Сила контакта создаёт противоположный момент `-Fx * radius`.
В воздухе колёса свободно раскручиваются, но не ускоряют шасси.

```text
v_roll = omega_wheel * radius
slip_ratio = (v_roll - v_long) / max(|v_roll|, |v_long|, reference_speed)
slip_angle = atan2(v_lat, max(|v_long|, reference_speed))
mu = tire.friction * hit.surface.friction
limit = mu * Fz

Fx_request =  limit * brush(slip_ratio, peak_slip_ratio)
Fy_request = -limit * brush(slip_angle, peak_slip_angle)

(Fx, Fy) = clamp_length((Fx_request + Frolling, Fy_request), limit)
```

`brush` плавно увеличивает силу до максимума при заданном slip, после
пика снижает сцепление к `sliding_grip` (скольжение). Круг сцепления
одновременно ограничивает продольную и поперечную силу; резкий газ
сокращает запас бокового сцепления, а занос/блокировка колеса создают
измеримый slip. `surface.friction=0` даёт нулевое сцепление, а не
неявное восстановление значения сухого асфальта. Физический коэффициент
берётся из colliders/physics material поверхности, а `tire.friction`
определяет дополнительный коэффициент шин.

Для настройки в `vehicle_configs/vehicle_test.gevc` доступны параметры
`tire.friction`, `tire.peak_slip_ratio`, `tire.peak_slip_angle`,
`tire.sliding_grip`, `tire.rolling_resistance` (с этапа 13 — коэффициент
качения `Crr`, безразмерный; значение тестовой сцены `0.015`),
`tire.wheel_inertia_factor`, `tire.reference_speed`,
`tire.max_angular_speed`, `assist.traction_control`,
`assist.stability_assist`. В конец списка выходов Behavior-ноды
добавлены четыре пары `slip ratio/slip angle` без сдвига прежних портов.

Регрессионные тесты проверяют дифференциальную скорость пятен при yaw,
движение/вращение поверхности, различие коэффициентов покрытий,
пробуксовку в воздухе, тормозной slip и жёсткий предел `mu*Fz`.

## Этап 7 — Ackermann Steering

Рулевое управление меняет **направления шин**, а не вызывает
`physics_apply_torque` для кузова:

- `steering.max_angle_deg=32` — угол **внутреннего** управляемого
  колеса на малой скорости;
- `steering.min_angle_deg=8` и `steering.speed_reference=12 м/с`
  плавно снижают доступный угол с ростом скорости;
- `steering.input_rate=7` ограничивает скорость отклика при нажатии,
  `steering.return_rate=4` обеспечивает возврат в ноль без ввода;
- колёсная база и ширина передней колеи берутся из `WheelConfig.local_position`;
- `Ackermann`: радиус поворота внутреннего колеса задаётся
  скоростным лимитом, внешнего — геометрией
  `atan(wheelbase / (turn_radius + half_track))`;
- индивидуальные `steer_angle` поворачивают `wheel_forward`,
  который затем проецируется в касательную плоскость под колесом.

В результате поворачивающий момент появляется только из
`Fy` передних шин на разнесённых по базе контактных точках.
Подруливание задней оси остаётся возможным через `wheel_lr.steer`
и `wheel_rr.steer`, но не меняет идентичность передней/задней оси.

## Этап 8 — двигатель и автоматическая коробка передач

`Drivetrain` заменяет постоянный `max_drive_force`. Модель содержит
`engine_rpm`, `throttle_applied`, трёхсегментную кривую момента от
`idle_rpm` до `redline_rpm` с максимумом при `peak_torque_rpm`,
`peak_torque_nm`, `throttle_response`, `clutch_response`,
пять передач, Reverse, Neutral, `final_drive` и `efficiency`.

```text
ratio_total = gearbox.ratio * gearbox.final_drive
rpm_wheel = abs(wheel_angular_speed) * 60 / (2*pi)
rpm_engine_target = max(idle_rpm, mean(rpm_wheel) * abs(ratio_total))
Tengine = torque_curve(rpm_engine) * filtered_throttle
Twheel = Tengine * ratio_total * efficiency / driven_wheels
wheel_angular_acceleration = (Twheel - Fx*radius - Tbrake) / wheel_inertia
```

Запуск со стоянки реализован через простое сглаживаемое сцепление:
двигатель не глохнет ниже idle RPM, а при наборе скорости обороты
синхронизируются с вращением ведущих колёс. На redline тяговый момент
обнуляется; рост тяги больше не ограничивается константой силы. При
автоматических переключениях используются раздельные пороги
`upshift_rpm=5300` и `downshift_rpm=2000`, задержка
`shift_duration=0.30 с` и разрыв передачи момента во время переключения.

Селектор нового входа `vehicle-controller`:

| Значение | Режим |
| --- | --- |
| `-1` | принудительный Reverse (положительный газ тоже даёт тягу назад) |
| `0` | Automatic (отрицательный газ запрашивает Reverse) |
| `1` | Drive |
| `2` | Neutral (нулевой момент на колёса, свободный газ двигателя) |

Противоположное направление нельзя включить, пока автомобиль движется
быстрее `gearbox.direction_change_speed=0.75 м/с`. Вместо этого
запрашивается торможение до безопасного замедления. Новый селектор
добавлен как вход №6 без смещения существующих портов; RPM, передача,
момент, ratio и сглаженный руль доступны новыми выходами №32–36.
RPM, передача, сглаженный газ/руль и таймер переключений сохраняются
в `VehicleWheelDynamics` каждого Behavior-инстанса, сбрасываются на
новую Play-сессию и смену целевого Rigidbody.

В `VehicleConfig` перенесены базовые **73 параметра** этапа 8: 40 независимых
колёсных, 10 шин/assist, 5 рулевых, 18 двигателя/КПП. Регрессионные
тесты проверяют Ackermann обеих сторон, уменьшение максимального угла
на скорости, возвращение руля, создание yaw через контактные пятна,
RPM torque curve, redline, gear ratios и радиус колеса,
upshift/downshift с гистерезисом, Reverse, Neutral и защиту
от смены направления на ходу.

## Запуск

В редакторе GraphonEngine откройте
`assets/scenes/vehicle_character_test.ges`, затем запустите Play.
Для тестирования без редактора используйте тест
`vehicle_character_test_scene_loads_and_compiles` в `graphon_app`.

## Этапы 13–14 — аэродинамика и масса кузова

В тестовой сцене обновлён коэффициент сопротивления качению с
старой размерности N/(м/с) на `Crr=0.015`. Силы аэродинамического
сопротивления и прижима зависят от квадрата скорости; центр аэродинамических
сил задаётся в локальных координатах кузова. Тестовый граф явно опускает
центр масс на 0.18 м, масштабирует локальную инерцию и задаёт stiffness
anti-roll bars между левым и правым колесом каждой оси. Эти параметры
действуют на физическое тело, не вызывая скрытого `angular_drag`.

Подробности: [Vehicle Stages 13–14](vehicle-aerodynamics-chassis-stages-13-14.md).


## Этапы 17–18: универсальный ввод и possession

**Ввод.** `vehicle_test_drive.geb` читает стандартные имена
`vehicle_throttle`, `vehicle_brake`, `vehicle_steer`,
`vehicle_handbrake`, `vehicle_shift_up/down` из `BgFrame.input`
через `input.use_actions: true`. Карта `vehicle_test.geim` и встроенная
`InputMapAsset::default_map()` содержат совместимые клавиатурные и
аналоговые привязки (RT — gas, LT — brake, left X — steer).
`input.deadzone` (0..0.5), `input.response_curve` (0.2..4) и
`input.smoothing` (0..50 1/s) настраиваются на ноде. Диапазон
остаётся непрерывным, нормализованным, цифровые концы сохраняют
значения ±1. Встроенное сглаживание руля, учитывающее скорость,
по-прежнему действует внутри физического контроллера.

**Переключения.** Первое нажатие `vehicle_shift_up/down` переводит
автоматическую коробку в ручной режим. Далее шаг по R / N / 1…5,
включая запрет опасного включения реверса. Без нажатий работает
существующий автомат с RPM hysteresis. Зажатое действие не порождает
несколько переключений на нескольких FixedPre-шагах в одном render frame.
Вне `input.use_actions` старые numeric-порты работают как раньше.

**Possession.** Новый `vehicle-possession` — action для `on-update`
каждого автомобильного объекта. Он выбирает ближайшую машину с тегом
`vehicle` и игрока с тегом `player`, управляет тегом
`vehicle.occupied`, ищет камеры через `vehicle.camera` и
`player.camera`. Никаких фиксированных идентификаторов игрока,
кузова или камер в графе больше нет. Машина выбирается детерминированно
по расстоянию и entity ID. Одновременно управляется одна машина.
Для нескольких машин желательно прикреплять их `vehicle.camera`
непосредственно дочерним объектом своей машины; root-камера с таким
тегом поддерживается только при единственной камере, для обратной
совместимости. Камера персонажа — дочерняя камера персонажа.

**Выход.** При `vehicle_exit` проверяется модуль скорости кузова.
Порог по умолчанию 1 м/с; `exit.allow_moving: true` отключает этот
запрет. Выбирается первая безопасная из четырёх кандидатных точек
(право, лево, вперед, назад) в физических метрах относительно ориентации
кузова. Каждая проверяется лучом к опорной поверхности, нормалью
(>= 0.6 по +Y) и точным Jolt `overlap_capsule` без собственной машины
и водителя; при отсутствии physics backend проверка отказывает.
Выполняется телепорт с очисткой скорости, включение игрока,
возврат камеры и снятие occupied-тега. Если все кандидаты заняты,
водитель остаётся внутри.

**Повторное использование.** Четыре дочерних wheel mesh также
разрешаются по тегам `vehicle.wheel.lf`, `vehicle.wheel.rf`,
`vehicle.wheel.lr`, `vehicle.wheel.rr` относительно машины:
новому кузову нужны эти теги у своих колёс, без четырёх
`constant-entity` нод или изменений графа. Explicit ID-входы
сохранены как ручной override.

### Контрольные проверки

```powershell
cargo fmt --all -- --check
cargo test --locked -p graphon_behavior --lib vehicle_nodes::tests
cargo test --locked -p graphon_behavior --lib vehicle_possession::tests
cargo test --locked -p graphon_app --lib input_map::tests
cargo test --locked -p graphon_app --lib vehicle_character_test_scene_loads_and_compiles
cargo build --locked
```

Далее вручную проверить физику на 60 Hz и визуализацию 144+ Hz:
стик ±0.5, переключения вниз в R при скорости, выход при
скорости выше порога, четыре заблокированные площадки и две
машины с одним `vehicle_test_drive.geb`/`vehicle_possession.geb`.

## Этап 19 — камера автомобиля

`vehicle_chase_camera.geb` состоит из Frame-события `on-update` и
ноды `vehicle-chase-camera`. Камера использует отдельное состояние
для каждого экземпляра Behavior. Выбранный кузов определяется через
цепочку родительских сущностей по тегу `vehicle.occupied`, либо через
единственную активную машину для root-камеры тестовой сцены.
Фиксированные ID машины не используются.

- `arm.length`, `arm.height`, `arm.pitch_deg`: spring arm с углом и смещением.
- `smooth.position` и `smooth.rotation`: независимые экспоненциальные
  фильтры, зависящие от `dt`, а не числа кадров.
- `look_ahead.time` и `look_ahead.max`: предсказание цели по линейной
  скорости физического кузова.
- `collision.radius` и `collision.margin`: точный непрерывный
  `shape_cast_sphere` Jolt от target point до camera eye (исключая кузов).
  Даже тонкие коллайдеры ограничивают длину spring arm до контакта
  с учётом радиуса камеры. При препятствии камера немедленно
  приближается к машине, после освобождения плавно отходит. Для
  сторонних BgHost без shape casting сохраняется fallback из пяти
  параллельных raycast-трассировок.
- `fov.base`, `fov.fast`, `fov.speed`: плавное увеличение FOV по скорости.
- `orbit.speed_deg`, `orbit.return_rate`, `orbit.max_pitch_deg`:
  ручной orbit с возвратом к направлению движения.

В тестовой карте ввода `vehicle_camera_orbit_x/y` привязаны к
**J/L, K/I** и к **Right Stick X/Y** геймпада. Контроллер камеры
работает только для текущей активной камеры; при выходе из автомобиля
его фильтры сбрасываются. Физика автомобиля остаётся в `FixedPre`,
камера — только в `Frame`.

На основном `BgHost` применяется точный sphere cast; запасной алгоритм
из пяти лучей для хостов без sphere cast является приближением и может
пропустить геометрию между лучами.

## Этап 20 — reusable VehicleConfig

Новый `assets/vehicle_configs/vehicle_test.gevc` версии 1 содержит
`mass_kg`, `wheelbase`, `front_track`, `rear_track` и секцию
`parameters` со **104** физическими настройками четырёх колёс,
шин, подвески, двигателя, КПП, дифференциала, тормозов, ассистов,
аэродинамики и инерции кузова.

`vehicle_test_drive.geb` теперь имеет ровно **5** параметров
`vehicle-controller`: `config.asset` и четыре `input.*` для
совместимого клавиатурного/аналогового ввода. При запуске FixedPre
конфигурация загружается через `BgHost::vehicle_config_source`,
валидацию версии, конечности чисел и геометрии, и кэшируется внутри
конкретного Behavior экземпляра. Некорректный/отсутствующий asset
останавливает решение физических сил, а не включает неявные дефолты.
Физическая масса динамического Jolt-кузова применяется один раз для
каждой сущности при назначении конфигурации и записывается в replay
новым opcode 26.

Для второй машины:
1. Скопируйте `vehicle_test.gevc` под новым именем и настройте массу,
   геометрию четырёх `wheel_*.local_position` и другие параметры.
2. Назначьте **тот же** `vehicle_test_drive.geb` и possession/camera
   Behavior на новую машину. В её `.ges`-ноде задайте
   `script_params: { vehicle_config: vehicle_configs/vehicle_sport.gevc }`.
   Это индивидуальный override строковой переменной `vehicle_config`
   исходного графа; сам `.geb` менять и копировать не требуется.
3. Граф управления, порты и логика физики остаются неизменными.

Старые `.geb`, у которых нет `config.asset`, продолжают использовать
параметры на `vehicle-controller` без автоматической миграции.
Файл `.gevc` обновляется при повторном создании Behavior-runtime;
горячая перезагрузка без Play restart пока не реализована.

Пример готового альтернативного пресета — `vehicle_configs/vehicle_sport.gevc`
(масса 38 кг, больший момент, иной grip). При отсутствии `script_params.vehicle_config`
используется переменная по умолчанию в `.geb`; старые графы без этой
переменной используют `config.asset` непосредственно из ноды.
