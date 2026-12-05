---
name: png-measure-gdi-plus
description: Замер яркости/профиля строк/кроп PNG-артефактов без PIL —
  PowerShell GDI+ рецепт и ловушки (11-22)
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_3a00a0a1-046e-4d68-a753-52db16b5bade
---

# Замер PNG-артефактов через PowerShell GDI+

Ситуация: `python` на машине без PIL, чисто-питоновский декод PNG 1280×720 (921k px) — неприемлемо медленный. Рабочая замена — PowerShell + System.Drawing (GDI+ всегда есть на Windows).

### Рецепт
- Средняя яркость полосы / доля ~чёрных пикселей: `[System.Drawing.Bitmap]::FromFile(...)` → `GetPixel(x,y)` с прореживанием (x+=2, y+=2 — точности хватает, в разы быстрее). Доля «~black»: считать `R<4 && G<4 && B<4`.
- Профиль строк (где именно темно): mean по строке, y += 8.
- Кроп+апскейл для глаз: второй Bitmap → Graphics.FromImage → DrawImage с dest/src Rectangle → апскейл ×2 с InterpolationMode NearestNeighbor → Save. Результат: тонкая полоса становится видимой.

### Ловушки (пойманы 11-22)
- `New-Object System.Drawing.Bitmap($w, $ch * 2)` падает «нет перегрузки с 4 аргументами» — парсер ломит список по запятой/звёздочке. Только `New-Object System.Drawing.Bitmap -ArgumentList $w, ($ch * 2)`; Rectangle — аналогично `-ArgumentList 0, $y0, $w, $ch`.
- Bash съедает `$`-переменные PowerShell внутри двойных кавычек (`$h - $y0` превращается в ` - `) — глупые ошибки «op_Subtraction». Писать скрипт файлом (Write tool, LF — powershell переваривает) и запускать `powershell -NoProfile -ExecutionPolicy Bypass -File script.ps1`, не `-Command "..."`.
- `Bitmap.FromFile` держит lock на файл — `Dispose()` всех bitmap/graphics обязателен (иначе повторный Save/перезапуск падает).
- Численные выводы противоречат глазам — сверять с кропом (mean 81/255 у «чёрного» низа бывает из-за нескольких ярких искр; доля ~black-пикселей информативнее mean).
- **GetPixel вне границ бросает исключение ПО КАЖДОМУ пикселю** — цикл с `x -lt 2100` по файлу 1280 шириной выдал 11 МБ спама в persisted-лог. Границы цикла — от фактических `$im.Width/$Height`, прочитанных из файла, а не от ожидаемого разрешения (выход screenshot-бина всегда 1280×720, даже при GRAPHON_SCALE=2).
- Байт-идентичность файлов — `cmp -s a b` (exit 0 = одинаковы): средние по полосам могли совпасть до 2 знаков и при разных кадрах — статистика не решает вопрос «одинаковые ли прогоны».
- Кириллический путь в .ps1, запущенном через `-File`, читается в ANSI и ломается («Р?С?Р?...») — FromFile такого файла не находит; копировать PNG в %TEMP% (ASCII) и мерять оттуда.
