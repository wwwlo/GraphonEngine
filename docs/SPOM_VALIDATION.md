# Improved SPOM: приёмка

## Функциональный контракт

- Built-in Surface node, также пригодная для типизированного .gsf.
  Shader Graph не содержит Custom WGSL. Пример spom_brick.gsg —
  26 Properties, 52 ноды, 69 связей. Два материала и отдельная сцена
  test_spom.ges; существующие пользовательские сцены не заменены.
- Материальные карты через native Texture2D descriptor + generation.
  Канал RGBA и reference plane, адаптивный contact refinement,
  метрический UV-якобиан, grazing guard, clip rectangle и gate кривизны.
- PDO и coverage включаются явно через SurfaceOutput; корректная
  камера, depth-prepass, GBuffer, Forward Fill/Lit, motion и
  поздний цветовой проход. Новый MRT не добавлен.
- Automatic micro-shadow применяется к прямому солнцу (diffuse и
  specular, в том числе direct SSS). Альфа coverage независима от
  Alpha Cutoff. IBL/AO/GI и point/spot не затеняются общим фактором.
- Геометрическая CSM/Spot/Point и RT остаются консервативными;
  POM не расширяет силуэт и не меняет BVH, коллизию или реальную
  геометрию. RT сохраняет обычный материал через исходные UV,
  а при согласованных dpdx/dpdy использует приближённый ray-cone LOD.
  Motion для rigid history использует текущую точку; неточные
  деформации отвергают историю. Анимация heightmap/UV не имеет
  отдельной оценки предыдущей точки.

## RTX 4070 Ti / Vulkan 581.80

Hardware oracle: 20 случаев × 6 компонентов. Аналитическое
пересечение постоянной/наклонной карты, mirrored UV, nonuniform
scale, grazing, planar/curved clip, tiled chart, свет blocked/open/off,
sRGB alpha, stale/missing resource и degenerate UV/NaN.
Все случаи в допуске 0.003 для чисел, 1e-6 для coverage/visibility.
Максимальная ошибка normalized depth в выведенных 20 случаях:
0.001763; две линейные проверки отличаются из-за дискретизации
карты. Отдельный аппаратный тест SSS metadata round-trip прошёл.

## Реальный raster A/B

1280×720, фиксированная камера и время, 3 warmup frames, G-buffer
и финальный RGB8 readback. Диагностическая частная копия сцены
с усиленным рельефом (0.18 м, 2× UV, 64 shadow steps и низкое солнце).
Геометрические cast shadows тестовых relief-поверхностей выключены
только в этой копии, чтобы изолировать собственную микротень
от приближённого плоского CSM-кастера. В пользовательском демо
параметры .045 м/24 шага и Cast Shadows сохранены.

| Сравнение | RGB8 | Depth32Float |
|---|---|---|
| Deferred prepass on/off | 0 отличий | 0 отличий из 921600 пикселей |
| Forward prepass on/off | 0 отличий | 0 отличий |
| Deferred vs Forward | p99 21/255 (различие световых маршрутов) | 0 отличий |
| PDO on/off | max difference 134/255 | 70151 delta >1e-6 |
| Micro-shadow on/off | 36827 различных RGB8 компонент | 0 отличий |

Микротень: на настоящем металлическом объекте 1203 пикселя стали
темнее ≥2/255, на диэлектрических поверхностях 5990. Максимальные
различия 66/255 и 51/255 соответственно. В исходной малой толщине
эффект слабее, что ожидаемо. Исправлен обнаруженный при первой
проверке скрытый Forward fallback: native material binding lowering
должен предшествовать Naga validation. Кодеген и общий renderer
тесты проверяют и legacy экспорт без новых optional sockets.

Все семь запусков завершились exit0, проверено hardware_gpu=true.
Это проверка качества и межпроходного соответствия, не FPS-бенчмарк.
Принудительный frag_depth может уменьшать выигрыш Early-Z, поэтому
он исключительно opt-in и выключается отсоединением PDO.

## Final Debug verification

- Final `target/debug/graphon_app.exe` SHA256: `19FC706A5EBDA3B96CA37C37200069A9EDD7560BB95B1334AAC754FC90CF05B8`.
- Final native binding validation includes Planar Surface, in addition to Forward lit/fill/late. Renderer suite: 1256 passed, 0 failed, 153 ignored; both dedicated SPOM hardware tests passed again.
- App suite before the final Planar-only renderer hardening: 2338 passed, 0 failed, 37 ignored, 1 filtered (Release subprocess).
- Final public `test_spom.ges` captured at 1280x720 via Debug screenshot on RTX 4070 Ti / Vulkan, exit 0. Native Debug editor opened the scene and closed normally; the synthetic manual-photo hotkey produced no file, so visual acceptance is based on the verified GPU screenshot runner rather than an editor photo.
- All 12 protected original-file hashes and 8 published demo-file hashes matched. No commit/push performed.
