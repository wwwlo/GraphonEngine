---
name: vehicle-topic
description: Транспорт на уровне behavior-графов — .gevc, этапы 1–26, порты, HUD и открытые приёмки
metadata:
  node_type: memory
  type: project
---

# Транспорт (vehicle)

Обновлено 2026-12-18 по `docs/VEHICLE_CHARACTER_TEST.md`, `docs/vehicle-*.md` и `crates/graphon_behavior/src/vehicle*.rs`. Память до этого транспорт не описывала вовсе.

## Модель
- Транспорта нет в ядре физики: весь vehicle — уровень behavior-графов, `graphon_jolt` vehicle-типов не содержит (`docs/PHYSICS.md`).
- Один `vehicle-controller` на физический шаг (FixedPre / on-pre-physics), камера — отдельный граф Frame. Силы — только через `physics_apply_force_at_point` в контактном пятне.
- Состояние разделено: `VehicleInput/State`, `WheelState[4]`, `Suspension`, `TireModel`, `Drivetrain`, `Brakes`, `Steering`, `VehicleAssist`, `Aerodynamics`, `ChassisMass`.
- Конфиг `.gevc` v1: `mass_kg`, `wheelbase`, колеи и 104 параметра; per-instance `script_params.vehicle_config`; валидация версии/чисел/геометрии, кэш на behavior-инстанс. Битый или отсутствующий ассет останавливает расчёт сил.
- Масса применяется к живому Jolt-телу один раз (replay opcode 26); COM и инерция — через `physics_set_mass_distribution` (снапшот и replay opcode 25, v5).
- Порты append-only: 37–52 — drivetrain (этапы 9–10), 53–77 — brakes/assists (этапы 11–12).
- Этапы 15–16: колёса — прямые дочерние меши без rigidbody и коллайдера, local-поза с интерполяцией `play_render_alpha`; пресеты покрытий на коллайдерах (asphalt 1.0/1.0, ice 0.09/0.075).
- Этапы 17–19: стандартные action-имена (`vehicle_throttle` и т. п.), possession по тегам nearest + entity ID, выход при скорости <1 м/с; chase camera на `shape_cast_sphere` с fallback из 5 лучей.
- Этапы 20–22: Inspector-редактирование и дублирование `.gevc`, gizmos; телеметрия пишется один раз в FixedPre через `BgHost::vehicle_report`, кэш чистится на вход и выход Play.
- Этапы 23–26: автополигон и bit-exact fixed-step при render 30/60/120/144 FPS (допуск 0,15 м и 0,20 м/с); `vehicle_controller.geb` заменил `vehicle_test_drive.geb` с сохранением UID.
- Геймплей: Z — AWD/RWD, X — diff lock, P — parking (runtime-состояние, не в `.gevc`); winch — пружина-демпфер до 12 Н/кг на 0,5–20 м; fuel/damage по импульсу 2,5 м/с; компас: north = −Z; прицеп 1,25 м, груз до 60 % массы.
- Значения по умолчанию: `brakes.front_bias=0.60`, engine braking 1,8 Н·м, ABS/TCS/ESC выключены, `tire.rolling_resistance` = Crr 0,015 (старая размерность мигрирована).

## Открыто
- Track-level приёмка (разгон, крены, тангаж, максимальная скорость, тормозной путь) не измерена — есть только controller-level тесты.
- Визуальная приёмка колёс и покрытий на 144+ Hz и переход asphalt↔ice требуют реального GPU.
- Горячая перезагрузка `.gevc` без перезапуска Play не реализована.
- Fuel, повреждения, winch, прицеп и груз не сериализуются в сейв; карта полигона схематична.
- Нет кранового скелета и аутригеров; трос без коллизий и рендера.
