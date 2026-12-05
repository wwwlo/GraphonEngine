---
name: test-infra-cwd-and-temp
description: Тестовая инфраструктура GE — CWD_LOCK, temp collisions, temporal A/B isolation и диагностика фильтров
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Тесты: CWD, temp и файловые гонки

- Процессный CWD один: все `set_current_dir` тесты сериализуются общим `CWD_LOCK` и восстанавливают каталог. Лучше не делать chdir: абсолютные пути через `CARGO_MANIFEST_DIR`, game UI — `ui_assets_root()`.
- CWD теста по умолчанию — корень крейта, не workspace; `artifacts/` создавать или адресовать абсолютно.
- Temp names должны быть уникальны по тесту, не только pid: соседний Drop с одинаковым prefix удалит файлы. Для внешних `.gui` conflicts использовать pid+nanos.
- Fresh write/rename может временно давать Windows os error 5 из-за AV: ретраить идемпотентные read/rescan с нарастающей паузой. `.meta` при rename перемещается вместе с asset.
- Падение только в параллельной пачке и зелёный solo → сначала повторить solo/serial и проверить CWD/temp/AV, не бисектить прод-код. NLA tests пишут общие `assets/anims/__nla_test*` и известны такой гонкой; не удалять каталоги с пользовательскими данными ради упрощения проверки. Аналогичные известные флейки: `shader_graph_panel::tests::arrange_undo_redo_refreshes_graph_and_function` (исходные вместо arranged позиций) и `content_browser::tests::sg22i_material_files::sg_drop_shader_graph_creates_material_asset` (разные UID назначения); isolated и полный `--test-threads=1` проходят. 2026-12-04 параллельные повторы дали разные сбои, serial suite — 1654 passed, 8 ignored.
- **Temporal A/B:** каждую комбинацию запускать с новым Renderer/историей. Последовательные серии на общем Renderer контаминируют EMA/TAA и меняют вывод даже при direct-current/отключённой истории. Метрика top-luma MAD не видит пространственный хвост; нужны spread/центроид/PNG.
- Для motion temporal сырые adjacent-frame метрики смешивают дефект с законным параллаксом. Дополнительно рендерить **те же позы** свежим статичным Renderer с тем же числом кадров и сравнивать ROI/центроид/размер. У editor bookmarks учитывать режим: у орбитальной закладки `shift_camera` без перевода во free camera — no-op, что фальсифицирует стрейф как идеальную статику.
- Для scene fog fixtures явно управлять видимостью: `view_camera=None`, `photo=true`, отключить flares/пост, контроль `density=0`. Изменения позиции/tint делать только в памяти, не в ассете. Белый круг может быть FogVolume, lens flare или гизмо — сначала доказать контролем, чей это сигнал.
- `0 passed; N filtered` не означает failed test: фильтр ничего не нашёл или тест не собран. `--exact` требует полный module path.
- `cargo check` не видит `#[cfg(test)]`; компиляцию тестов проверять `cargo test`.
- `wgsl_shaders_parse` проверяет синтаксис, но BGL/format/device validation требует GPU smoke.
- В `custom_lighting_smoke` красная mask-тень может ложно срабатывать на оранжевый пол при глобальном усилении point lights: локализовать пиксели по bounds/ROI до вывода о сломанной тени. Для physically normalized diffuse `/pi` в тестовой копии компенсировать только point accumulator, не свет сцены и не delivered asset; иначе цветовые пороги перестают измерять мишень.
- Git Bash `grep -rl` может выдать CRLF/backslashes: нормализовать перед циклом. После batch edits проверять отсутствие literal regex мусора и первые байты файлов.
- Временный `tmp_dump_terrain_fragment` помечен `#[ignore]`; прежний «вечный failed» больше не норма.

Связано: [[check-exit-codes-not-just-grep]], [[running-editor-dirties-meta]], [[fog-sky-topic]].
