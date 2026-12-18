---
name: audio-splines-topic
description: Аудио (OpenAL Soft, голоса, виртуальные эмиттеры) и сплайны — контракты и открытые дефекты
metadata:
  node_type: memory
  type: project
---

# Аудио и сплайны

Обновлено 2026-12-18 по `docs/AUDIO.md`, `docs/SPLINES.md`, `crates/graphon_audio`. Раньше память эти области не описывала.

## Аудио
- Бэкенд — OpenAL Soft 1.24.3 (LGPL, DLL подгружается в runtime через `LoadLibraryW`), не cpal.
- Форматы: WAV PCM 16/24/32 и float32, OGG, MP3, FLAC. Моно — 3D, стерео — без 3D, больше двух каналов — отказ. Файл целиком в RAM, стриминга нет.
- Голоса: ключ — стабильное имя эмиттера, логические PCM-часы с pitch и паузой, `set_voice_policy(allow_physical/playing/paused/critical/priority)`; потолок 64 источника, 24 one-shot, 12 шагов. `set_virtual_emitters` обслуживает Simulation LOD.

## Сплайны
- Компонент на объекте `kind: group`, режимы `linear`, `catmull_rom`, `bezier`.
- World API: `spline_length`, `spline_sample_distance`, `spline_sample_normalized`, `spline_closest`; arc-length считается в world-space, кадр — rotation-minimizing с roll.
- Behavior-ноды кэшируют результат по fingerprint ревизии. Кинематические камерные сплайны `.geseq` живут отдельно.

## Открыто
- Аудио: окклюзия ручная (raycast — TODO 11e), доплер не работает (`AL_VELOCITY` не пишется), стриминга нет, не-луп не перезапускается после `AL_STOPPED`, без DLL звук молча отсутствует, скрытие объекта в редакторе глушит звук, шины не сводятся в мастер.
