---
name: running-editor-dirties-meta
description: Живой редактор и smoke меняют assets/.meta — диагностика шума, uid
  refs и canonical scenes
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Живой редактор и грязные ассеты

**Why:** редактор, тесты и smoke могут перезаписывать `.ges/.gsg/.meta` незаметно; поиск «бага в коде» и массовый checkout способны уничтожить пользовательские данные.

**How to apply:**
- Перед выводами о dirty tree проверить `tasklist //FI "IMAGENAME eq graphon_app.exe"`. Закрыть/пересобрать редактор до внешней правки сцен, иначе in-memory save вернёт старое содержимое.
- Отличать mtime/hash/size шум от uid: `git diff` по `^[+-]uid:`. Не откатывать файлы списком вслепую и не трогать untracked assets.
- После собственных smoke вернуть только подтверждённые side effects. Если restore оставил фантомный `M` при пустом diff (CRLF/index), byte-restore через `git show HEAD:path > path` допустим только для исходно чистого файла.
- При test failure на содержимом asset сначала проверить mtime, начало файла и git diff. Редактор может заменить `water.gsg` или `demo.ges`; это данные, не доказательство codegen regression.
- UID regeneration не обновляет refs в сценах. При известном актуальном `.meta` можно однострочно заменить stale uid в `.ges` при закрытом редакторе; не пересоздавать uid повторно.
- Канонический `demo.ges` восстанавливается `cargo run --bin scenedump` (debug), `.meta` не меняется. При намеренной правке `SceneData::demo()` регенерировать в том же коммите; editor-resaved demo в канонический коммит не брать.
- Тестовый gate против перезаписи существующих repo `.meta` реализован `cd0d116`, см. [[save-system-topic]]. Он уменьшает, но не отменяет проверку diff после live/smoke.
- `git status` сам по себе недостаточен после restore: проверять `git diff --exit-code` и содержимое.
- `cargo run -p graphon_app --bin curve_smoke` 2026-11-30 при шаге сейва редактора кривой перезаписывал `assets/curves/Костёр_size_over_lifetime (2).gecv` и `.meta` (hash/size/mtime). Оба файла были исходно чистыми, поэтому после прогона возвращались точечно `git checkout --` только они; остальные dirty assets — пользовательские. Повторять проверку status после каждого запуска.
- `point_shadow_smoke` 2026-12-02 при `AssetRegistry::scan` обновлял `assets/scenes/test_fx.ges.meta` под уже изменённую пользователем `.ges`. Исходно `.meta` была чистой, поэтому после каждого прогона возвращались только её hash/size/mtime; сама `test_fx.ges` не откатывалась. Smoke без финального status/diff может оставить такой side effect незамеченным.
- Живой `ai_demo.ges` может пересохранить всю сцену без явного Save: появляются UID refs, surfaces и float-округления. Перед выборочным коммитом проверять именно staged diff, а не только status; для исходно чистой сцены убрать такие side effects и повторно применить только целевую правку. Чужую заранее изменённую `.meta` в такой коммит не захватывать.
- Для smoke с `AssetRegistry::scan` безопаснее запускать уже собранный exe из `target/<case>/` с минимальной копией `assets/`: scan вызывает `refresh_meta` для всех найденных файлов, а при изолированном CWD обновляются только копии. Так 2026-12-04 `custom_lighting_smoke` прогонялся без записи в рабочие `.meta`; исходные сцены и пользовательские dirty assets не трогать.
