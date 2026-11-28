# Аудио (graphon_audio)

Звуковая подсистема GraphonEngine: OpenAL Soft 1.24.3 (EFX, HRTF) поверх
рантайм-загружаемой DLL. Крейт — **исполнитель**: состояние (настройки,
эмиттеры, лупы поведений) живёт в `World`, а `World::audio_frame()` раз в кадр
собирает владеющий снимок `AudioFrame`, который `AudioSystem` транслирует в
вызовы OpenAL (`crates/graphon_audio/src/lib.rs:1-12`).

## Назначение и границы

- **Входит:** устройство/контекст, декодирование PCM, библиотека ассетов, пул
  источников и буферов, EFX-слоты (реверб/эхо), lowpass-фильтры сендов и
  окклюзии, one-shot и превью.
- **Не входит:** сериализация (в `.ges`/`.gproj` — зеркала `SceneAudioSettings`/
  `AudioMixerSettings`, `crates/graphon_app/src/scene/defs.rs:647-684`,
  `crates/graphon_app/src/project.rs:184-205`); шины микшера; raycast-окклюзия;
  стриминг; собственный поток микшера; зависимости от `World`, egui, GPU.
  `graphon_audio` не знает о `graphon_app`; `AudioSystem` — поле `App`
  (`crates/graphon_app/src/app.rs:265`), вызовы только с главного потока.

## Модульная карта

| Модуль | Роль |
|---|---|
| `buffer.rs` | `AudioAsset`/`AudioLibrary`, `load_audio`/`load_wav`, трим-регион (`crates/graphon_audio/src/buffer.rs:1-158`) |
| `device.rs` | `AudioDevice`: устройство + контекст, HRTF, пробы EFX/float32/сендов, Drop (`crates/graphon_audio/src/device.rs:1-130`) |
| `ffi.rs` | Рантайм-загрузка DLL, таблицы `Api`/`EfxApi`, константы AL/ALC/EFX (`crates/graphon_audio/src/ffi.rs:1-13`) |
| `effects.rs`, `tone.rs` | Пресеты реверба, параметры эха (`crates/graphon_audio/src/effects.rs:1-181`); процедурные тоны (`crates/graphon_audio/src/tone.rs:1-61`) |
| `system.rs` | `AudioSystem`, `AudioFrame`/`EmitterFrame`, `AudioSettings`, синхронизация, EFX, one-shot/превью (`crates/graphon_audio/src/system.rs:1-21`) |

## Аудиоустройство

**Бэкенд — OpenAL Soft, не cpal.** Символы не линкуются: DLL грузится
`LoadLibraryW` + `GetProcAddress` (`crates/graphon_audio/src/ffi.rs:1-8`, `:212-335`).
Кандидаты — `vendor/openal-soft/OpenAL32.dll`, `OpenAL32.dll`, `soft_oal.dll`
(unix — `libopenal.so*`), хэндл не выгружается (`:192-194`, `:268-276`). Таблица
ядра собирается только целиком (пропал символ — `Err`, не паника, `:278-334`),
EFX-таблица опциональна (`:337-360`). Поставка — билд OpenAL Soft 1.24.3,
LGPL-2.1+, `vendor/openal-soft/COPYING`.

`AudioDevice::open()` открывает **устройство по умолчанию** (`alcOpenDevice(NULL)`)
и контекст: сначала с `ALC_HRTF_SOFT = TRUE`, при отказе — с пустыми
атрибутами, затем делает его текущим (`crates/graphon_audio/src/device.rs:44-75`).
Читаются имя устройства, версия AL, статус HRTF, `ALC_EXT_EFX` + EFX-символы,
`AL_EXT_float32`, `ALC_MAX_AUXILIARY_SENDS` (`:77-94`). Модель затухания — на
весь контекст: `AL_INVERSE_DISTANCE_CLAMPED` (`:96-99`). `Drop` снимает
контекст, уничтожает его и закрывает устройство (`:119-130`). **Частота и
каналы вывода в коде не задаются** — контекст создаётся без частотных
атрибутов, формат микса определяет OpenAL Soft (`:57-64`); ресемплинг с
частоты ассета делает OpenAL (`crates/graphon_audio/src/system.rs:759-765`).
Фактическая частота/каналы микса нигде не фиксируются — их задаёт устройство
среды, код это не логирует.

**Потока нет своего:** внутренний поток микшера держит OpenAL Soft, вызовы из
главного потока раз в кадр дёшевы (`crates/graphon_audio/src/system.rs:5-6`).
Контекст живёт на создавшем потоке, поэтому `AudioSystem` — только главный
поток (`crates/graphon_audio/src/device.rs:3-5`); `unsafe impl Send` у
`AudioDevice` нужен лишь чтобы жить полем `App` (`:36-38`; см.
[docs/THREADING.md](THREADING.md)). **Без звука — штатный режим:**
`GRAPHON_AUDIO=off` отключает до открытия, ошибка открытия → `warn` и `None`,
`update`/`play_oneshot`/`toggle_preview*` делают ранний `return`, отсутствие
EFX — работа без эффектов (`crates/graphon_audio/src/system.rs:207-238`,
`:265-268`, `:325-327`, `:380-382`).

## Библиотека ассетов и форматы

`AudioAsset` — interleaved `Vec<f32>` в `[-1; 1]` + `name`/`freq`/`channels`;
ключ — имя файла или `procedural:имя`, длительность — по фреймам
(`crates/graphon_audio/src/buffer.rs:11-30`). `AudioLibrary` — вектор + `version`:
`push` проверяет кратность сэмплов каналам и двигает поколение (`:77-90`);
поколение стартует с глобального атомарного серийника, поэтому две библиотеки
не совпадают по версии даже при равном числе пушей — иначе кэш AL-буферов
оставлял PCM прежней сцены (`:49-73`). `replace` подменяет содержимое по
стабильному имени (реимпорт, `:106-119`), `merge_from` клонирует отсутствующие
по имени (аддитивная загрузка, `:95-101`). Процедурные тоны есть всегда:
`ping` (660 Гц, 0.6 с), `hum` (110 Гц, циклуемый), `noise` (0.3 с, LCG),
44.1 кГц моно (`crates/graphon_audio/src/tone.rs:12-61`). Декодирование:
`.wav` → hound, остальное → symphonia с определением контейнера по содержимому
(`crates/graphon_audio/src/buffer.rs:144-158`). WAV — PCM 16/24/32 бит (шкалы
32768 / 8388608 / 2147483648) и float32 без квантования (`:256-279`);
OGG/Vorbis, MP3, FLAC — фичи symphonia (`crates/graphon_audio/Cargo.toml:11-12`).
Неподдерживаемый WAV (8-бит, ADPCM) — внятная ошибка
(`crates/graphon_audio/src/buffer.rs:273-279`); битый пакет
сжатого потока пропускается, конец — `UnexpectedEof`, пустой результат —
ошибка (`crates/graphon_audio/src/buffer.rs:198-238`). Файл декодируется
целиком в RAM, стриминга нет.
`region_frames` даёт полуинтервал `[start, end)`: старт клампится, `end <= 0` —
до конца, вырожденный регион — один фрейм
(`crates/graphon_audio/src/buffer.rs:37-47`).
AL-буферы: кэш по ключу (для трима — с суффиксом `#{start:.3}~{end:.3}`),
попадание валидно только при совпадении поколения
(`crates/graphon_audio/src/system.rs:722-733`). Нет ассета — warn один раз на
ключ (`:735-739`); `channels > 2` — отказ, стерео играет без 3D (`:742-751`);
ошибка `alBufferData` — удаление буфера (`:757-772`); при смене поколения
записи прежней библиотеки вычищаются (`:700-715`).

## Кадр, голоса и позиционирование

`AudioFrame` (владеющий, новый каждый кадр): позиция слушателя, `forward`/`up`,
`AudioSettings`, `Arc<AudioLibrary>` (смена указателя = перезагрузка сцены),
эмиттеры (`crates/graphon_audio/src/system.rs:77-102`, `:272-274`).
`EmitterFrame`: имя (ключ синхронизации), ключ буфера, позиция, `gain`, `pitch`,
`looping`, `reference_distance`, `max_distance`, `send_reverb`, `send_echo`,
`occlusion`, `trim` (`:107-128`); `neutral` — gain 1.0, looping, реверб-сенд 0.7,
эхо/окклюзия 0 (`:132-147`).

**Голоса.** Эмиттеры — один AL-источник на имя в `HashMap<String, SourceState>`
(`:181-182`); лимита числа эмиттеров нет: источник живёт, пока приходит
эмиттер, и удаляется с фильтрами тем же кадром, когда эмиттер исчез (`:551-604`).
One-shot — отдельный `Vec` с потолком `MAX_ONESHOTS = 24` (старейший
вытесняется), отработавшие удаляются по `AL_STOPPED` (`:199-201`, `:385-426`).
Превью — ровно один слот, новый запрос гасит прежний (`:312-366`).
Синхронизация каждый кадр: удаление мёртвых, создание новых (только при резолве
буфера), перепривязка при смене ключа/поколения/трима (стоп → `AL_BUFFER` →
play), затем `AL_GAIN`, `AL_PITCH`, `AL_POSITION`, `AL_LOOPING`, дистанции
(`:548-644`); не-луп после `AL_STOPPED` не перезапускается до ребайнда (`:581-627`).

**Громкость и 3D.** Мастер → `AL_GAIN` слушателя, доплер → `alDopplerFactor`,
позиция/ориентация — `alListener3f`/`alListenerfv` (`:279-297`); клампы: master
`0..4`, доплер `max(0)`, мокрости `0..1` (`:64-71`). Слушатель — камера кадра:
`forward` = третья строка view-матрицы, `up` всегда мировой `Y` (крена нет)
(`crates/graphon_app/src/world/extract.rs:93-100`). Громкость источника =
`emitter.gain * gain_of(bus)` при сборке кадра
(`crates/graphon_app/src/world/extract.rs:120`, `:144`); у one-shot шина —
при дрене (`crates/graphon_app/src/app.rs:1035-1040`); пустое/неизвестное имя
шины — 1.0, mute — 0 (`crates/graphon_app/src/project.rs:189-204`). Затухание —
модель контекста с дистанциями источника (`crates/graphon_audio/src/device.rs:96-99`,
`crates/graphon_audio/src/system.rs:638-643`). `AL_VELOCITY` не пишется нигде,
поэтому доплер фактически не срабатывает (`crates/graphon_audio/src/ffi.rs:39`
объявлен, вызовов нет; `crates/graphon_audio/src/system.rs:37-39`).
**One-shot и превью.** `play_oneshot(key, pos, gain, pitch, trim)` создаёт
transient-источник в точке, ставит gain/pitch/позицию и играет; сенды,
окклюзия, дистанции и looping не задаются — дефолты OpenAL
(`crates/graphon_audio/src/system.rs:372-408`). `toggle_preview` /
`toggle_preview_region(key, start, end)`: повтор того же ключа/региона — стоп,
другой — перезапуск; метка `"{key}#{start:.3}~{end:.3}"` (`:312-349`). Позиция,
gain и сенды превью не выставляются; `AL_SOURCE_RELATIVE` в крейте объявлен,
но не используется (`crates/graphon_audio/src/ffi.rs:36`) — превью-источник
дистанционное затухание не отключает.

## Эффекты (EFX)

Доступны при `ALC_EXT_EFX` и найденных символах (`crates/graphon_audio/src/device.rs:85-94`);
создаются два слота — реверб и эхо (`crates/graphon_audio/src/system.rs:150-156`,
`:800-824`). Настройки слотов пере-применяются только при смене `AudioSettings`
(диф после клампа), сенды/фильтры источников — каждый кадр (`:298-304`, `:645-698`).

**Реверб (`AL_EFFECT_REVERB`)** — пресет сцены + мокрость слота; `Off` или
`reverb_wet == 0` отвязывают эффект (`:434-513`).

| Пресет | density | diffusion | gain | gain_hf | decay, с | hf_ratio | refl gain/delay | late gain/delay | air_hf | rolloff |
|---|---|---|---|---|---|---|---|---|---|---|
| `room` | 1.0 | 0.6 | 0.30 | 0.90 | 0.9 | 0.5 | 0.8 / 0.015 | 1.2 / 0.020 | 0.994 | 0.0 |
| `hall` | 1.0 | 0.9 | 0.28 | 0.85 | 3.4 | 0.7 | 0.7 / 0.030 | 1.4 / 0.050 | 0.994 | 0.0 |
| `cave` | 1.0 | 1.0 | 0.35 | 0.55 | 5.5 | 0.4 | 0.9 / 0.045 | 1.6 / 0.065 | 0.99 | 0.3 |
| `stadium` | 0.9 | 0.95 | 0.25 | 0.80 | 7.5 | 0.6 | 0.6 / 0.060 | 1.5 / 0.090 | 0.99 | 0.0 |

Значения — `crates/graphon_audio/src/effects.rs:121-181`, диапазоны `efx.h`
проверяет `presets_within_efx_ranges` (`:191-225`). Ключи: `off|none|выкл`,
`room|комната`, `hall|зал`, `cave|пещера`, `stadium|стадион` (`:108-118`).

**Эхо (`AL_EFFECT_ECHO`)**: `delay` 0..0.207 с (дефолт 0.09), `lr_delay`
0..0.207 (0.01), `damping` 0..1 (0.3), `feedback` 0..1 (0.35), `spread` -1..1
(1.0) (`crates/graphon_audio/src/effects.rs:36-75`); пишется в слот только при
`echo_wet > 0` (`crates/graphon_audio/src/system.rs:515-538`). В `.ges` хранятся
только `delay`/`feedback`/`damping`, `lr_delay = 0.01` и `spread = 1.0` жёстко
заданы при чтении (`crates/graphon_app/src/scene/author.rs:489-504`).
**Lowpass: сенды и окклюзия.** Сенд — персональный lowpass источника
(`LOWPASS_GAIN = send_*`, `GAINHF = 1.0`), слоты #0 реверб и #1 эхо; фильтры
создаются лениво и живут до смерти источника (`crates/graphon_audio/src/system.rs:645-689`,
`:783-798`, `:160-172`). Окклюзия глушит прямой канал: `GAIN = 1 - 0.4*occ`,
`GAINHF = 1 - 0.9*occ`, при нуле — `AL_FILTER_NULL` (`:690-697`). Фактор пока
ручной, raycast/BVH — TODO этапа 11e (`:123-125`). `AL_EFFECT_EAXREVERB`
объявлен, но не применяется (`crates/graphon_audio/src/ffi.rs:106`).

## Интеграция с приложением

| Данные | Где |
|---|---|
| `World.audio` (алиас `AudioSettings`), `audio_buffers: Arc<AudioLibrary>`, `emitters: Vec<AudioEmitter>` | `crates/graphon_app/src/world.rs:918-919`, `:927-966`, `:1285`, `:1560` |
| `World.bg_sounds` (лупы) + `play_sound_requests`; шины микшера | `crates/graphon_app/src/world.rs:1023-1037`, `:1050-1074`, `:1294-1296`; `crates/graphon_app/src/project.rs:170-205` |

Загрузка сцены: процедурная библиотека + все не-`procedural:` ключи через
`load_audio` (ошибка — warn, эмиттер беззвучен), префабы до-мерживают звуки
(`crates/graphon_app/src/scene/author.rs:329-340`, `crates/graphon_app/src/world/load.rs:143-162`,
`crates/graphon_app/src/world/prefabs.rs:460-480`).

**Behavior-графы (`BgHost`)** — категория «Звук», 4 ноды
(`crates/graphon_behavior/src/audio_nodes.rs:182-189`):

| Нода | `kind_id` | Входы | Параметры | Хост-хук |
|---|---|---|---|---|
| Звук: один раз | `play-sound` | exec, «громкость», «питч» | `buffer` (обяз.), `bus`, `trim_start`, `trim_end` | `play_sound` → очередь |
| Звук: луп | `play-sound-loop` | то же | то же | `play_sound_loop` → `bg_sounds` |
| Звук: стоп | `stop-sound` | exec | — | `stop_sound_loops(id)` |
| Звук: громкость | `set-volume` | exec, «громкость» | — | `set_sound_volume(id, gain)` |

Схема — `crates/graphon_behavior/src/audio_nodes.rs:20-45`; луп-ключ
`bg:{self_id}:{node.id}` (`:113-126`), повторный exec обновляет громкость/питч
без новых источников, стоп гасит все лупы сущности, `set-volume` — всем её
лупам (`crates/graphon_app/src/world/play.rs:2635-2676`). One-shot берёт
позицию хозяина в момент вызова (`:2611-2629`). Лупы попадают в кадр
эмиттерами с позицией живого хозяина; умер хозяин — `sync_emitters` гасит
источник, а скрытые глазом/изоляцией/`enabled=false` сценные эмиттеры в кадр
не попадают (`crates/graphon_app/src/world/extract.rs:110-154`,
`crates/graphon_app/src/world/view_filter.rs:12-44`).

**Порядок кадра:** мир обновляется и наполняет очередь one-shot → очередь
дренится в `play_oneshot` (до `update`, чтобы источники встали в позицию
кадра) → `update(&world.audio_frame())` → запросы превью браузера и панели
поведения (`crates/graphon_app/src/app.rs:1030-1041`, `:1146-1164`,
`crates/graphon_audio/src/system.rs:262-308`). **Play / Stop:** `stop_play`
очищает `bg_sounds` и `play_sound_requests`: лупы гаснут исчезновением из
кадра, несыгранные one-shot неактуальны (`crates/graphon_app/src/world/play.rs:1806-1813`;
[docs/SAVES.md](SAVES.md), строка о `bg_sounds`). Рантайм-лупы в `.ges` не пишутся
(`crates/graphon_app/src/world.rs:1050-1054`); `play_fx` из SAVES — визуальные FX
(трейсеры/вспышки), **не аудио** (`crates/graphon_app/src/world.rs:1462`,
`crates/graphon_app/src/world/play.rs:505-516`).

**Редактор.** Инспектор мира → «Звук»: мастер, доплер, пресет/мокрость реверба,
мокрость/задержка/feedback/damping эха, undo `push_audio`
(`crates/graphon_app/src/editor/inspector/inspect_world.rs:534-581`,
`crates/graphon_app/src/editor/undo.rs:2235`). Инспектор эмиттера: буфер, превью,
сведения, шина, позиция, голос, дистанции, сенды/окклюзия, кламп
`max >= reference` (`crates/graphon_app/src/editor/inspector.rs:203-359`).
Окно «Микшер»: мастер + шины (имя, mute, gain 0..2), write-through в
`project.gproj`, шины «Мастер» нет (`crates/graphon_app/src/audio_mixer.rs:1-9`,
`:101-190`). Content Browser: `.wav/.ogg/.mp3/.flac` → `Sound`
(`crates/graphon_app/src/content_browser.rs:427`), импорт кладёт ассет под
`assets/<rel>` (`crates/graphon_app/src/content_browser/asset_ops.rs:905-919`),
двойной клик — превью, drag во вьюпорт — эмиттер
(`crates/graphon_app/src/content_browser/tiles.rs:886-906`,
`crates/graphon_app/src/editor/spawn.rs:616-668`). Waveform-трим: 512 бакетов,
кэш по (ключ, поколение), кап 128 (`crates/graphon_app/src/waveform.rs:13-67`),
для `WAVE_TRIM_KINDS` (`crates/graphon_app/src/behavior_panel.rs:226-229`).
Сборка копирует `OpenAL32.dll` рядом с exe, без него — warn
(`crates/graphon_app/src/build/package.rs:80-94`; [docs/BUILD.md](BUILD.md));
`.wav` попадают в пакет, если на них ссылается сцена/граф (golden-тест
`crates/graphon_app/src/build/collect.rs:348-480`).

## Форматы и лимиты

| Что | Значение | Ссылка |
|---|---|---|
| Форматы файлов | WAV (PCM 16/24/32, float32), OGG/Vorbis, MP3, FLAC; PCM f32 `[-1; 1]`, вся длительность в RAM | `crates/graphon_audio/src/buffer.rs:11-19`, `:144-289` |
| Каналы и AL-формат | 1 — 3D; 2 — без 3D; >2 — отказ; float32 при `AL_EXT_float32`, иначе i16 с клампом | `crates/graphon_audio/src/system.rs:742-751`, `:894-926` |
| One-shot / превью одновременно | 24 / 1 | `crates/graphon_audio/src/system.rs:199-201`, `:192-193` |
| EFX-слотов / сендов | 2 / по `ALC_MAX_AUXILIARY_SENDS`, используются 2 | `crates/graphon_audio/src/system.rs:150-156`, `crates/graphon_audio/src/device.rs:32-33` |

## Тесты

26 тестов в `--lib`, один `#[ignore]` (смоук на устройстве):
- `buffer` (8): ключи/поколение, версии библиотек, `replace`, WAV int16/float32, ogg/mp3/flac, мусор, `region_frames`, ошибки WAV — `crates/graphon_audio/src/buffer.rs:291-484`.
- `device` (1): имена всех HRTF-статусов — `crates/graphon_audio/src/device.rs:154-173`.
- `effects` (3): диапазоны пресетов, round-trip ключей, кламп эха — `crates/graphon_audio/src/effects.rs:184-254`.
- `ffi` (2): контрольные константы, загрузка без паники — `crates/graphon_audio/src/ffi.rs:388-435`.
- `system` (7, 1 ignore): `encode_pcm`, кадр, эмиттер, кламп настроек, identity `Arc`, no-op без устройства, `emitter_smoke` — `crates/graphon_audio/src/system.rs:928-1150`.
- `tone` (5): длины, затухание пинга, стык гула, шум, ключи — `crates/graphon_audio/src/tone.rs:63-113`.

```bash
cargo test -p graphon_audio --lib
# смоук на устройстве: DLL ищется относительно CWD — запускать из корня репо
cargo test -p graphon_audio --lib -- --ignored --nocapture
cargo test -p graphon_app --lib bg_sound
cargo test -p graphon_app --lib mixer_visible_headless_both_variants
```

`emitter_smoke` проверяет открытие устройства, игру после первого кадра,
перепривязку к буферу новой библиотеки с тем же именем, вычистку кэша прежнего
поколения, удаление источника при исчезновении эмиттера и цикл one-shot
(`crates/graphon_audio/src/system.rs:1050-1149`). Тест один сознательно: два
конкурентных контекста на WASAPI дают `ALC_INVALID_CONTEXT` (`:1031-1036`).

## Ограничения и подводные камни

- **Имя эмиттера — ключ источника:** тёзки сливаются в один AL-источник,
  последний кадр выигрывает; у лупов ключ включает id сущности и ноду
  (`crates/graphon_audio/src/system.rs:104-108`, `:181-182`).
- **Нет стриминга и вытеснения эмиттеров:** каждый буфер целиком в RAM и в AL,
  лимит 24 — только для one-shot; стерео играет без 3D-панорамы (warn в лог,
  `crates/graphon_audio/src/buffer.rs:5-7`).
- **Доплер мёртв:** `AL_VELOCITY` не пишется (`crates/graphon_audio/src/ffi.rs:39`;
  `crates/graphon_audio/src/system.rs:37-39`).
- **Окклюзия ручная**, raycast/BVH — TODO 11e (`crates/graphon_audio/src/system.rs:123-125`,
  `crates/graphon_app/src/world.rs:957`).
- **Не-луп не перезапускается** после `AL_STOPPED` без ребайнда; превью не
  позиционируется и не задаёт gain (`crates/graphon_audio/src/system.rs:581-627`,
  `:339-348`).
- **Расхождение комментария и кода:** у `bg_play_sound_loop` обещано «смена
  буфера пересоздаёт запись», фактически запись обновляется, а `sync_emitters`
  перепривязывает буфер живому источнику (`crates/graphon_app/src/world/play.rs:2631-2653`,
  `crates/graphon_audio/src/system.rs:606-627`).
- **`AudioLibrary::push`/`replace` паникуют** на сэмплах, не кратных каналам
  (`crates/graphon_audio/src/buffer.rs:78-81`, `:107-110`).
- **DLL обязательна:** без `vendor/openal-soft/OpenAL32.dll` (запуск из корня),
  DLL рядом с exe или в PATH звук молча отсутствует; у сторонних реализаций
  может не быть EFX-символов (`crates/graphon_audio/src/ffi.rs:266-292`).
- **Скрытие в редакторе глушит звук**, в том числе в Play редактора — фильтр
  видимости применяется к кадру (`crates/graphon_app/src/world/view_filter.rs:5-8`).
- **Шины ≠ мастер:** шины в `project.gproj`, `master_gain` — в `.ges` со сценой;
  глобальной шины «Мастер» нет (`crates/graphon_app/src/audio_mixer.rs:6-9`).

Смежное: [docs/THREADING.md](THREADING.md) (владельцы и главный поток),
[docs/SAVES.md](SAVES.md) (`bg_sounds`/`play_fx`), [docs/BUILD.md](BUILD.md)
(`OpenAL32.dll`), [docs/BEHAVIOR_GRAPHS.md](BEHAVIOR_GRAPHS.md) (звуковые ноды).
