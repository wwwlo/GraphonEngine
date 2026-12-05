---
name: xray-packaging-reference
description: Упаковка STALKER Shadow of Chernobyl (X-Ray) — gamedata.db, loose
  gamedata/, fsgame.ltx, плюсы/минусы для сравнения с GE
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_c9103fea-5c74-4872-b1b3-2e51469f1c01
---

# Упаковка X-Ray (S.T.A.L.K.E.R. Shadow of Chernobyl)

- Контент лежит в нескольких крупных read-only томах `gamedata.db*`; поверх них — loose-каталог `gamedata/`, файлы которого перекрывают архив. Алиасы корней задаёт `fsgame.ltx` (`$game_data$`, `$game_textures$`, `$app_data_root$` и т.п.).
- DB-формат: заголовок с таблицей файлов; у записи есть `size_real`/`size_compressed`, CRC и имя. Поддерживается per-file сжатие LZHUF (`size_real == size_compressed` — без сжатия). Архивирование/распаковка — сторонние `xrCompress` и unpackers.
- Патчи — инсталлятор/замена томов; пофайлового дельта-апдейта, проверки версии установки и отката нет.
- Плюсы: моды ставятся без перепаковки (drop в `gamedata/`), простая доставка копированием томов, read-only официальный контент, lookup по таблице, атомарная замена тома.
- Минусы: нет манифеста зависимостей — missing asset/секция ловится только в рантайме; loose-override недетерминирован и last-wins, конфликты только по имени; грубый патчинг; нет chunking/DLC/стриминга и hot reload; закрытый формат без подписи; loose-скрипты исполняются без ограничений.
- Вывод для GE (сравнение): GE уже имеет per-file manifest/FNV, delta-патч и `uids.map` — лучше по обновлению и воспроизводимости, но хуже по наличию архива/VFS и удобству модов. Общая слабость обеих схем — loose-сборка без runtime-проверки целостности. Рекомендуемый подход к модам GE — loose-overlay с load order, не `.pak`: [[mod-support-plan]]. См. [[gameplay-topic]].
