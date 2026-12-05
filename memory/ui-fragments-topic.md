---
name: ui-fragments-topic
description: UI-фрагменты (.gui-ссылки с параметрами) — формат, раскрытие,
  адресация, ловушки; закоммичено ff23d12 11-20
metadata:
  node_type: memory
  type: project
  originSessionId: sess_e70a7e77-7f73-4d94-874f-ff8d0885c481
---

# UI-фрагменты (.gui-ссылки с параметрами) — 11-20, закоммичено ff23d12

Механика slice-префаба LyShine в минимальном виде. Раскрытие bake-time в
`World::rebuild_ui` (после мержа канвасов, до локали/рантайма), новых нод не
потребовалось.

## Формат
- Слот: элемент с `Component::Fragment { path, params }` (`- fragment: {path: ui/x.gui, params: [{name, value}]}`), сериализация «fragment» — ручные arm'ы в model.rs (паритет прочих компонентов).
- Параметры: `UiDocument::params: Vec<UiParam{name, value}>` (serde default, skip empty — старые .gui читаются). `UiValue` ПЕРЕНЕСЁН из runtime.rs в model.rs (pub use re-export, untagged serde F32/Bool/Str/Color — число всегда F32).
- Подстановка: `{имя}` во ВСЕ строковые поля вставленных элементов (единое правило), F32 целые без дробной части, bool true/false, Color — WARN и литерал; неизвестный токен-имя — WARN once, литерал остаётся.

## Раскрытие (graphon_ui model.rs)
- `expand_fragments(&mut dyn FnMut(&str)->Result<UiDocument,String>)` — loader инжектируется (ядро диска не касается).
- Префикс `#<имя слота>/`; имя слота может уже нести префикс канваса (`#12/slot`) — тогда префикс = имя + «/» без добавления '#'. Вложенные префиксы: strip ONE leading '#' при композиции (`#outer/` + `#inner/leaf` → `#outer/inner/leaf`, НЕ `##`/двойной).
- Корни фрагмента → parent = слот (transform слота = геометрия); вставка СРАЗУ ПОСЛЕ слота (z-порядок «дети»); компонент снимается — слот остаётся контейнером; дошедший в рантайм Fragment — пустой контейнер (arm в emit_component).
- Анимации с префиксом (`#slot/pulse`, треки `#slot/эл.поле`).
- Отказы (битый файл/цикл включений/конфликт имён/неизвестный override) — WARN, слот пустым контейнером (атомарность: конфликт любого имени отклоняет вставку целиком). Цикл ловится общей chain по рекурсии expand_slot→expand_doc. Глубина-страховка 32.

## Адресация/события
- Граф канваса: `#slot/inner.text.value` (хост дописывает `#<id>/`); глобальный: целиком. ui-play-anim: `#slot/pulse`.
- **Роутер событий фикс** (play.rs `ui_event_target`): `#`-голова снимается как entity-канвас ТОЛЬКО если парсится в u64; `#slot/btn` → target 0, путь целиком (иначе слотный префикс терялся и событие сливалось с plain-элементом). ИМЕНА СЛОТОВ НЕ ЧИСТО-ЦИФРОВЫЕ (`#42/…` ушло бы к сущности 42).

## Мир/вотчер
- rebuild_ui: frag_cache HashMap на rebuild (чтение с диска, .gui маленькие).
- `reload_ui_doc_if_active`: пересбор и если в ui_src есть хоть один слот (правка ЛЮБОГО .gui пересобирает — иначе вложенные включения протухали бы молча); фрагмент-релоад НЕ пишет в ui_src (rebuild_ui напрямую).

## Дизайнер (ui_panel.rs)
- Превью НЕ раскрывает слоты (правится источник, не копия): фиолетовая рамка+ярлык пути в draw_gizmos для всех слотов.
- Редактор: поле path + объявленные параметры (значение→override в params слота, ↺ сброс; не-объявленные — серым с ✕). Кеш доков фрагментов `PanelState::frag_defs` (диск один раз на путь, set_doc чистит).
- Секция «Параметры фрагмента» (body_ui, после anims_ui): редактирует doc.params открытого документа.
- component_editor теперь принимает frag_defs (вызов в inspector_ui — disjoint field borrow panel.runtime/panel.frag_defs).

## Ловушки кровью/почти
- raw-string `r#"…"#` рвётся на `"#` внутри YAML (`- name: "#clash/t"`) — нужен `r##"…"##`.
- heredoc в Git Bash обрезал русские тесты на полуслове (известная ловушка) — дописывать тесты через Write-файл + cat.
- Страж docked-варианта: док обрезает хвост инспектора валиком — опоры режутся по вариантам (полный набор только в высоком плавающем), прецедент wave1.
- Тесты: graphon_ui fragment_* 7 шт (74 всего), app ui_event_route_tests 2, страж ui_panel_fragment_editor_visible_both_variants (фикстура на диске с Drop-cleanup). Полный прогон app: 1168 ok + 2 пред-существующих фейла на грязном дереве (demo_canonical/scene_files — чужие правки test_terrain.ges/.meta).

См. [[game-ui-implementation-plan]].
