---
name: etw-tracerpt-parsing-traps
description: Ловушки разбора Windows ETW-трасс (wpr/tracerpt CSV+XML) — PID/TID
  в разных основаниях, Opcode vs EventName, смещения EventPayload, hex→dec
  арифметика
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_a57bcdee-fce1-4624-862a-720dbf88e904
---

# Разбор ETW-трасс (wpr → tracerpt) ловушки

Практика: WPR-трасса GraphonEngine (200 МБ ETL → tracerpt CSV 977 МБ / XML 2.8 ГБ), поиск 1 Гц-столла. Полный разбор — в [[open-issues-status]] (dt-скачки 1 Гц).

**Когда использовать**: анализ trace.etl без WPA — tracerpt `trace.etl -o out.xml -of XML -y` (имена полей явные) или `-of CSV` (без имён, позиции). Мой пайплайн: чанковое чтение + split('</Event>') + регексы на `<Data Name=...>`.

## Ловушки (каждая стоила времени)

1. **Основания чисел смешаны**: tracerpt CSV пишет PID в StackWalk ДЕСЯТИЧНЫМ (`9684`), TID — HEX (`0xD20`); в XML Stack-блоках — hex-payload `<EventPayload>` (LE u32). Всегда пробовать оба основания, не угадывать.
2. **XML: EventName ≠ тип события**. `<EventName>` = класс MOF (`Thread`, `PerfInfo`), реальный тип — во ВТОРОМ `<Opcode>` (внутри `<RenderingInfo>`): `CSwitch`/`Stack`/`SampleProf`/`ReadyThread`. Первый `<Opcode>` в блоке (в `<System>`) — ЧИСЛОВОЙ (36/32/46). Брать первый НЕчисловой Opcode.
3. **EventPayload Stack-блока** (hex LE): [0:8] EventTimeStamp, **[8:12] ProcessID, [12:16] ThreadID** (именно в таком порядке!), адреса стека с 16 по 8 байт. Имена «new thread»-полей CSwitch — без ProcessId вообще: только NewThreadId/OldThreadId (+WaitReason/WaitTime); TID→PID восстанавливать по Stack-блокам.
4. **Hex→dec арифметика**: 0x19D4 = 6612, а не 6604 — ошибка в константе PID час гоняла разбор «несуществующего» процесса. Константы-идентификаторы пересчитывать кодом (`int('19D4',16)`), не в голове.
5. **Grep на гигантском XML молчит**: `grep -c "</Event>"` вернул 0 при живом вхождении (гигантские строки/кодировка) — верить только Python-проходу.
6. **XML-файл может быть одной строкой** — построчный state-machine не сработает; резать по `</Event>` чанками с хвостом.
7. **Паринг out→in ожиданий потока**: последовательный (последний out → следующий in), иначе thousands of waits «в один момент».
8. **CSV-вывод больших проходов пайпить в tail — срежет начало отчёта**: писать pickle/файл и читать его после.
9. **Убирать за собой**: trace_dump.csv/xml — гигабайты в artifacts/; после разбора удалить, ETL оставить (можно переразобрать).
10. **Трасса ловит событие, только если триггер активен в окне записи** — сначала подтвердить симптом независимым инструментом (PresentMon), потом `wpr -start CPU` ПАРАЛЛЕЛЬНО; плюс проверить, что в момент трассы не работает свой собственный шум (параллельные сборки/ZCode-сессии видны в трассе как Process/Start и топ-стеки).
11. **WPR CPU требует High Integrity**: на Medium Integrity `wpr -start CPU -filemode` вернул `0xc5585011`. `Start-Process -Verb RunAs -Wait` с exit=0 НЕ доказывает запуск записи: после UAC обязательно проверить `wpr -status`, а для обёртки — лог и exit-код дочернего процесса. ETL считается существующим результатом только после проверки файла и успешного `wpr -stop`.
12. **Неelevated `wpr -status` может лгать**: при активных `WPR_initiated_WprApp_WPR System/Event Collector` он писал `not recording`; фактические сессии/temp-ETL показал `logman query -ets`. `0xc5583001` = profiles already running. Не стартовать второй профиль и не останавливать чужой: сначала logman, имя сессии и владелец.
13. **`.cmd` с кириллицей в UTF-8**: hardcoded `D:\Destop\Проект А12\...` в сохранённом UTF-8 cmd дал ненадёжный `cd`, smoke не попал в первую трассу. Делать скрипт ASCII и корень от собственного расположения: `cd /d "%~dp0.."`; проверять ошибку `cd`. После исправления start/run/stop=0 и target PID появился в ETL.
14. **Повторяемый diagnostic-скрипт**: guard `if exist trace.etl exit 2` сделал второй запуск намеренно пустым. Не удалять прошлый ETL: генерировать уникальный tag (`Get-Date -Format yyyyMMdd_HHmmss`), писать `latest`-указатель и start/run/stop status. Само «готово» пользователя не заменяет проверку файлов/кодов.
15. **Подтвердить состав ETL до дорогого разбора**: установлены `xperf`/`wpaexporter` в `C:\Program Files (x86)\Windows Kits\10\Windows Performance Toolkit`. `xperf -i trace.etl -a process -thread -ao process.txt` быстро подтверждает PID/имя workload; доступны действия `profile -detail`, `cswitch`, `process`, `stack`, символы включаются `-symbols`. `wpaexporter` без `-profile` в пробе создал ноль таблиц, а пробелы/порядок аргументов профиля потребовали отдельного разбора — не считать exit=0 экспортом.
16. **Не менять привилегии измеряемого процесса**: admin WPR + elevated smoke дал валидный ETL, но без привычного замедления; это отдельный baseline. Для причинной трассы WPR запускается/останавливается elevated, а workload должен идти в обычном Medium Integrity, с подтверждённым симптомом в окне записи.
