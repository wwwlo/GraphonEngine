---
name: github-upload-constraints
description: GraphonEngine на GitHub — приватный wwwlo/GraphonEngine, master и origin/master на 547f0262 (2026-12-18); CI удалён, локальные feature-ветки не отправлены
metadata:
  node_type: memory
  type: project
  originSessionId: sess_0dde27fe-9db8-4994-97a3-44eaaa9b992b
---

Проверка 2026-12-02: во всей Git-истории нет blob ≥100 МиБ. `assets/meshes/Normal test.blend` занимает 104 629 729 байт (99,78 МиБ) — лишь на 227 871 байт ниже жёсткого лимита GitHub 100 МиБ; `assets/textures/HDRI/.runtimes/82/82e2689fe2b38a11.gtex` — 85,33 МиБ. Git-pack занимал около 633 МиБ.

Обновление 2026-12-03: создан приватный репозиторий [wwwlo/GraphonEngine](https://github.com/wwwlo/GraphonEngine), видимость подтверждена как `PRIVATE`. Локальный `origin` настроен на `https://github.com/wwwlo/GraphonEngine.git`. GitHub CLI авторизован под аккаунтом `wwwlo` по HTTPS; доступны scopes `gist`, `read:org`, `repo`, `workflow`. В Git Bash команда `gh` не находится через PATH, рабочий полный путь — `"/c/Program Files/GitHub CLI/gh.exe"`.

Первый `git push -u origin master` успешно выполнен 2026-12-03: ветка `master` создана на GitHub и отслеживает `origin/master`. Оба больших файла загружены; GitHub выдал лишь предупреждения о файлах больше рекомендованных 50 МБ и посоветовал Git LFS. Незакоммиченные изменения в push не входили и остались локальными.

Последующий push в тот же день отправил `4e1a07c` (устранение веера navmesh) и `20636f8` (Import/Export `.genav` + `_walk`) в `origin/master`; актуальный удалённый head — `20636f8`. Локальные `assets/nav/ai_demo.genav`, его `.meta` и `assets/scenes/ai_demo.ges.meta` сознательно остались вне этих коммитов.

2026-12-04: по явной просьбе пользователя всё тогдашнее рабочее дерево вошло в `58ca3d5 feat(sequence): добавить постановочные сцены и таймлайн` (49 файлов), включая перечисленные nav/meta-изменения. Push `20636f8..58ca3d5 master -> master` успешен; локальный `master` совпадает с `origin/master`, дерево чистое.

2026-12-04: README-оформление `8374780 docs(readme): оформить стартовую страницу GitHub` сначала ошибочно ушло в новую `docs/github-readme`. После резкого возражения пользователя `master` был fast-forward обновлён до `8374780` и отправлен в `origin/master`; локальный `master` совпадает с удалённым, дерево чистое. Затем по явному требованию пользователя `docs/github-readme` удалена локально и на GitHub.

2026-12-05: push `8374780..a3f7305 master -> master` успешно отправил `943c25e` (Particle hashed alpha), `e29343c` (Oren–Nayar/Cook–Torrance) и `a3f7305` (MaterialPass + исправления ревью). Локальный `master` совпадает с `origin/master` на `a3f7305`; изменённые игровые `.gmat/.meta` не вошли в коммит и остались локальными.

**Why:** Опубликованная ветка содержит только закоммиченное состояние и может отставать от рабочего дерева; единственная отправленная ветка — `master`.

## Обновление 2026-12-18
- `master` = `origin/master` = `547f0262` (2026-12-18), ahead/behind 0/0. Прежнее «удалённый head `a3f7305`» устарело.
- `assets/meshes/Normal test.blend` перезаписан (`347f3b9c`) и теперь 89 349 байт — риск лимита GitHub 100 МиБ по нему больше не актуален. `.git` вырос примерно до 772 МБ (ранее ~633 МБ pack).
- CI удалён 2026-12-12 коммитом `4b99a685`; каталога `.github` в репозитории нет.
- Локально есть ветки и worktree: `feature/start-splash-screen` (Workspaces/worker-02), `feature/content-browser-20261214` (worker-03), `fix/water-p0` (worker-04), `feature/forward-pass-ordering` (worker-05), `feature/escape-room-editor-20261213` (worker-06), `feature/noise-texture-generator-20261217` (без worktree). На origin только `master`.
- Правило про вызов `gh` по полному пути сохраняется.

**How to apply:** Для GitHub CLI в Git Bash использовать полный путь выше, повторная авторизация не нужна, пока `gh auth status` её подтверждает. Перед push после изменения больших ассетов повторно проверять их размеры, особенно `Normal test.blend`; commit и push выполнять только по явной просьбе пользователя.
