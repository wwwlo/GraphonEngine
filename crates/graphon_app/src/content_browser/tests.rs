//! Тесты контент-браузера (этап R7: механический вынос без изменения логики).
#[path = "material_reveal_tests.rs"]
mod material_reveal_tests;

use super::*;

use super::*;

/// DnD текстуры в шейдер-граф: поверхность живого холста (окно/док),
/// над которой drop_payload груз не съедает. Закрытый редактор, а также
/// .gmat (холста snarl там нет — груз отдаётся обычному пути).
#[test]
fn sg_canvas_surface_only_when_graph_editing() {
    let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(300.0, 200.0));
    let mut session = crate::editor::test_session();
    // Закрыт — нет поверхности.
    assert!(sg_canvas_surface(&session).is_none());
    // Док с .gsg — rect дока прошлого кадра.
    session.shader_editor_open = true;
    session.shader_editor_docked = true;
    session.shader_editing = Some("shader_graphs/tile_blend.gsg".into());
    session.shader_panel.dock_rect = Some(rect);
    assert_eq!(sg_canvas_surface(&session), Some(rect));
    // .gsm — редактора графа на экране нет.
    session.shader_editing = Some("materials/m.gsm".into());
    assert!(sg_canvas_surface(&session).is_none());
    // Плавающее окно — rect из настроек по заголовку «Шейдер-граф — имя».
    session.shader_editing = Some(String::new());
    session.shader_editor_docked = false;
    session.shader_panel.dock_rect = None;
    session.shader_panel.name = "blank".into();
    session.capture_float_rect(
        &format!("{} — {}", crate::editor::WIN_SHADER_GRAPH, "blank"),
        rect,
    );
    assert_eq!(sg_canvas_surface(&session), Some(rect));
}

/// Страж жизни груза DnD (регрессия: входной безусловный clear_payload
/// в drop_payload убивал груз ДО проверки sg_canvas_surface — нода
/// ConstantTexture в шейдер-графе не появлялась никогда). Релиз над
/// холстом SG — груз жив (его забирает snarl_ui ниже по кадру); релиз
/// по панели браузера — груз жив (on_end_pass плагина сам сожрёт его
/// на кадре релиза); ветка дерева — груз съеден здесь.
#[test]
fn drop_payload_payload_lifetime_over_sg_canvas() {
    let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(300.0, 200.0));
    let mut session = crate::editor::test_session();
    session.shader_editor_open = true;
    session.shader_editor_docked = true;
    session.shader_editing = Some("shader_graphs/tile_blend.gsg".into());
    session.shader_panel.dock_rect = Some(rect);
    session.browser.panel_top = Some(600.0);
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 900.0),
    ));
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let set_tex = |ui: &mut egui::Ui| {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: "assets/textures/t.png".into(),
                        label: "t".into(),
                        kind: AssetKind::Texture,
                        rel: "textures/t.png".into(),
                    },
                );
            };
            // 1) Релиз над холстом SG: груз ОБЯЗАН пережить drop_payload —
            // иначе панель (рисуется ниже в кадре) не поставит ноду.
            set_tex(ui);
            asset_ops::drop_payload(ui, &mut world, &mut session, Some(rect.center()));
            assert!(
                egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()),
                "груз над холстом SG должен пережить drop_payload"
            );
            // 2) Релиз ниже вьюпорта и мимо холста (по панели браузера):
            // груз не съедается — его на кадре релиза погасит сам egui.
            egui::DragAndDrop::clear_payload(ui.ctx());
            set_tex(ui);
            asset_ops::drop_payload(ui, &mut world, &mut session, Some(egui::pos2(800.0, 800.0)));
            assert!(
                egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()),
                "груз по панели браузера не съедается — доживёт до on_end_pass"
            );
            // 3) Ветка дерева (DB1) — потребитель: груз съеден здесь.
            // rel пустой — встроенный меш: переноса файла нет, только
            // семантика груза.
            egui::DragAndDrop::clear_payload(ui.ctx());
            egui::DragAndDrop::set_payload(
                ui.ctx(),
                DragAsset {
                    key: "cube".into(),
                    label: "cube".into(),
                    kind: AssetKind::Mesh,
                    rel: "".into(),
                },
            );
            session.browser.drop_folder = Some("".into());
            asset_ops::drop_payload(ui, &mut world, &mut session, Some(rect.center()));
            assert!(
                !egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()),
                "ветка дерева — потребитель: груз гаснет в drop_payload"
            );
        });
    });
    full.textures_delta.clear();
}

/// Цель-папка видит указатель во время активного drag другого виджета:
/// обычный hovered в этом состоянии false, поэтому используется
/// contains_pointer. Уход с цели очищается кадровым reset в tree_ui.
#[test]
fn folder_drop_target_uses_pointer_during_drag() {
    let ctx = egui::Context::default();
    let mut session = crate::editor::test_session();
    let target = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(100.0, 40.0));
    let source = egui::Rect::from_min_size(egui::pos2(240.0, 200.0), egui::vec2(80.0, 40.0));
    let input = |events| {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(400.0, 300.0),
        ));
        raw.events = events;
        raw
    };
    let frame = |raw: egui::RawInput, session: &mut crate::editor::EditorSession| {
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::no_frame().show(ctx, |ui| {
                // tree_ui делает этот reset перед отрисовкой целей.
                session.browser.drop_folder = None;
                let target_resp = ui.allocate_rect(target, egui::Sense::click_and_drag());
                folder_drop_target(ui, session, &target_resp, "textures");
                let _source_resp = ui.allocate_rect(source, egui::Sense::click_and_drag());
                if !egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()) {
                    egui::DragAndDrop::set_payload(
                        ui.ctx(),
                        DragAsset {
                            key: "assets/textures/t.png".into(),
                            label: "t".into(),
                            kind: AssetKind::Texture,
                            rel: "textures/t.png".into(),
                        },
                    );
                }
            });
        });
        full.textures_delta.clear();
        full
    };

    // Прогрев регистрирует цель в слоях; drag начинается на другом виджете.
    frame(egui::RawInput::default(), &mut session);
    frame(
        input(vec![
            egui::Event::PointerMoved(source.center()),
            egui::Event::PointerButton {
                pos: source.center(),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ]),
        &mut session,
    );
    assert_eq!(session.browser.drop_folder, None);
    frame(
        input(vec![egui::Event::PointerMoved(target.center())]),
        &mut session,
    );
    assert_eq!(session.browser.drop_folder.as_deref(), Some("textures"));
    frame(
        input(vec![egui::Event::PointerMoved(egui::pos2(180.0, 150.0))]),
        &mut session,
    );
    assert_eq!(session.browser.drop_folder, None);
}

/// Клик по тайлу: без модификаторов — одиночный выбор (мультиселект
/// сбрасывается), Ctrl — тогл (якорь не трогаем), Shift — диапазон от
/// якоря по `order` в обе стороны; ключ вне порядка — запасной
/// одиночный выбор.
#[test]
fn click_select_plain_ctrl_shift() {
    let mut b = Browser::default();
    b.order = vec!["a".into(), "b".into(), "c".into(), "d".into()];

    b.click_select("b", false, false);
    assert_eq!(b.selected.as_deref(), Some("b"));
    assert!(b.selected_extra.is_empty());

    // Ctrl: тогл добавляет и снимает; якорь игнорируется.
    b.click_select("c", true, false);
    assert_eq!(b.selected_extra, vec!["c"]);
    b.click_select("b", true, false);
    assert_eq!(b.selected_extra, vec!["c"], "якорь не в extras");
    b.click_select("c", true, false);
    assert!(b.selected_extra.is_empty());

    // Shift: диапазон от якоря b до d → extras [c, d] (якорь не входит).
    b.click_select("d", false, true);
    assert_eq!(b.selected.as_deref(), Some("b"), "якорь прежний");
    assert_eq!(b.selected_extra, vec!["c", "d"]);

    // Обратный диапазон: обычный клик по d (новый якорь), затем
    // shift-клик на a → range [a..d] минус якорь = [a, b, c].
    b.click_select("d", false, false);
    b.click_select("a", false, true);
    assert_eq!(b.selected_extra, vec!["a", "b", "c"]);

    // Диапазон ЗАМЕНЯет extras, а не дополняет: якорь d → shift на c.
    b.click_select("c", false, true);
    assert_eq!(b.selected_extra, vec!["c"]);

    // Ключ вне порядка (протухший листинг) — запасной одиночный выбор.
    b.click_select("zzz", false, true);
    assert_eq!(b.selected.as_deref(), Some("zzz"));
    assert!(b.selected_extra.is_empty());
}

/// Порядок тайлов для Shift-диапазона: листинг как есть (папки/файлы
/// уже отсортированы scan_dir), меш без кэша имён — один ключ
/// «file:rel», «Встроенные» — три процедурных ключа.
#[test]
fn rebuild_order_listing_and_builtin() {
    let mut b = Browser::default();
    b.listing = Some(
        vec![
            AssetEntry::new("b".into(), "meshes/b.gltf".into(), AssetKind::Mesh, None),
            AssetEntry::new(
                "a".into(),
                "textures/a.png".into(),
                AssetKind::Texture,
                None,
            ),
        ]
        .into(),
    );
    b.rebuild_order();
    // meshes/b.gltf нет на диске → имена пустые → один тайл-заглушка.
    assert_eq!(b.order, vec!["file:meshes/b.gltf", "textures/a.png"]);

    let mut b = Browser::default();
    b.cwd = BUILTIN_REL.to_string();
    b.rebuild_order();
    assert_eq!(b.order, vec!["plane", "cube", "sphere"]);
}

/// Предикат видимости LOD-линии (49b-UI): уровни 1..n скрыты свёрнутой
/// группой, голова `_LOD0` и «немarked»-имена видны всегда. Тот же
/// предикат качает и отрисовку, и rebuild_order.
#[test]
fn mesh_line_visible_lod_collapse() {
    let names = vec![
        "Rock_LOD0".to_string(),
        "Rock_LOD1".to_string(),
        "Tree".to_string(),
    ];
    let mut lod = std::collections::HashSet::new();
    assert!(mesh_line_visible(&names, "m.gltf", "Rock_LOD0", &lod));
    assert!(!mesh_line_visible(&names, "m.gltf", "Rock_LOD1", &lod));
    assert!(mesh_line_visible(&names, "m.gltf", "Tree", &lod));
    lod.insert("m.gltf#Rock".to_string());
    assert!(mesh_line_visible(&names, "m.gltf", "Rock_LOD1", &lod));
}

/// Драг тайла из выделения несёт всё выделение во вьюпорт: гружёный
/// ключ первым, затем якорь и extras без дублей; драг тайла вне
/// выделения — один ключ.
#[test]
fn spawn_drag_keys_from_selection() {
    let mut b = Browser::default();
    b.order = vec!["a".into(), "b".into(), "c".into(), "d".into()];
    b.select_single("a");
    b.click_select("c", false, true);
    assert_eq!(b.selected_extra, vec!["b", "c"]);

    // Гружёный из extras: пачка = он, якорь, остальные extras.
    assert_eq!(b.spawn_drag_keys("b"), vec!["b", "a", "c"]);
    // Гружёный якорь: пачка = он + extras.
    assert_eq!(b.spawn_drag_keys("a"), vec!["a", "b", "c"]);
    // Вне выделения: один ключ.
    assert_eq!(b.spawn_drag_keys("zzz"), vec!["zzz"]);
}

/// Счётчик визора повторяет состав мультиспавна: mesh + texture совместимы,
/// звук в эту группу не входит; назначаемые типы всегда одиночные.
#[test]
fn drag_asset_count_matches_spawn_group() {
    let mut world = crate::world::World::new();
    let mut session = crate::editor::test_session();
    session.browser.select_single("file:meshes/a.glb#A");
    session.browser.selected_extra = vec![
        "file:meshes/b.glb#B".into(),
        "textures/t.png".into(),
        "sounds/s.wav".into(),
        "prefabs/a.gesp".into(),
        "prefabs/b.gesp".into(),
    ];
    let drag = |key: &str, kind: AssetKind| {
        let original = key;
        let key = key.strip_prefix("file:").unwrap_or(key);
        let rel = key.split('#').next().unwrap_or(key);
        let rel = rel.strip_prefix("assets/").unwrap_or(rel);
        DragAsset {
            key: original.into(),
            label: key.into(),
            kind,
            rel: rel.into(),
        }
    };
    assert_eq!(
        drag_asset_count(
            &world,
            &session,
            &drag("file:meshes/a.glb#A", AssetKind::Mesh),
        ),
        3
    );
    session.browser.drop_folder = Some("textures".into());
    assert_eq!(
        drag_asset_count(
            &world,
            &session,
            &drag("file:meshes/a.glb#A", AssetKind::Mesh),
        ),
        6,
        "в папку переносятся все выделенные файловые ассеты"
    );
    session.browser.drop_folder = None;
    assert_eq!(
        drag_asset_count(&world, &session, &drag("sounds/s.wav", AssetKind::Sound)),
        1
    );
    assert_eq!(
        drag_asset_count(&world, &session, &drag("prefabs/a.gesp", AssetKind::Prefab),),
        2
    );
    let scene = drag("scenes/test.ges", AssetKind::Scene);
    assert!(spawn_drag_accepts(&scene, "file:meshes/b.glb#B"));
    assert!(spawn_drag_accepts(&scene, "textures/t.png"));
    assert!(!spawn_drag_accepts(&scene, "sounds/s.wav"));
    assert_eq!(
        drag_asset_count(
            &world,
            &session,
            &drag("materials/m.gmat", AssetKind::Material),
        ),
        1
    );

    session.add_decal(&mut world, (0.0, 0.0));
    session.selected_decal = Some(0);
    assert_eq!(
        drag_asset_count(
            &world,
            &session,
            &drag("textures/t.png", AssetKind::Texture)
        ),
        1,
        "при живой цели-декали текстура назначается ей, а не спавнится группой"
    );
}

/// Визор по умолчанию справа-снизу, у правого/нижнего края перескакивает на
/// противоположную сторону и не выходит за viewport даже на крошечном окне.
#[test]
fn drag_overlay_rect_flips_and_stays_inside() {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let size = egui::vec2(180.0, 32.0);
    let start = drag_overlay_rect(egui::pos2(20.0, 20.0), size, screen);
    assert_eq!(start.min, egui::pos2(34.0, 38.0));
    for pointer in [
        egui::pos2(0.0, 0.0),
        egui::pos2(790.0, 20.0),
        egui::pos2(20.0, 590.0),
        egui::pos2(790.0, 590.0),
    ] {
        let rect = drag_overlay_rect(pointer, size, screen);
        assert!(rect.min.x >= screen.min.x && rect.min.y >= screen.min.y);
        assert!(rect.max.x <= screen.max.x && rect.max.y <= screen.max.y);
    }
    let bottom_right = drag_overlay_rect(egui::pos2(790.0, 590.0), size, screen);
    assert!(bottom_right.right() < 790.0);
    assert!(bottom_right.bottom() < 590.0);

    let tiny = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(20.0, 16.0));
    let rect = drag_overlay_rect(tiny.center(), size, tiny);
    assert_eq!(rect.size(), egui::vec2(8.0, 4.0));
}

/// Плашка рисуется при активном primary-drag и не остаётся на кадр релиза,
/// даже если payload ещё жив до очистки DragAndDrop в конце прохода.
#[test]
fn asset_drag_overlay_visible_only_while_dragging() {
    let ctx = egui::Context::default();
    let world = crate::world::World::new();
    let session = crate::editor::test_session();
    let pos = egui::pos2(100.0, 100.0);
    let input = |pressed: bool| {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        ));
        raw.events = vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            },
        ];
        raw
    };
    let frame = |raw: egui::RawInput| {
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::DragAndDrop::set_payload(
                ctx,
                DragAsset {
                    key: "cube".into(),
                    label: "Cube".into(),
                    kind: AssetKind::Mesh,
                    rel: String::new(),
                },
            );
            asset_drag_overlay(ctx, &world, &session);
        });
        full.textures_delta.clear();
        full
    };

    assert!(!frame(input(true)).shapes.is_empty());
    assert!(frame(input(false)).shapes.is_empty());
}

/// delete_targets: дедуп «file:rel#имя» ↔ «file:rel», union якоря и
/// extras, отсев встроенных примитивов и ключей, которых нет на диске;
/// папка — голый rel без точки, is_dir по диску.
#[test]
fn delete_targets_rules() {
    let tmp = TempDir::new("del_targets");
    let root = tmp.0.clone();
    std::fs::create_dir_all(root.join("packs/deep")).unwrap();
    std::fs::write(root.join("packs/a.png"), b"x").unwrap();
    std::fs::write(root.join("b.png"), b"x").unwrap();

    let mut b = Browser::default();
    b.selected = Some("file:packs/a.png#Quad".to_string());
    b.selected_extra = vec![
        "file:packs/a.png".to_string(), // дубль после нормализации
        "b.png".to_string(),
        "cube".to_string(),      // встроенный примитив — нет на диске
        "ghost.png".to_string(), // протухший ключ
    ];
    let mut t = delete_targets(&b, &root);
    t.sort();
    assert_eq!(
        t,
        vec![
            ("b.png".to_string(), false),
            ("packs/a.png".to_string(), false),
        ]
    );
    // Папка: голый rel без точки — is_dir по диску.
    b.selected = Some("packs".to_string());
    b.selected_extra.clear();
    assert_eq!(delete_targets(&b, &root), vec![("packs".to_string(), true)]);
}

/// fs_delete_file: файл + .meta + .paint + runtime-файлы уходят с
/// диска (чужой рантайм в той же корзине уцелевает, пустые корзина
/// и .runtimes схлопываются); fs_delete_folder — рекурсивно, с .meta
/// и вложенными .runtimes.
/// Ядро автоэкспорта (BL6): первоклассные .gem/.gesk пишутся рядом с
/// source и в библиотеку мира под «file:<rel>» — без session (дроп/
/// диалог сами ресcan'ят и инвалидируют браузер после import_one).
#[test]
fn export_gem_for_source_writes_files_and_library_entries() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("assets/meshes/fox.glb");
    if !src.is_file() {
        return;
    }
    let root = std::env::temp_dir().join(format!("ge_auto_gem_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::copy(&src, root.join("fox.glb")).unwrap();

    let mut world = crate::world::World::new();
    let n =
        super::asset_ops::export_gem_for_source_in(&root, &mut world, "fox.glb").expect("экспорт");
    assert_eq!(n, 1, "один меш — один экспорт");
    assert!(root.join("fox.gem").is_file(), ".gem рядом с source");
    assert!(root.join("fox.gesk").is_file(), ".gesk при скине");
    assert!(
        world.meshes.id_of("file:fox.gem").is_some(),
        "первоклассный .gem в библиотеке"
    );

    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn fs_delete_removes_sidecars() {
    let tmp = TempDir::new("fs_delete");
    let root = tmp.0.clone();
    std::fs::create_dir_all(root.join("d/.runtimes/ab")).unwrap();
    std::fs::write(root.join("d/x.png"), b"x").unwrap();
    std::fs::write(root.join("d/x.png.meta"), b"m").unwrap();
    std::fs::write(root.join("d/.runtimes/ab/junk.gem"), b"r").unwrap();

    std::fs::write(root.join("y.png"), b"x").unwrap();
    crate::asset_ids::ensure_uid(&root.join("y.png"), crate::asset_ids::MetaKind::Texture);
    let uid = crate::asset_ids::read_meta(&root.join("y.png"))
        .unwrap()
        .uid;
    let bucket = root
        .join(".runtimes")
        .join(format!("{:02x}", (uid >> 56) as u8));
    std::fs::create_dir_all(&bucket).unwrap();
    std::fs::write(bucket.join(format!("{uid:016x}.gtex")), b"r").unwrap();
    std::fs::write(bucket.join(format!("{uid:016x}_deadbeef.gem")), b"r").unwrap();
    // Чужой рантайм (другой uid, соседняя корзина) — обязан уцелеть.
    let foreign_bucket = root.join(".runtimes").join("cd");
    std::fs::create_dir_all(&foreign_bucket).unwrap();
    std::fs::write(foreign_bucket.join("cd00000000000000_1.gem"), b"r").unwrap();
    std::fs::write(root.join("y.png.paint"), b"p").unwrap();

    fs_delete_file(&root, "y.png").unwrap();
    assert!(!root.join("y.png").exists());
    assert!(!root.join("y.png.meta").exists());
    assert!(!root.join("y.png.paint").exists());
    assert!(!bucket.join(format!("{uid:016x}.gtex")).exists());
    assert!(!bucket.join(format!("{uid:016x}_deadbeef.gem")).exists());
    assert!(!bucket.exists(), "наша корзина схлопнулась");
    assert!(
        foreign_bucket.join("cd00000000000000_1.gem").exists(),
        "чужой uid не трогаем"
    );
    assert!(
        root.join(".runtimes").exists(),
        "чужая корзина держит .runtimes"
    );

    fs_delete_folder(&root, "d").unwrap();
    assert!(!root.join("d").exists());
}

/// purge_deleted: выделение/раскрытие/избранное/cwd чистятся под
/// удалённые файлы и папки (папки — с префиксом); вернул true —
/// избранное менялось.
#[test]
fn purge_deleted_cleans_state() {
    let mut b = Browser::default();
    b.selected = Some("file:packs/a.png#Quad".to_string());
    b.selected_extra = vec!["packs/b.png".to_string(), "other.png".to_string()];
    b.expanded.insert("packs".to_string());
    b.expanded.insert("packs/deep".to_string());
    b.expanded.insert("keep".to_string());
    b.lod_expanded.insert("packs/a.png#Quad".to_string());
    b.lod_expanded.insert("keep.glb#Base".to_string());
    b.settings.favorite_folders = vec!["packs".to_string(), "keep".to_string()];
    b.settings.favorite_assets = vec!["packs/a.png".to_string(), "other.png".to_string()];
    b.cwd = "packs/deep".to_string();

    let changed = b.purge_deleted(&[
        ("packs".to_string(), true),
        ("other.png".to_string(), false),
    ]);

    assert!(changed, "избранное менялось — ждём true");
    assert_eq!(b.selected, None);
    assert!(b.selected_extra.is_empty());
    assert!(b.expanded.contains("keep"));
    assert!(!b.expanded.contains("packs") && !b.expanded.contains("packs/deep"));
    assert!(!b.lod_expanded.contains("packs/a.png#Quad"));
    assert!(b.lod_expanded.contains("keep.glb#Base"));
    assert_eq!(b.settings.favorite_folders, vec!["keep".to_string()]);
    assert!(b.settings.favorite_assets.is_empty());
    assert_eq!(b.cwd, "");
}

/// Страж раскладки: диалог подтверждения удаления виден целиком
/// (вопрос, цели, кнопки) в доке и плавающем окне браузера.
#[test]
fn delete_popup_visible_headless() {
    let previews: PreviewStore =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut session = crate::editor::test_session();
    session.browser.open = true;
    session.browser.docked = true;
    session.browser.delete_pending = Some(vec![
        ("textures/grid.png".to_string(), false),
        ("packs".to_string(), true),
    ]);
    // RefsIndex::build не дёргаем (прогон по assets/ не нужен —
    // users_of пуст = «нигде не используется»).
    session.refs_dirty = false;
    session.browser.delete_preflight = Some((
        normalize_deletion_targets(session.browser.delete_pending.clone().unwrap()),
        vec!["other/s.ges".into()],
    ));
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession|
     -> Vec<String> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if session.browser.docked {
                    let _ = super::browser_docked_ui(ui, world, session, &previews);
                } else {
                    super::browser_float_ui(ui, world, session, &previews, None);
                }
            });
        });
        full.textures_delta.clear();
        full.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect()
    };
    // Док: тоже прогрев — новое egui::Window первым кадром делает
    // sizing-пасс без шейпов (ловушка №3 egui-layout-guard).
    let _ = run(&mut world, &mut session);
    for needle in [
        "Безвозвратно удалить",
        "Используется в",
        "other/s.ges",
        "grid.png",
        "packs",
        "Удалить",
        "Отмена",
    ] {
        let texts = run(&mut world, &mut session);
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "док: «{needle}» пропал из кадра: {texts:?}"
        );
    }
    // Плавающее окно: первый прогон — sizing-пасс egui, проверяем второй.
    session.browser.docked = false;
    let _ = run(&mut world, &mut session);
    for needle in [
        "Безвозвратно удалить",
        "Используется в",
        "other/s.ges",
        "grid.png",
        "packs",
        "Удалить",
        "Отмена",
    ] {
        let texts = run(&mut world, &mut session);
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "float: «{needle}» пропал из кадра: {texts:?}"
        );
    }
}

/// ЗОНД иконных режимов: подпись под иконкой во всех трёх видах значков;
/// печать реального текста подписи (усечение длинных имён).
#[test]
fn icon_modes_label_under_icon() {
    let previews: PreviewStore =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    for mode in [ViewMode::LargeIcons, ViewMode::Icons, ViewMode::SmallIcons] {
        let mut session = crate::editor::test_session();
        session.browser.view = mode;
        let mut world = crate::world::World::new();
        let entries = vec![AssetEntry::new(
            "Sponza_очень_длинное_имя.gltf".into(),
            "meshes/Sponza".into(),
            AssetKind::Folder,
            None,
        )];
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(600.0, 400.0),
        ));
        let mut full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            listing_tiles(
                                ui,
                                &mut world,
                                &mut session,
                                &previews,
                                &entries,
                                false,
                                "meshes",
                            );
                        });
                    });
            });
        });
        full.textures_delta.clear();
        let texts: Vec<(String, [f32; 2])> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => {
                    Some((t.galley.job.text.clone(), [t.pos.x, t.pos.y]))
                }
                _ => None,
            })
            .collect();
        println!("{mode:?}: {texts:?}");
        let label = texts
            .iter()
            .find(|(t, _)| t.starts_with("Sponza"))
            .unwrap_or_else(|| panic!("{mode:?}: подписи нет: {texts:?}"));
        // Подпись ПОД квадратом иконки: ниже половины высоты ячейки.
        let tile_h = match mode {
            ViewMode::LargeIcons => 124.0,
            ViewMode::SmallIcons => 52.0,
            _ => 92.0,
        };
        assert!(
            label.1[1] >= tile_h - 4.0,
            "{mode:?}: подпись не под иконкой: {:?}",
            label.1
        );
    }
}

/// СТРАЖ переноса (сетка как в Godot): значки идут не одной
/// горизонтальной лентой, а переносятся по строкам. Зонд — y-позиции
/// подписей: у ленты все подписи делят один y, у переноса y раскладываются
/// по нескольким строкам. Экран узкий (600px), тайлов больше, чем влезает
/// в строку; высота экрана берётся с запасом, чтобы все строки попали
/// в shapes (ниже валика скролла шейпы не обязаны присутствовать).
/// Ловит оба регреса переноса: both-ScrollArea (ширина бесконечна) и
/// дочерняя scope-ячейка в wrapped-ряду (wrap-проверку не проходит).
#[test]
fn icon_modes_wrap_into_rows_like_godot() {
    let previews: PreviewStore =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let entries: Vec<AssetEntry> = (0..20)
        .map(|i| {
            AssetEntry::new(
                format!("Wrap_{i:02}.ges"),
                format!("scenes/Wrap_{i:02}.ges"),
                AssetKind::Scene,
                None,
            )
        })
        .collect();
    for mode in [ViewMode::LargeIcons, ViewMode::Icons, ViewMode::SmallIcons] {
        let mut session = crate::editor::test_session();
        session.browser.view = mode;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(600.0, 1200.0),
        ));
        let mut full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            listing_tiles(
                                ui,
                                &mut world,
                                &mut session,
                                &previews,
                                &entries,
                                false,
                                "scenes",
                            );
                        });
                    });
            });
        });
        full.textures_delta.clear();
        let (texts, ys): (Vec<String>, std::collections::BTreeSet<i32>) = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) if t.galley.job.text.starts_with("Wrap_") => {
                    Some((t.galley.job.text.clone(), (t.pos.y * 2.0).round() as i32))
                }
                _ => None,
            })
            .fold(Default::default(), |mut acc, (t, y)| {
                acc.0.push(t);
                acc.1.insert(y);
                acc
            });
        assert_eq!(
            texts.len(),
            entries.len(),
            "{mode:?}: не все тайлы в кадре (лента ушла за край?): {texts:?}"
        );
        assert!(
            ys.len() >= 3,
            "{mode:?}: переноса нет — все подписи в одной строке (y: {ys:?})"
        );
    }
}

/// Юнит LOD-свёртки (49b-UI): голова — только `_LOD0` с уровнями за
/// спиной; прячется только член, чья голова есть в списке; регистр
/// суффикса не важен.
#[test]
fn lod_group_helpers_split_heads_and_members() {
    let names: Vec<String> = vec![
        "Tree_LOD0".to_string(),
        "Tree_LOD1".to_string(),
        "Tree_LOD2".to_string(),
        "Rock".to_string(),
        "Bush_LOD1".to_string(),
        "Lone_LOD0".to_string(),
    ];
    assert_eq!(lod_group_head(&names, "Tree_LOD0").as_deref(), Some("Tree"));
    assert_eq!(lod_group_head(&names, "Tree_LOD1"), None);
    assert_eq!(lod_group_head(&names, "Rock"), None);
    assert_eq!(
        lod_group_head(&names, "Lone_LOD0"),
        None,
        "одинокий _LOD0 группы не составляет"
    );
    assert_eq!(
        lod_group_member(&names, "Tree_LOD2").as_deref(),
        Some("Tree")
    );
    assert_eq!(lod_group_member(&names, "Tree_LOD0"), None);
    assert_eq!(lod_group_member(&names, "Rock"), None);
    assert_eq!(
        lod_group_member(&names, "Bush_LOD1"),
        None,
        "уровень без головы не прячется"
    );
    let lower: Vec<String> = vec!["Oak_lod0".to_string(), "Oak_lod1".to_string()];
    assert_eq!(lod_group_head(&lower, "Oak_lod0").as_deref(), Some("Oak"));
    assert_eq!(lod_group_member(&lower, "Oak_lod1").as_deref(), Some("Oak"));
}

/// СТРАЖ LOD-свёртки (49b-UI): уровни 1..n группы скрыты по
/// умолчанию (в кадре — голова `_LOD0` и прочие субмеши), после
/// раскрытия группы — все уровни. Все шесть видов сетки: стрелка
/// рисуется в каждом; обрезку клип-ректом ловит отсутствие подписей
/// в shapes.
#[test]
fn lod_groups_collapsed_by_default() {
    let rel = "meshes/trees.gltf";
    let entries = vec![AssetEntry::new(
        "trees.gltf".into(),
        rel.into(),
        AssetKind::Mesh,
        None,
    )];
    let names: Vec<String> = ["Tree_LOD0", "Tree_LOD1", "Tree_LOD2", "Rock"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let previews: PreviewStore =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    for mode in [
        ViewMode::LargeIcons,
        ViewMode::Icons,
        ViewMode::SmallIcons,
        ViewMode::List,
        ViewMode::Tiles,
        ViewMode::Details,
    ] {
        let mut session = crate::editor::test_session();
        session.browser.view = mode;
        Arc::make_mut(&mut session.browser.mesh_names).insert(rel.to_string(), names.clone());
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let run = |session: &mut crate::editor::EditorSession,
                   world: &mut crate::world::World|
         -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink(false)
                        .show(ui, |ui| match mode {
                            ViewMode::List | ViewMode::Details => {
                                ui.vertical(|ui| {
                                    listing_tiles(
                                        ui, world, session, &previews, &entries, false, "meshes",
                                    )
                                });
                            }
                            _ => {
                                ui.horizontal_wrapped(|ui| {
                                    listing_tiles(
                                        ui, world, session, &previews, &entries, false, "meshes",
                                    )
                                });
                            }
                        });
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };

        let texts = run(&mut session, &mut world);
        let has = |needle: &str| texts.iter().any(|t| t.contains(needle));
        assert!(has("Tree_LOD0"), "{mode:?}: головы нет: {texts:?}");
        assert!(
            !has("Tree_LOD1"),
            "{mode:?}: LOD1 виден свёрнутым: {texts:?}"
        );
        assert!(
            !has("Tree_LOD2"),
            "{mode:?}: LOD2 виден свёрнутым: {texts:?}"
        );
        assert!(
            has("Rock"),
            "{mode:?}: посторонний субмеш пропал: {texts:?}"
        );

        session.browser.lod_expanded.insert(format!("{rel}#Tree"));
        let texts = run(&mut session, &mut world);
        let has = |needle: &str| texts.iter().any(|t| t.contains(needle));
        for needle in ["Tree_LOD0", "Tree_LOD1", "Tree_LOD2", "Rock"] {
            assert!(
                has(needle),
                "{mode:?}: после раскрытия нет «{needle}»: {texts:?}"
            );
        }
    }
}

mod layout;

/// СТРАЖ (импорт текстур): панель ⚙ у выделенной текстуры показывает
/// «Настройки импорта» (пресет/мипы/сжатие). Файл-заглушка не существует
/// — превью серое, но секция настроек от рендера превью не зависит.
#[test]
fn texture_params_show_import_settings() {
    let mut session = crate::editor::test_session();
    session.browser.params_open = true;
    session.browser.select_single("textures/нет_такой.png");
    let mut world = crate::world::World::new();
    let previews: PreviewStore =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(420.0, 1400.0),
    ));
    let mut full = ctx.run_ui(raw.clone(), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            params_ui(ui, &mut world, &mut session, &previews);
        });
    });
    full.textures_delta.clear();
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        texts.iter().any(|t| t == "Настройки импорта"),
        "секции настроек импорта нет: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("Пресет")),
        "строки «Пресет» нет: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "Каналы"),
        "блока каналов нет: {texts:?}"
    );
    // КОНТРАКТ ЗАПИСИ: блок обязан перезаписать черновик сессии текущим
    // st каждый кадр — иначе правки виджетов умирают в конце кадра
    // (регрессия «в настройках ничего нельзя изменить»).
    let (draft_rel, draft) = session
        .browser
        .tex_draft
        .clone()
        .expect("черновик не записан после кадра");
    assert_eq!(draft_rel, "textures/нет_такой.png");
    assert_eq!(draft.preset(), crate::texture_import::TexPreset::Albedo);

    // Правка переживает кадры: виджеты пишут в черновик сессии —
    // на следующем кадре показан он, а не значение из .meta.
    session.browser.tex_draft = Some((
        "textures/нет_такой.png".into(),
        crate::texture_import::TextureSettings {
            preset: "normal".into(),
            ..Default::default()
        },
    ));
    let mut full = ctx.run_ui(raw.clone(), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            params_ui(ui, &mut world, &mut session, &previews);
        });
    });
    full.textures_delta.clear();
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("Normal (нормаль)")),
        "черновик не пережил кадр (кнопки нельзя изменить): {texts:?}"
    );
}

/// Hierarchy принимает совместимый ассет через общий assignment и блокирует
/// fallback несовместимого груза во viewport (без случайного спавна).
#[test]
fn hierarchy_drop_assigns_and_rejects_without_spawn() {
    let mut world = crate::world::World::new();
    let mut session = crate::editor::test_session();
    session.add_object(&mut world, (0.0, 0.0), "cube");
    let id = world.instances[0].id;
    let slot = crate::world::EntitySlot::Object(0);
    assert!(slot_accepts(AssetKind::UiDocument, slot));
    assert!(!slot_accepts(AssetKind::Texture, slot));
    assert!(slot_accepts(
        AssetKind::BehaviorGraph,
        crate::world::EntitySlot::Light(0)
    ));
    assert!(slot_accepts(
        AssetKind::Texture,
        crate::world::EntitySlot::Decal(0)
    ));

    let ctx = egui::Context::default();
    let rect = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(180.0, 24.0));
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(800.0, 600.0),
    ));
    raw.events.push(egui::Event::PointerMoved(rect.center()));
    session.browser.panel_top = Some(500.0);
    let undo_before = session.undo.len();
    let mut full = ctx.run_ui(raw.clone(), |ui| {
        begin_asset_drag_frame(ui.ctx(), &mut session.browser);
        let drag = DragAsset {
            key: "ui/hud.gui".into(),
            label: "hud.gui".into(),
            kind: AssetKind::UiDocument,
            rel: "ui/hud.gui".into(),
        };
        egui::DragAndDrop::set_payload(ui.ctx(), drag);
        register_asset_drop_preview(
            ui,
            AssetDropPreview {
                target: AssetDropTarget::Entity(id),
                rect,
                action: "Назначить интерфейс".into(),
                valid: true,
                count: 1,
            },
        );
        drop_payload(ui, &mut world, &mut session, Some(rect.center()));
    });
    full.textures_delta.clear();
    assert_eq!(
        world.instances[0].canvas.as_ref().map(|c| c.doc.as_str()),
        Some("ui/hud.gui")
    );
    assert!(session.undo.len() > undo_before);
    assert!(!egui::DragAndDrop::has_any_payload(&ctx));

    let count = world.instances.len();
    let toasts = session.toasts.len();
    let mut full = ctx.run_ui(raw, |ui| {
        begin_asset_drag_frame(ui.ctx(), &mut session.browser);
        egui::DragAndDrop::set_payload(
            ui.ctx(),
            DragAsset {
                key: "assets/textures/t.png".into(),
                label: "t.png".into(),
                kind: AssetKind::Texture,
                rel: "textures/t.png".into(),
            },
        );
        register_asset_drop_preview(
            ui,
            AssetDropPreview {
                target: AssetDropTarget::Entity(id),
                rect,
                action: "Текстура несовместима с объектом".into(),
                valid: false,
                count: 1,
            },
        );
        drop_payload(ui, &mut world, &mut session, Some(rect.center()));
    });
    full.textures_delta.clear();
    assert_eq!(world.instances.len(), count, "невалидный drop не спавнит");
    assert!(session.toasts.len() > toasts, "отказ виден пользователю");
}

/// Move сохраняет якорь и extras на новых путях, включая mesh-подобъект и
/// префикс библиотеки звука; неперемещённый ключ не меняется.
#[test]
fn move_remaps_file_selection() {
    let mut browser = Browser::default();
    browser.selected = Some("file:meshes/a.glb#Body".into());
    browser.selected_extra = vec!["sounds/s.wav".into(), "textures/t.png".into()];
    browser.remap_file_selection(&[
        ("meshes/a.glb".into(), "models/a.glb".into()),
        ("sounds/s.wav".into(), "audio/s.wav".into()),
    ]);
    assert_eq!(browser.selected.as_deref(), Some("file:models/a.glb#Body"));
    assert_eq!(
        browser.selected_extra,
        vec!["audio/s.wav".to_string(), "textures/t.png".to_string()]
    );
}

/// Auto-scroll двигает реальную ScrollArea у нижнего и верхнего края;
/// без DragArea/payload её offset не меняется.
#[test]
fn asset_drag_autoscroll_moves_scroll_area() {
    let ctx = egui::Context::default();
    let scroll_id = std::cell::Cell::new(None);
    let inner_rect = std::cell::Cell::new(None);
    let frame = |time: f64, pointer: Option<egui::Pos2>, pressed: bool, with_payload: bool| {
        let mut raw = egui::RawInput::default();
        raw.time = Some(time);
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(300.0, 140.0),
        ));
        if let Some(pos) = pointer {
            raw.events.push(egui::Event::PointerMoved(pos));
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            });
        }
        let mut full = ctx.run_ui(raw, |ui| {
            if with_payload {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: "cube".into(),
                        label: "cube".into(),
                        kind: AssetKind::Mesh,
                        rel: String::new(),
                    },
                );
            }
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let out = egui::ScrollArea::vertical()
                    .id_salt("dnd_autoscroll_test")
                    .max_height(100.0)
                    .show(ui, |ui| {
                        asset_drag_autoscroll(ui);
                        for i in 0..60 {
                            ui.label(format!("row {i}"));
                        }
                    });
                scroll_id.set(Some(out.id));
                inner_rect.set(Some(out.inner_rect));
            });
        });
        full.textures_delta.clear();
    };
    frame(1.0, None, false, false);
    let rect = inner_rect.get().expect("scroll rect");
    let id = scroll_id.get().expect("scroll id");
    let bottom = egui::pos2(rect.center().x, rect.bottom() - 2.0);
    frame(1.0, Some(bottom), true, true);
    for i in 2..6 {
        frame(1.0 + i as f64 / 60.0, Some(bottom), true, true);
    }
    let down = egui::scroll_area::State::load(&ctx, id)
        .expect("scroll state")
        .offset
        .y;
    assert!(down > 0.0, "нижний край должен прокручивать вниз");
    let top = egui::pos2(rect.center().x, rect.top() + 2.0);
    for i in 6..10 {
        frame(1.0 + i as f64 / 60.0, Some(top), true, true);
    }
    let up = egui::scroll_area::State::load(&ctx, id)
        .expect("scroll state")
        .offset
        .y;
    assert!(up < down, "верхний край должен прокручивать вверх");
    frame(2.0, Some(top), false, false);
    assert_eq!(
        egui::scroll_area::State::load(&ctx, id)
            .expect("scroll state")
            .offset
            .y,
        up
    );
}

/// Как в editor::frame, обе фазы выполняются за один проход. На кадре
/// открепления повторная регистрация разделителей на слое окна роняла egui.
#[test]
fn browser_pin_round_trip_keeps_listing_visible() {
    let mut world = World::new();
    let previews = PreviewStore::default();
    let mut session = crate::editor::test_session();
    session.browser.open = true;
    session.browser.docked = true;
    session.browser.dock_height = Some(370.0);
    session.browser.view = ViewMode::List;
    session.browser.listing = Some(
        (0..6)
            .map(|i| {
                let name = format!("Guard_{i}.ges");
                AssetEntry::new(name.clone(), name, AssetKind::Scene, None)
            })
            .collect(),
    );
    session.browser.select_single("Guard_0.ges");
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut frame = |session: &mut EditorSession, events| {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0))),
            events,
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw, |ui| {
            let dock = browser_docked_ui(ui, &mut world, session, &previews);
            browser_float_ui(ui, &mut world, session, &previews, dock);
        });
        full.textures_delta.clear();
        full.shapes
    };
    for params_open in [true, false] {
        session.browser.params_open = params_open;
        for docked in [true, false] {
            frame(&mut session, vec![]);
            frame(&mut session, vec![]);
            let shapes = frame(&mut session, vec![]);
            assert!(
                shapes.iter().any(|s| matches!(&s.shape,
                egui::epaint::Shape::Text(t) if t.galley.job.text == "Guard_5.ges"
                    && s.clip_rect.contains_rect(Rect::from_min_size(t.pos, t.galley.size())))),
                "нижняя строка обрезана, docked={docked}, params_open={params_open}"
            );
            // Головка пина из paint_pin_icon, независимо от переноса тулбара.
            let pos = shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::epaint::Shape::Circle(c)
                        if c.radius == 3.5 && s.clip_rect.contains(c.center) =>
                    {
                        Some(c.center)
                    }
                    _ => None,
                })
                .expect("видимый пин браузера");
            let button = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            frame(
                &mut session,
                vec![egui::Event::PointerMoved(pos), button(true)],
            );
            frame(&mut session, vec![button(false)]);
            assert_eq!(session.browser.docked, !docked);
            assert_eq!(session.browser.selected.as_deref(), Some("Guard_0.ges"));
        }
    }
}

/// Guard для изменённых ScrollArea: нижний элемент листинга и нижние корневые
/// строки дерева видимы в доке и плавающем окне, врап/клип не сломан.
#[test]
fn browser_scroll_content_visible_both_variants() {
    for docked in [true, false] {
        let mut world = crate::world::World::new();
        let mut session = crate::editor::test_session();
        session.browser.open = true;
        session.browser.docked = docked;
        session.browser.view = ViewMode::List;
        session.browser.cwd = "scenes".into();
        session.browser.listing = Some(
            (0..6)
                .map(|i| {
                    AssetEntry::new(
                        format!("Guard_{i:02}.ges"),
                        format!("scenes/Guard_{i:02}.ges"),
                        AssetKind::Scene,
                        None,
                    )
                })
                .collect::<Vec<_>>()
                .into(),
        );
        session.capture_float_rect(
            "Ассеты",
            egui::Rect::from_min_size(egui::pos2(40.0, 40.0), egui::vec2(900.0, 620.0)),
        );
        let previews: PreviewStore =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            ));
            let mut full = ctx.run_ui(raw, |ui| {
                if docked {
                    browser_docked_ui(ui, &mut world, &mut session, &previews);
                } else {
                    browser_float_ui(ui, &mut world, &mut session, &previews, None);
                }
            });
            full.textures_delta.clear();
            texts = full
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
        }
        for needle in [
            "Guard_05",
            "Встроенные",
            "Избранное",
            "Параметры",
            "Выберите ассет в сетке",
        ] {
            assert!(
                texts.iter().any(|text| text.contains(needle)),
                "docked={docked}: «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }
}

/// Уникальная временная папка, удаляется при выходе (без внешних
/// зависимостей).
struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "graphon_cb_test_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn thumb_queue_decodes_ready_runtime_on_main_apply() {
    let tmp = TempDir::new("thumb_queue");
    let source = tmp.0.join("tiny.png");
    let rgba = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
    ];
    let file = std::fs::File::create(&source).unwrap();
    let mut encoder = png::Encoder::new(file, 2, 2);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&rgba)
        .unwrap();
    crate::texture_import::ensure_gtex(&source).unwrap();
    let (expected_rgba, w, h, _) = crate::texture_import::load_texture_at(&source).unwrap();
    let (expected_bytes, tw, th) = downsample_rgba(&expected_rgba, w, h, 128);
    let expected =
        egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &expected_bytes);

    let mut browser = Browser::default();
    browser.request_thumb("tiny.png", source);
    for _ in 0..1000 {
        browser.poll_thumbs();
        if let Some(Some(image)) = browser.thumb_images.get("tiny.png") {
            assert_eq!(image.size, [128, 128]);
            assert_eq!(image.pixels, expected.pixels);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("фоновая миниатюра не появилась");
}

#[test]
fn invalidate_asset_rejects_previous_thumb_generation() {
    let tmp = TempDir::new("thumb_generation");
    let source = tmp.0.join("tiny.png");
    let file = std::fs::File::create(&source).unwrap();
    let mut encoder = png::Encoder::new(file, 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[1, 2, 3, 255])
        .unwrap();
    crate::texture_import::ensure_gtex(&source).unwrap();

    let mut browser = Browser::default();
    browser.request_thumb("tiny.png", source);
    browser.invalidate_asset("tiny.png");
    std::thread::sleep(std::time::Duration::from_millis(10));
    browser.poll_thumbs();
    assert!(!browser.thumb_images.contains_key("tiny.png"));
}

/// Классификация: ассеты узнаваются, служебные файлы скрыты.
#[test]
fn classify_by_extension() {
    assert_eq!(classify("crystal.gltf"), Some(AssetKind::Mesh));
    assert_eq!(
        classify("w.wav"),
        Some(AssetKind::Sound),
        "WAV — звук (11d)"
    );
    // Сжатые форматы (37a) — тоже звук.
    assert_eq!(classify("s.ogg"), Some(AssetKind::Sound));
    assert_eq!(classify("s.mp3"), Some(AssetKind::Sound));
    assert_eq!(classify("s.flac"), Some(AssetKind::Sound));
    assert_eq!(subdir_of(AssetKind::Sound), "sounds");
    assert_eq!(classify("fade.gecv"), Some(AssetKind::Curve));
    assert_eq!(subdir_of(AssetKind::Curve), "curves");
    assert_eq!(classify("default.geim"), Some(AssetKind::InputMap));
    assert_eq!(subdir_of(AssetKind::InputMap), "input");
    assert_eq!(classify("idle.genla"), Some(AssetKind::NlaComposition));
    assert_eq!(subdir_of(AssetKind::NlaComposition), "anims");
    assert_eq!(classify("rig.geam"), Some(AssetKind::AnimMachine));
    assert_eq!(subdir_of(AssetKind::AnimMachine), "anims");
    assert_eq!(classify("intro.geseq"), Some(AssetKind::Sequence));
    assert_eq!(subdir_of(AssetKind::Sequence), "sequences");
    assert_eq!(classify("MODEL.GLB"), Some(AssetKind::Mesh));
    assert_eq!(classify("run.gean"), Some(AssetKind::AnimationClip));
    assert_eq!(
        classify("scene.blend"),
        Some(AssetKind::Mesh),
        ".blend — меш (7c)"
    );
    assert_eq!(classify("Scene.BLEND"), Some(AssetKind::Mesh));
    assert_eq!(classify("grid.png"), Some(AssetKind::Texture));
    assert_eq!(classify("demo.ges"), Some(AssetKind::Scene));
    assert_eq!(
        classify("box.gesp"),
        Some(AssetKind::Prefab),
        "префаб — свой тип (14b спавн)"
    );
    assert_eq!(
        classify("fox.gem"),
        Some(AssetKind::Mesh),
        "нативный меш — тайл без раскрытия"
    );
    assert_eq!(classify("FOX.GEM"), Some(AssetKind::Mesh));
    assert_eq!(
        classify("fox.gesk"),
        Some(AssetKind::Skeleton),
        "скелет — свой тип (16c)"
    );
    assert_eq!(
        subdir_of(AssetKind::Skeleton),
        "meshes",
        ".gesk живёт рядом с мешами"
    );
    assert_eq!(
        classify("my.wgsl"),
        Some(AssetKind::ShaderCode),
        "исходник шейдера — «Импорт как граф» (SG14b)"
    );
    assert_eq!(subdir_of(AssetKind::ShaderCode), "shader_graphs");
    assert_eq!(classify("demo.ron"), None, "формат RON выведен (14a)");
    assert_eq!(classify("box.ges.meta"), None, "sidecar реестра скрыт");
    assert_eq!(classify("crystal.bin"), None);
    assert_eq!(classify("notes.txt"), None);
    assert_eq!(classify("noext"), None);
}

/// Определение .blend по расширению (диспетчер импорта).
#[test]
fn blend_detection_by_extension() {
    assert!(is_blend(Path::new("a/x.blend")));
    assert!(is_blend(Path::new("x.BLEND")));
    assert!(!is_blend(Path::new("x.glb")));
    assert!(!is_blend(Path::new("x.gltf")));
    assert!(!is_blend(Path::new("noext")));
}

/// Подкаталог импорта по типу.
#[test]
fn subdir_matches_kind() {
    assert_eq!(subdir_of(AssetKind::Mesh), "meshes");
    assert_eq!(subdir_of(AssetKind::Texture), "textures");
    assert_eq!(subdir_of(AssetKind::Scene), "scenes");
    assert_eq!(subdir_of(AssetKind::Prefab), "prefabs");
}

/// Листинг: папки перед файлами, алфавит, служебные скрыты, пути rel.
#[test]
fn scan_dir_sorts_and_hides() {
    let t = TempDir::new("scan");
    let root = t.0.clone();
    std::fs::write(root.join("b_texture.png"), b"x").unwrap();
    std::fs::write(root.join("a_scene.ges"), b"x").unwrap();
    std::fs::write(root.join("mesh.bin"), b"x").unwrap();
    std::fs::write(root.join(".hidden.png"), b"x").unwrap();
    std::fs::create_dir_all(root.join("sub")).unwrap();

    let entries = scan_dir(&root, "");
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    // Папка первая, затем файлы по алфавиту; .bin и .hidden не видны.
    assert_eq!(names, vec!["sub", "a_scene.ges", "b_texture.png"]);
    assert_eq!(entries[0].kind, AssetKind::Folder);
    assert_eq!(entries[1].kind, AssetKind::Scene);
    assert_eq!(entries[2].rel, "b_texture.png");
}

/// Поиск по имени файла без учёта регистра.
#[test]
fn search_walks_tree() {
    let t = TempDir::new("search");
    let root = t.0.clone();
    std::fs::create_dir_all(root.join("meshes")).unwrap();
    std::fs::write(root.join("meshes/Crystal.glb"), b"x").unwrap();
    std::fs::write(root.join("grid.png"), b"x").unwrap();
    std::fs::write(root.join("other.ges"), b"x").unwrap();

    let hit = search_all(&root, "crys");
    assert_eq!(hit.len(), 1);
    assert_eq!(hit[0].rel, "meshes/Crystal.glb");
    assert_eq!(search_all(&root, "PNG").len(), 1);
    assert_eq!(search_all(&root, "нет_такого").len(), 0);
}

/// .blend скрыт из сетки: источник правится в Blender, в браузере виден
/// только его нативный экспорт .gem. classify .blend по-прежнему Mesh —
/// иначе сломались бы дроп-импорт и реимпорт по вотчеру (диспатч по
/// classify), поэтому фильтр — здесь, на отображении, а не в classify.
#[test]
fn scan_dir_hides_blend_sources() {
    let t = TempDir::new("scan_blend");
    let root = t.0.clone();
    std::fs::write(root.join("model.blend"), b"x").unwrap();
    std::fs::write(root.join("model.gem"), b"x").unwrap();
    std::fs::write(root.join("model.glb"), b"x").unwrap();

    let entries = scan_dir(&root, "");
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    // Экспорт и glb на месте; самого .blend в сетке нет.
    assert_eq!(names, vec!["model.gem", "model.glb"]);

    // Поиск и обход дерева тоже не вытаскивают скрытый источник.
    let mut walked = Vec::new();
    walk_files(&root, "", &mut walked);
    assert!(walked.iter().all(|e| !e.name.ends_with(".blend")));
    let hits = search_all(&root, "model");
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().all(|e| !e.name.ends_with(".blend")));
}

/// Родитель/последний сегмент rel-пути.
#[test]
fn rel_path_segments() {
    assert_eq!(parent_of("meshes/crystal.gltf"), "meshes");
    assert_eq!(parent_of("meshes/nested/c.glb"), "meshes/nested");
    assert_eq!(parent_of("top.ges"), "");
    assert_eq!(last_seg("meshes/crystal.gltf"), "crystal.gltf");
    assert_eq!(last_seg("top.ges"), "top.ges");
}

/// Имена мешей glTF: тестовый кристалл (бин glbin) — один меш «Crystal»;
/// нечитаемый файл даёт пустой список.
#[test]
fn mesh_names_of_gltf() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf();
    let crystal = repo.join(ROOT).join("meshes/crystal.gltf");
    if crystal.exists() {
        assert_eq!(read_mesh_names(&crystal), vec!["Crystal"]);
    }
    assert!(read_mesh_names(&repo.join("нет_такого_файла.gltf")).is_empty());
}

/// Даунсемпл: малые изображения не трогаются, большие вписываются в
/// квадрат с сохранением пропорций; значения сэмплов предсказуемы.
#[test]
fn downsample_fits_and_preserves_aspect() {
    let (bytes, w, h) = downsample_rgba(&[10u8; 16], 2, 2, 128);
    assert_eq!((w, h, bytes.len()), (2, 2, 16)); // малое — как было

    // 512×256 → вписывается в 128: 128×64.
    let src = vec![200u8; 512 * 256 * 4];
    let (bytes, w, h) = downsample_rgba(&src, 512, 256, 128);
    assert_eq!((w, h), (128, 64));
    assert_eq!(bytes.len(), 128 * 64 * 4);
    assert!(bytes.iter().all(|&b| b == 200));

    // Портретная ориентация: 256×512 → 64×128.
    let src = vec![7u8; 256 * 512 * 4];
    assert_eq!(
        downsample_rgba(&src, 256, 512, 128),
        (vec![7u8; 64 * 128 * 4], 64, 128)
    );

    // Значения: 4×4 → 2×2 (scale 0.5) сэмплит пиксели (1|3, 1|3).
    // Красим квадранты 2×2: R, G / B, W — сэмплы попадают в центр.
    let mut px = vec![0u8; 4 * 4 * 4];
    let put = |px: &mut [u8], x: usize, y: usize, c: [u8; 4]| {
        px[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4].copy_from_slice(&c);
    };
    let fill = |px: &mut [u8], qx: usize, qy: usize, c: [u8; 4]| {
        for y in qy * 2..qy * 2 + 2 {
            for x in qx * 2..qx * 2 + 2 {
                put(px, x, y, c);
            }
        }
    };
    fill(&mut px, 0, 0, [255, 0, 0, 255]);
    fill(&mut px, 1, 0, [0, 255, 0, 255]);
    fill(&mut px, 0, 1, [0, 0, 255, 255]);
    fill(&mut px, 1, 1, [255, 255, 255, 255]);
    let (bytes, w, h) = downsample_rgba(&px, 4, 4, 2);
    assert_eq!((w, h), (2, 2));
    assert_eq!(&bytes[0..4], &[255, 0, 0, 255]);
    assert_eq!(&bytes[4..8], &[0, 255, 0, 255]);
    assert_eq!(&bytes[8..12], &[0, 0, 255, 255]);
    assert_eq!(&bytes[12..16], &[255, 255, 255, 255]);
}

/// unique_dest не затирает: вторая копия получает суффикс _1.
#[test]
fn unique_dest_avoids_clobber() {
    let t = TempDir::new("dest");
    let dir = t.0.clone();
    assert_eq!(unique_dest(&dir, "a.png").unwrap(), dir.join("a.png"));
    std::fs::write(dir.join("a.png"), b"x").unwrap();
    assert_eq!(unique_dest(&dir, "a.png").unwrap(), dir.join("a_1.png"));
    std::fs::write(dir.join("a_1.png"), b"x").unwrap();
    assert_eq!(unique_dest(&dir, "a.png").unwrap(), dir.join("a_2.png"));
    assert_eq!(unique_dest(&dir, "b.ges").unwrap(), dir.join("b.ges"));
}

/// Фильтр типов (этап 15e): default пропускает всё, выключение типа
/// режет только его; сериализация имён туда-обратно.
#[test]
fn kind_filters_round_trip() {
    let mut f = KindFilters::default();
    assert!(!f.any_off());
    assert!(f.allows(AssetKind::Mesh) && f.allows(AssetKind::Sound));
    f.mesh = false;
    assert!(f.any_off());
    assert!(!f.allows(AssetKind::Mesh));
    assert!(f.allows(AssetKind::Folder), "папки не фильтруются");

    let names = f.enabled_names();
    assert!(!names.contains(&"Mesh".to_string()));
    let mut restored = KindFilters::default();
    restored.set_from_names(&names);
    assert_eq!(
        restored.mesh, f.mesh,
        "выключенный тип восстановлен выключенным"
    );
    assert!(restored.texture && !restored.mesh);
    // Пустой список = все типы.
    let mut all = KindFilters::default();
    all.mesh = false;
    all.set_from_names(&[]);
    assert!(all.mesh, "пустой список имён включает всё");
}

/// Маска каналов (этап 15e): один канал — grayscale, выключенный RGB —
/// ноль, выключенная альфа — 255, всё выключено — тёмная заглушка.
#[test]
fn channel_mask_semantics() {
    let px = [10u8, 200, 30, 128];
    // Только R: серый из R, непрозрачно.
    assert_eq!(
        apply_channel_mask(&px, [true, false, false, false]),
        vec![10, 10, 10, 255]
    );
    // Только A: серый из альфы.
    assert_eq!(
        apply_channel_mask(&px, [false, false, false, true]),
        vec![128, 128, 128, 255]
    );
    // R+B, альфа выключена: каналы G=0, альфа 255.
    assert_eq!(
        apply_channel_mask(&px, [true, false, true, false]),
        vec![10, 0, 30, 255]
    );
    // Всё выключено: заглушка.
    assert_eq!(apply_channel_mask(&px, [false; 4]), vec![40, 40, 40, 255]);
    // Всё включено: без изменений.
    assert_eq!(apply_channel_mask(&px, [true; 4]), vec![10, 200, 30, 128]);
}

/// rel из ключа выделения: file-ключи и голые пути — да, процедурные
/// и папки — нет.
#[test]
fn rel_from_key_rules() {
    assert_eq!(
        rel_from_key("file:meshes/x.glb#Body"),
        Some("meshes/x.glb".into())
    );
    assert_eq!(rel_from_key("meshes/x.glb"), Some("meshes/x.glb".into()));
    assert_eq!(
        rel_from_key("textures/grid.png"),
        Some("textures/grid.png".into())
    );
    assert_eq!(rel_from_key("cube"), None, "процедурный меш");
    assert_eq!(rel_from_key("meshes"), None, "папка без расширения");
}

/// Возраст и размер — человекочитаемые строки без паники.
#[test]
fn human_strings() {
    assert_eq!(age_string(0).contains("дн"), true, "давно — дни");
    assert_eq!(size_string(500), "500 Б");
    assert_eq!(size_string(2048), "2.0 КБ");
    assert_eq!(size_string(3 * 1024 * 1024), "3.0 МБ");
}

/// Дата из секунд эпохи (UTC-часть конверсии, без зоны).
#[test]
fn civil_parts_known_moments() {
    assert_eq!(civil_parts(0), (1970, 1, 1, 0, 0), "начало эпохи");
    assert_eq!(civil_parts(1_700_000_000), (2023, 11, 14, 22, 13));
    assert_eq!(civil_parts(951_782_400), (2000, 2, 29, 0, 0), "високос");
    assert_eq!(
        civil_parts(86_399),
        (1970, 1, 1, 23, 59),
        "конец первых суток"
    );
}

/// Режимы отображения: ключ стабилен, неизвестный ключ — обычные значки.
#[test]
fn view_mode_keys_round_trip() {
    for m in ViewMode::ALL {
        assert_eq!(ViewMode::from_key(m.key()), m, "{}", m.key());
    }
    assert_eq!(ViewMode::from_key(""), ViewMode::Icons, "пустой ключ");
    assert_eq!(ViewMode::from_key("мусор"), ViewMode::Icons);
}

/// Конвенция имён текстур библиотеки (import_one использует
/// «assets/<путь>» — как ссылки в сценах .ges).
#[test]
fn texture_library_naming_convention() {
    let mut lib = graphon_render::textures::TextureLibrary::with_white_layer();
    let white = [255u8; 2 * 2 * 4];
    let layer = lib.push("assets/textures/test_grid.png".into(), &white, 2, 2);
    assert_eq!(layer, 2, "слои 0-1 — зарезервированные (белый и missing)");
    assert_eq!(lib.id_of("assets/textures/test_grid.png"), Some(layer));
    assert_eq!(lib.name_of(layer), "assets/textures/test_grid.png");
}

// ─── Перенос и переименование (DB1/DB2) ───────────────────────────

/// Файл-заглушка с родительскими папками.
fn touch(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"data").unwrap();
}

/// Перенос файла: файл и sidecar .meta переезжают, uid сохраняется.
#[test]
fn fs_move_moves_file_and_meta() {
    let t = TempDir::new("mv_file");
    let root = t.0.clone();
    let src = root.join("meshes/a.glb");
    touch(&src);
    let uid = crate::asset_ids::ensure_uid(&src, crate::asset_ids::MetaKind::Mesh).unwrap();
    let new_rel = fs_move(&root, "meshes/a.glb", "textures").unwrap();
    assert_eq!(new_rel, "textures/a.glb");
    assert!(root.join("textures/a.glb").is_file());
    assert!(!src.exists(), "старый файл ушёл");
    assert!(
        !crate::asset_ids::meta_path_of(&src).exists(),
        "старый .meta ушёл"
    );
    assert_eq!(
        crate::asset_ids::read_meta(&root.join("textures/a.glb"))
            .unwrap()
            .uid,
        uid,
        "uid пережил перенос"
    );
}

/// Перенос поверх существующего — ошибка, никто не пострадал.
#[test]
fn fs_move_rejects_collision() {
    let t = TempDir::new("mv_clash");
    let root = t.0.clone();
    touch(&root.join("meshes/a.glb"));
    touch(&root.join("textures/a.glb"));
    let err = fs_move(&root, "meshes/a.glb", "textures").unwrap_err();
    assert!(err.contains("уже существует"));
    assert!(root.join("meshes/a.glb").is_file(), "исходник на месте");
    assert!(root.join("textures/a.glb").is_file(), "цель не тронута");
}

/// Перенос в свою же папку — no-op.
#[test]
fn fs_move_same_dir_is_noop() {
    let t = TempDir::new("mv_noop");
    let root = t.0.clone();
    touch(&root.join("meshes/a.glb"));
    assert_eq!(
        fs_move(&root, "meshes/a.glb", "meshes").unwrap(),
        "meshes/a.glb"
    );
    assert!(root.join("meshes/a.glb").is_file());
}

/// Переименование файла в той же папке, .meta следует за файлом;
/// плохие имена отвергаются.
#[test]
fn fs_rename_file_keeps_meta() {
    let t = TempDir::new("ren_file");
    let root = t.0.clone();
    let src = root.join("meshes/a.glb");
    touch(&src);
    let uid = crate::asset_ids::ensure_uid(&src, crate::asset_ids::MetaKind::Mesh).unwrap();
    assert_eq!(
        fs_rename(&root, "meshes/a.glb", "b.glb").unwrap(),
        "meshes/b.glb"
    );
    assert!(root.join("meshes/b.glb").is_file());
    assert_eq!(
        crate::asset_ids::read_meta(&root.join("meshes/b.glb"))
            .unwrap()
            .uid,
        uid
    );
    assert!(!crate::asset_ids::meta_path_of(&src).exists());
    assert!(
        fs_rename(&root, "meshes/b.glb", "sub/b.glb").is_err(),
        "слэш в имени"
    );
    assert!(
        fs_rename(&root, "meshes/b.glb", ".meta").is_err(),
        "скрытое имя"
    );
    assert!(fs_rename(&root, "meshes/b.glb", "").is_err(), "пустое имя");
}

/// Переименование папки: дети (и их .meta) уезжают вместе с каталогом.
#[test]
fn fs_rename_dir_moves_children() {
    let t = TempDir::new("ren_dir");
    let root = t.0.clone();
    let child = root.join("pack/x.glb");
    touch(&child);
    crate::asset_ids::ensure_uid(&child, crate::asset_ids::MetaKind::Mesh);
    touch(&root.join("pack/sub/y.png"));
    assert_eq!(fs_rename_dir(&root, "pack", "bag").unwrap(), "bag");
    assert!(root.join("bag/x.glb").is_file());
    assert!(root.join("bag/sub/y.png").is_file());
    assert!(
        crate::asset_ids::meta_path_of(&root.join("bag/x.glb")).is_file(),
        ".meta уехал вместе с папкой"
    );
    assert!(!root.join("pack").exists());
    // Занятое имя и плохое имя — ошибки.
    touch(&root.join("bag2/f.txt"));
    assert!(fs_rename_dir(&root, "bag", "bag2").is_err());
    assert!(fs_rename_dir(&root, "bag", "..").is_err());
}

/// Свежий runtime-GLB конверсии .blend переезжает вместе с source
/// (иначе .blend конвертировался бы заново).
#[test]
fn fs_move_relocates_fresh_runtime_glb() {
    let t = TempDir::new("mv_runtime");
    let root = t.0.clone();
    let src = root.join("meshes/x.blend");
    touch(&src);
    let rec = crate::asset_ids::refresh_meta(&src, crate::asset_ids::MetaKind::Mesh)
        .unwrap()
        .record;
    crate::asset_ids::set_runtime_hash(&src, rec.hash.unwrap());
    // Путь runtime-кэша (blend.rs): <папка>/.runtimes/<2hex uid>/<uid>.glb.
    let rt_dir = src
        .parent()
        .unwrap()
        .join(".runtimes")
        .join(format!("{:02x}", (rec.uid >> 56) as u8));
    std::fs::create_dir_all(&rt_dir).unwrap();
    let rt = rt_dir.join(format!("{:016x}.glb", rec.uid));
    std::fs::write(&rt, b"glb").unwrap();
    assert_eq!(
        crate::blend::fresh_runtime_glb(&src).map(|p| p == rt),
        Some(true),
        "runtime свежий до переноса"
    );
    let new_src = root.join(fs_move(&root, "meshes/x.blend", "packs").unwrap());
    let new_rt = crate::blend::fresh_runtime_glb(&new_src).expect("runtime свеж и на новом месте");
    assert!(new_rt.starts_with(new_src.parent().unwrap().join(".runtimes")));
    assert_eq!(
        new_rt.file_name(),
        rt.file_name(),
        "тот же файл кэша, в .runtimes новой папки"
    );
}

/// «Новая папка»: свободное имя с суффиксом, вложенность.
#[test]
fn new_folder_picks_free_name() {
    let t = TempDir::new("new_dir");
    let root = t.0.clone();
    assert_eq!(new_folder_at(&root, "").unwrap(), "Новая папка");
    assert!(root.join("Новая папка").is_dir());
    assert_eq!(new_folder_at(&root, "").unwrap(), "Новая папка (2)");
    assert_eq!(
        new_folder_at(&root, "Новая папка").unwrap(),
        "Новая папка/Новая папка"
    );
}

/// Копия импорта в указанную папку (дроп из проводника): файл + .meta,
/// коллизия → уникальный суффикс, нераспознанный тип — None.
#[test]
fn import_copy_into_given_folder() {
    let t = TempDir::new("imp_copy");
    let root = t.0.clone();
    let src = t.0.join("good.png");
    std::fs::write(&src, b"png").unwrap();
    let (dest, rel, kind) = import_copy(&root, &src, Some("custom")).unwrap();
    assert_eq!(rel, "custom/good.png");
    assert_eq!(kind, AssetKind::Texture);
    assert!(dest.is_file());
    assert!(crate::asset_ids::read_meta(&dest).is_some(), ".meta создан");
    let (_, rel2, _) = import_copy(&root, &src, Some("custom")).unwrap();
    assert_eq!(rel2, "custom/good_1.png", "коллизия — суффикс");
    let txt = t.0.join("note.txt");
    std::fs::write(&txt, b"x").unwrap();
    assert!(
        import_copy(&root, &txt, Some("custom")).is_none(),
        "тип не распознан"
    );
}

#[cfg(test)]
pub(crate) mod sg22i_material_files {
    use super::super::*;

    /// Сериализация cwd-тестов: with_cwd меняет каталог ПРОЦЕССА — без
    /// замка параллельные тесты (в т.ч. GUI с World::new) ловят чужой cwd.
    pub(crate) static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct Cwd(PathBuf);
    impl Drop for Cwd {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }

    pub(in crate::content_browser) fn with_folder_tree_fixture(run: impl FnOnce()) {
        let temp = super::TempDir::new("folder_tree_controls");
        for rel in ["scenes", "behaviors/ai_demo", "curves", "fonts", "input"] {
            std::fs::create_dir_all(temp.0.join("assets").join(rel)).unwrap();
        }
        with_cwd(&temp.0, run);
    }

    fn with_cwd<T>(root: &Path, f: impl FnOnce() -> T) -> T {
        // Замок (заявлен выше): параллельные cwd-тесты ловили бы чужой
        // cwd; отравление не каскадим — упавший тест не ломает соседей.
        // Вложенных with_cwd нет: каждый тест входит один раз, внешние
        // _serial на этот замок не берутся (нереентерабельно).
        let _lock = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(root).unwrap();
        let _guard = Cwd(prev);
        f()
    }

    /// SG22i (Unity-семантика): дублирование материала делит шейдер —
    /// копия .gmat ссылается на тот же .gsg, копия графа не создаётся;
    /// независимы имя и значения PBR.
    #[test]
    fn sg22i_duplicate_material_shares_graph() {
        let root = std::env::temp_dir().join(format!("ge_sg22i_dup_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // ROOT браузера — «assets» от cwd: макет <temp>/assets/…
        std::fs::create_dir_all(root.join("assets/shader_graphs")).unwrap();
        let gsg_rel = "shader_graphs/rust.gsg";
        let gmat_rel = "shader_graphs/rust.gmat";
        let g = graphon_render::ShaderGraph::new_surface("rust");
        std::fs::write(
            root.join("assets").join(gsg_rel),
            g.to_gsg_string().unwrap(),
        )
        .unwrap();
        let mut mat = crate::graphon_material::GraphonMaterial::new("rust");
        mat.shader = Some(crate::scene::GesRef {
            uid: 0,
            path: gsg_rel.into(),
        });
        mat.roughness = 0.4;
        std::fs::write(
            root.join("assets").join(gmat_rel),
            mat.to_gmat_string().unwrap(),
        )
        .unwrap();

        with_cwd(&root, || {
            let mut world = crate::world::World::new();
            let mut session = crate::editor::test_session();
            world.load_shader_graph(gsg_rel).unwrap();
            world.load_material_asset(gmat_rel).unwrap();

            let new_rel = duplicate_material(&mut world, &mut session, gmat_rel);
            assert_eq!(new_rel, "shader_graphs/rust_copy.gmat");
            // Копии графа НЕТ: шейдер общий (Unity).
            assert!(!PathBuf::from(ROOT)
                .join("shader_graphs/rust_copy.gsg")
                .exists());
            // Копия .gmat: тот же шейдер, имя «… копия», PBR перенесён.
            let text = std::fs::read_to_string(PathBuf::from(ROOT).join(&new_rel)).unwrap();
            let copy = crate::graphon_material::GraphonMaterial::from_gmat_str(&text).unwrap();
            assert_eq!(copy.shader.as_ref().unwrap().path, gsg_rel);
            assert!(copy.name.contains("копия"));
            assert!((copy.roughness - 0.4).abs() < 1e-5);
            // Копия в мире резолвится на uid того же графа.
            let new_uid = world
                .material_asset_uid_of(&new_rel)
                .expect("копия .gmat в мире");
            let resolved = world.resolve_material_asset(new_uid).expect("резолв копии");
            assert_eq!(
                resolved.shader,
                world.shader_uid_of(gsg_rel).unwrap(),
                "копия и оригинал делят граф"
            );
            // Оригинал не тронут: шейдер по-прежнему rust.gsg.
            let orig_text = std::fs::read_to_string(PathBuf::from(ROOT).join(gmat_rel)).unwrap();
            let orig = crate::graphon_material::GraphonMaterial::from_gmat_str(&orig_text).unwrap();
            assert_eq!(orig.shader.as_ref().unwrap().path, gsg_rel);
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// «Создать материал» (Unity Create > Material): одиночный .gmat со
    /// встроенным PBR (shader = None) — .gsg не создаётся; повтор —
    /// суффикс _1, без перезаписи.
    #[test]
    fn sg22i_create_default_material_in_folder() {
        let root = std::env::temp_dir().join(format!("ge_sg22i_defmat_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets/materials")).unwrap();

        with_cwd(&root, || {
            let mut world = crate::world::World::new();
            let mut session = crate::editor::test_session();
            new_material_asset_default(&mut world, &mut session, "materials");
            let gmat = PathBuf::from(ROOT).join("materials/Новый материал.gmat");
            assert!(gmat.exists(), "нет .gmat");
            assert!(
                !PathBuf::from(ROOT)
                    .join("materials/Новый материал.gsg")
                    .exists(),
                "материал больше не тащит за собой граф"
            );
            let text = std::fs::read_to_string(&gmat).unwrap();
            let mat = crate::graphon_material::GraphonMaterial::from_gmat_str(&text).unwrap();
            assert!(mat.shader.is_none(), "дефолт — встроенный PBR");
            assert!(world
                .material_asset_uid_of("materials/Новый материал.gmat")
                .is_some());
            // Второй вызов — имя _1, без перезаписи.
            new_material_asset_default(&mut world, &mut session, "materials");
            assert!(PathBuf::from(ROOT)
                .join("materials/Новый материал_1.gmat")
                .exists());
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// «Создать шейдер-граф» (Unity Create > Shader Graph): только .gsg,
    /// .gmat не создаётся; повтор Surface — « (2)», без перезаписи.
    #[test]
    fn sg22i_create_shader_graph_in_folder() {
        let root = std::env::temp_dir().join(format!("ge_sg22i_defgsg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets/materials")).unwrap();

        with_cwd(&root, || {
            let mut world = crate::world::World::new();
            let mut session = crate::editor::test_session();
            new_shader_graph_asset(
                &mut world,
                &mut session,
                "materials",
                MaterialPreset::Surface,
            );
            let gsg = PathBuf::from(ROOT).join("materials/Новый шейдер-граф.gsg");
            assert!(gsg.exists(), "нет .gsg");
            assert!(
                !PathBuf::from(ROOT)
                    .join("materials/Новый шейдер-граф.gmat")
                    .exists(),
                "граф не тащит за собой материал"
            );
            assert!(
                world
                    .shader_uid_of("materials/Новый шейдер-граф.gsg")
                    .is_some(),
                "граф прогружен в мир"
            );
            // Второй вызов — имя (2), без перезаписи.
            new_shader_graph_asset(
                &mut world,
                &mut session,
                "materials",
                MaterialPreset::Surface,
            );
            assert!(PathBuf::from(ROOT)
                .join("materials/Новый шейдер-граф (2).gsg")
                .exists());
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// «Создать шейдер-функцию» (SG19b, Unity Create > Sub Graph): .gsf
    /// с kind: function, грузится как функция мира; повтор — « (2)».
    #[test]
    fn sg22i_create_shader_function_in_folder() {
        let root = std::env::temp_dir().join(format!("ge_sg22i_deffn_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets/shader_graphs")).unwrap();

        with_cwd(&root, || {
            let mut world = crate::world::World::new();
            let mut session = crate::editor::test_session();
            new_shader_graph_asset(
                &mut world,
                &mut session,
                "shader_graphs",
                MaterialPreset::Function,
            );
            let gsf = PathBuf::from(ROOT).join("shader_graphs/Новая шейдер-функция.gsf");
            assert!(gsf.exists(), "нет .gsf");
            let text = std::fs::read_to_string(&gsf).unwrap();
            let g = graphon_render::ShaderGraph::from_gsg_str(&text).unwrap();
            assert_eq!(g.kind, graphon_render::shader_graph::SgKind::Function);
            assert!(g.to_gsg_string().is_ok());
            assert!(
                world.shader_function_uid_of("shader_graphs/Новая шейдер-функция.gsf") != 0,
                "функция прогружена в мир"
            );
            // Повтор — имя (2), без перезаписи.
            new_shader_graph_asset(
                &mut world,
                &mut session,
                "shader_graphs",
                MaterialPreset::Function,
            );
            assert!(PathBuf::from(ROOT)
                .join("shader_graphs/Новая шейдер-функция (2).gsf")
                .exists());
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Дроп .gsg на объект (Unity-семантика): создаёт материал-ассет с
    /// этим шейдером рядом с графом и назначает его объекту.
    #[test]
    fn sg_drop_shader_graph_creates_material_asset() {
        let root = std::env::temp_dir().join(format!("ge_sg_drop_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets/shader_graphs")).unwrap();
        let gsg_rel = "shader_graphs/rust.gsg";
        std::fs::write(
            root.join("assets").join(gsg_rel),
            graphon_render::ShaderGraph::new_surface("rust")
                .to_gsg_string()
                .unwrap(),
        )
        .unwrap();

        with_cwd(&root, || {
            let mut world = crate::world::World::new();
            let mut session = crate::editor::test_session();
            world.load_shader_graph(gsg_rel).unwrap();
            session.spawn_mesh_at(&mut world, (100.0, 100.0), (200, 200), "cube");
            session.selected = Some(world.instances.len() - 1);
            session.selected_surface = None;
            session.browser.panel_top = Some(600.0);

            let ctx = egui::Context::default();
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::DragAndDrop::set_payload(
                        ui.ctx(),
                        DragAsset {
                            key: gsg_rel.to_string(),
                            label: "rust".into(),
                            kind: AssetKind::ShaderGraph,
                            rel: gsg_rel.into(),
                        },
                    );
                    asset_ops::drop_payload(
                        ui,
                        &mut world,
                        &mut session,
                        Some(egui::pos2(300.0, 300.0)),
                    );
                });
            })
            .textures_delta
            .clear();

            // Материал создан рядом с графом и назначен инстансу.
            assert!(
                PathBuf::from(ROOT).join("shader_graphs/rust.gmat").exists(),
                ".gmat создан дропом"
            );
            let uid = world
                .material_asset_uid_of("shader_graphs/rust.gmat")
                .expect("материал в мире");
            let inst = world.instances.last().unwrap();
            assert_eq!(
                inst.instance.material_asset, uid,
                "материал назначен объекту"
            );
            assert!(
                inst.instance.surface_mats.is_empty(),
                "объектный слот: surface_mats сняты"
            );
            // Шейдер материала — дропнутый граф.
            let resolved = world.resolve_material_asset(uid).expect("резолв");
            assert_eq!(
                resolved.shader,
                world.shader_uid_of(gsg_rel).unwrap(),
                "материал ссылается на дропнутый граф"
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Rename .gsg переписывает прямые слоты шейдера в .ges (путь-строка
    /// без uid): без ретаргета следующая загрузка сцены давала бы
    /// MISSING_SHADER_UID и розовый PBR-фолбэк. Оба слота — объектный и
    /// поверхностный. Мир не трогаем: живые инстансы держат uid.
    #[test]
    fn ges_shader_slots_retargeted_on_shader_rename() {
        use std::path::Path;
        let sandbox =
            std::env::temp_dir().join(format!("graphon_ges_retarget_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sandbox);
        std::fs::create_dir_all(sandbox.join("assets/shader_graphs")).unwrap();
        std::fs::create_dir_all(sandbox.join("assets/scenes")).unwrap();
        with_cwd(&sandbox, || {
            let g = graphon_render::ShaderGraph::new_surface("граф");
            let gsg_rel = "shader_graphs/gr.gsg";
            std::fs::write(format!("assets/{gsg_rel}"), g.to_gsg_string().unwrap()).unwrap();
            // Сцена с двумя объектами: объектный слот шейдера и слот
            // поверхности (41b).
            let scene = crate::scene::SceneData::from_ges_str(
                concat!(
                    "scene: { version: 1, name: 'ретаргет' }\n",
                    "settings:\n",
                    "  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }\n",
                    "  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }\n",
                    "  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }\n",
                    "nodes:\n",
                    "  - id: 1\n",
                    "    name: А\n",
                    "    mesh:\n",
                    "      source: { path: procedural:cube }\n",
                    "      material:\n",
                    "        shader: { uid: 0, path: shader_graphs/gr.gsg }\n",
                    "  - id: 2\n",
                    "    name: Б\n",
                    "    mesh:\n",
                    "      source: { path: procedural:cube }\n",
                    "      surfaces:\n",
                    "        - index: 0\n",
                    "          name: корпус\n",
                    "          material:\n",
                    "            shader: { uid: 0, path: shader_graphs/gr.gsg }\n",
                ),
                &crate::asset_ids::AssetRegistry::empty(),
            )
            .expect("сцена разбирается");
            let ges_rel = "scenes/s.ges";
            std::fs::write(
                format!("assets/{ges_rel}"),
                scene.to_ges_string(None).unwrap(),
            )
            .unwrap();
            let mut world = crate::world::World::new();
            world.load_shader_graph(gsg_rel).expect("граф грузится");

            // Rename на диске + ретаргет (индекс строится лениво внутри).
            std::fs::rename(
                format!("assets/{gsg_rel}"),
                format!("assets/shader_graphs/mv.gsg"),
            )
            .unwrap();
            let mut session = crate::editor::test_session();
            session.refs_dirty = true;
            crate::content_browser::retarget_instance_parents_in(
                Path::new("assets"),
                &mut world,
                &mut session,
                gsg_rel,
                "shader_graphs/mv.gsg",
                false,
            );

            // Оба слота сцены переписаны; чужие пути не тронуты.
            let text = std::fs::read_to_string(format!("assets/{ges_rel}")).unwrap();
            assert!(
                text.contains("shader_graphs/mv.gsg"),
                "слоты шейдера переписаны: {text}"
            );
            assert!(
                !text.contains("shader_graphs/gr.gsg"),
                "протухшего пути не осталось: {text}"
            );
            // Сцена с новым путем перечитывается без MISSING_SHADER_UID:
            // шейдер резолвится в прежний uid (по .meta, переехавшему с
            // файлом — контракт rename в браузере).
            std::fs::rename(
                format!("assets/{gsg_rel}.meta"),
                format!("assets/shader_graphs/mv.gsg.meta"),
            )
            .unwrap();
            world.rescan_assets();
            let scene_rel = crate::scene::SceneData::from_ges_str(
                &std::fs::read_to_string(format!("assets/{ges_rel}")).unwrap(),
                &crate::asset_ids::AssetRegistry::empty(),
            )
            .expect("сцена с новым путем разбирается");
            assert_eq!(
                scene_rel.objects[0].material.shader.as_deref(),
                Some("assets/shader_graphs/mv.gsg"),
                "объектный слот — новый путь (asset_key с префиксом)"
            );
            assert_eq!(
                scene_rel.objects[1].surfaces[0].material.shader.as_deref(),
                Some("assets/shader_graphs/mv.gsg"),
                "поверхностный слот — новый путь"
            );
        });
    }

    /// Пропагейт оверрайда в корневой .gsg: значение становится дефолтом
    /// параметра графа — в файле и в мире (дефолт общий для всех материалов).
    #[test]
    fn propagate_up_to_graph_changes_default() {
        let sandbox = std::env::temp_dir().join(format!("graphon_gsg_prop_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sandbox);
        std::fs::create_dir_all(sandbox.join("assets/shader_graphs")).unwrap();
        with_cwd(&sandbox, || {
            use graphon_render::shader_graph::SgParamValue;
            let mut g = graphon_render::ShaderGraph::new_surface("корень");
            g.params.push(graphon_render::shader_graph::SgParam {
                name: "tint".into(),
                default: SgParamValue::Scalar(0.5),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,
                count: None,
                array_defaults: Vec::new(),
            });
            let root_rel = "shader_graphs/root.gsg";
            std::fs::write(format!("assets/{root_rel}"), g.to_gsg_string().unwrap()).unwrap();
            let mut world = crate::world::World::new();
            let root_uid = world.load_shader_graph(root_rel).unwrap();

            let mut session = crate::editor::test_session();
            crate::shader_graph_panel::propagate_param_up(
                &mut world,
                &mut session,
                None,
                root_rel,
                "tint",
                SgParamValue::Scalar(0.9),
            )
            .expect("пропагейт в .gsg");

            // Дефолт параметра в ФАЙЛЕ графа = перенесённое значение.
            let text = std::fs::read_to_string(format!("assets/{root_rel}")).unwrap();
            assert!(text.contains("0.9"), "дефолт в .gsg не записан: {text}");
            // Мир: граф перечитан с новым дефолтом.
            let rg = world.shader_graphs.get(&root_uid).expect("граф в мире");
            assert_eq!(rg.params[0].default, SgParamValue::Scalar(0.9));
        });
    }
}

/// Превью файлового меша, отсутствующего в библиотеке сцены (стартовая
/// сцена процедурная): тайл догружает ассет через ensure_file_mesh и шлёт
/// запрос рендер-потоку. Регрессия: ключ уходил в pending_previews до
/// проверки id_of, и превью чужих мешей не появлялось никогда.
#[test]
fn mesh_tile_lazy_loads_asset_for_preview() {
    let meshes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes");
    sg22i_material_files::with_folder_tree_fixture(|| {
        // Use the real listing -> submesh discovery -> visible tile path, rather
        // than injecting unhydrated entries directly into the painter.
        std::fs::create_dir_all("assets/meshes").unwrap();
        for name in ["crystal.gltf", "crystal.bin"] {
            std::fs::copy(meshes.join(name), Path::new("assets/meshes").join(name)).unwrap();
        }
        let previews = PreviewStore::default();
        let mut session = crate::editor::test_session();
        session.browser.open = true;
        session.browser.docked = true;
        session.browser.params_open = false;
        session.browser.dock_height = Some(480.0);
        session.browser.view = ViewMode::LargeIcons;
        session.browser.set_search_str("meshes/crystal.gltf".into());
        let mut world = World::new();
        let key = "file:meshes/crystal.gltf#Crystal";
        assert!(world.meshes.id_of(key).is_none());
        let ctx = egui::Context::default();
        let run = |world: &mut World, session: &mut EditorSession| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 900.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                let dock = browser_docked_ui(ui, world, session, &previews);
                browser_float_ui(ui, world, session, &previews, dock);
            });
            out.textures_delta.clear();
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while world.meshes.id_of(key).is_none() && std::time::Instant::now() < deadline {
            run(&mut world, &mut session);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            world.meshes.id_of(key).is_some(),
            "visible file mesh loaded for preview"
        );
        let count = |s: &EditorSession| {
            s.browser
                .preview_requests
                .iter()
                .filter(|(_, requested)| requested == key)
                .count()
        };
        let before = count(&session);
        assert!(before > 0, "renderer received a preview request");
        run(&mut world, &mut session);
        assert_eq!(
            count(&session),
            before + 1,
            "retry once while preview is absent"
        );
    });
}

#[test]
fn navigation_clears_previous_folder_selection() {
    let t = TempDir::new("navigation_selection_fixture");
    std::fs::create_dir_all(t.0.join("old")).unwrap();
    std::fs::create_dir_all(t.0.join("new")).unwrap();
    let mut browser = Browser::default();
    assert!(browser.navigate_in(&t.0, "old"));
    browser.select_single("old/a.png");
    browser.selected_extra.push("old/b.png".to_string());
    assert!(browser.navigate_in(&t.0, "new"));
    assert!(browser.selected.is_none());
    assert!(browser.selected_extra.is_empty());
}

#[test]
fn deleting_folder_and_child_has_one_target() {
    let t = TempDir::new("delete_nested_selection");
    std::fs::create_dir_all(t.0.join("pack/sub")).unwrap();
    std::fs::write(t.0.join("pack/sub/a.png"), b"a").unwrap();
    let mut browser = Browser::default();
    browser.selected = Some("pack/sub/a.png".into());
    browser.selected_extra = vec!["pack".into(), "pack/sub".into()];
    assert_eq!(delete_targets(&browser, &t.0), vec![("pack".into(), true)]);
}

#[test]
fn tree_selection_ranges_use_visible_folders_and_mixed_assets() {
    let t = TempDir::new("navigation_tree_fixture");
    for folder in ["a", "b/hidden", "c"] {
        std::fs::create_dir_all(t.0.join(folder)).unwrap();
    }
    let mut browser = Browser::default();
    browser.tree_dirs = vec!["a".into(), "b".into(), "b/hidden".into(), "c".into()];
    browser.rebuild_tree_order();
    browser.tree_click_in(&t.0, "a", false, false);
    browser.rebuild_tree_order();
    browser.tree_click_in(&t.0, "c", false, true);
    assert_eq!(browser.cwd_rel(), "a");
    assert_eq!(browser.selected_source_rels(), vec!["a", "b", "c"]);
    assert!(!browser
        .selected_source_rels()
        .contains(&"b/hidden".to_string()));
    browser.click_select("a/tex.png", true, false);
    let drag = DragAsset {
        key: "b".into(),
        label: "b".into(),
        kind: AssetKind::Folder,
        rel: "b".into(),
    };
    let rels = browser.file_drag_rels(&drag);
    assert!(
        rels.contains(&"a".to_string())
            && rels.contains(&"b".to_string())
            && rels.contains(&"a/tex.png".to_string())
    );
    browser.asset_clipboard = Some(AssetClipboard {
        rels: vec!["b/child".into(), "b-other/x.png".into()],
        cut: false,
    });
    browser.remap_clipboard(&[("b".into(), "dst/b".into())]);
    assert_eq!(
        browser.asset_clipboard.as_ref().unwrap().rels,
        ["dst/b/child", "b-other/x.png"]
    );
    browser.purge_deleted(&[("dst/b".into(), true)]);
    assert_eq!(
        browser.asset_clipboard.as_ref().unwrap().rels,
        ["b-other/x.png"]
    );
    browser.purge_deleted(&[("b-other/x.png".into(), false)]);
    assert!(browser.asset_clipboard.is_none());
}

#[test]
fn asset_shortcuts_require_browser_ownership_and_leave_text_input_alone() {
    use crate::editor_hotkeys::Chord;
    use winit::keyboard::KeyCode;
    let ctx = egui::Context::default();
    let mut session = crate::editor::test_session();
    session.visible = true;
    session.browser.open = true;
    let chords = [
        Chord::key(KeyCode::KeyC, true, false, false),
        Chord::key(KeyCode::KeyX, true, false, false),
        Chord::key(KeyCode::KeyV, true, false, false),
        Chord::key(KeyCode::F2, false, false, false),
        Chord::key(KeyCode::Delete, false, false, false),
        Chord::key(KeyCode::ArrowLeft, false, false, true),
        Chord::key(KeyCode::ArrowRight, false, false, true),
        Chord::key(KeyCode::ArrowUp, false, false, true),
    ];
    for chord in chords {
        assert!(!queue_browser_shortcut(&mut session, &ctx, chord));
    }
    session.browser.keyboard_focus = true;
    for chord in chords {
        assert!(queue_browser_shortcut(&mut session, &ctx, chord));
    }
    assert_eq!(
        session.browser.shortcuts,
        [
            BrowserShortcut::Copy,
            BrowserShortcut::Cut,
            BrowserShortcut::Paste,
            BrowserShortcut::Rename,
            BrowserShortcut::Delete,
            BrowserShortcut::Back,
            BrowserShortcut::Forward,
            BrowserShortcut::Up
        ]
    );
    session.browser.shortcuts.clear();
    let mut text = String::new();
    for _ in 0..2 {
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.text_edit_singleline(&mut text).request_focus();
            });
        });
        full.textures_delta.clear();
    }
    assert!(ctx.egui_wants_keyboard_input());
    for chord in chords {
        assert!(!queue_browser_shortcut(&mut session, &ctx, chord));
    }
    assert!(session.browser.shortcuts.is_empty());
}

#[test]
fn asset_actions_visible_dock_and_float_at_two_scales() {
    for docked in [true, false] {
        for zoom in [1.0, 2.0] {
            let mut world = crate::world::World::new();
            let mut session = crate::editor::test_session();
            session.browser.open = true;
            session.browser.docked = docked;
            session.browser.cwd = "scenes".into();
            session.browser.listing = Some(
                vec![AssetEntry::new(
                    "Fixture.ges".into(),
                    "scenes/Fixture.ges".into(),
                    AssetKind::Scene,
                    None,
                )]
                .into(),
            );
            session.browser.select_single("scenes/Fixture.ges");
            session.browser.asset_clipboard = Some(AssetClipboard {
                rels: vec!["scenes/Fixture.ges".into()],
                cut: false,
            });
            session.capture_float_rect(
                "Ассеты",
                egui::Rect::from_min_size(egui::pos2(40.0, 40.0), egui::vec2(760.0, 420.0)),
            );
            let previews: PreviewStore =
                std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
            let ctx = egui::Context::default();
            ctx.set_zoom_factor(zoom);
            let mut texts = Vec::new();
            for _ in 0..3 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ui| {
                    if docked {
                        browser_docked_ui(ui, &mut world, &mut session, &previews);
                    } else {
                        browser_float_ui(ui, &mut world, &mut session, &previews, None);
                    }
                });
                full.textures_delta.clear();
                texts = full
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect();
            }
            for label in [
                "Копировать",
                "Вырезать",
                "Вставить",
                "Переименовать",
                "Удалить",
                "В буфере",
            ] {
                assert!(
                    texts.iter().any(|text| text.contains(label)),
                    "docked={docked} zoom={zoom}: {label} отсутствует: {texts:?}"
                );
            }
        }
    }
}

#[test]
fn builtin_selection_never_targets_real_same_named_folders() {
    let tmp = TempDir::new("builtin_folder_collision");
    let root = &tmp.0;
    std::fs::create_dir_all(root.join("cube")).unwrap();
    let sentinel = root.join("cube/sentinel.png");
    std::fs::write(&sentinel, b"preserve").unwrap();
    std::fs::create_dir_all(root.join("assets/cube")).unwrap();
    let mut browser = Browser::default();
    browser.navigate(BUILTIN_REL);
    browser.select_single("cube");
    assert!(browser.selected_source_rels().is_empty());
    let targets = delete_targets(&browser, root);
    assert!(targets.is_empty());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"preserve");
    let drag = DragAsset {
        key: "cube".into(),
        label: "cube".into(),
        rel: String::new(),
        kind: AssetKind::Mesh,
    };
    assert!(browser.file_drag_rels(&drag).is_empty());

    browser.set_search_str("cube".into());
    assert!(browser.selected_source_rels().is_empty());
    // Search results are real root-relative entries, unlike builtins.
    browser.select_single("cube");
    assert_eq!(delete_targets(&browser, root), vec![("cube".into(), true)]);

    browser.navigate(BUILTIN_REL);
    browser.select_single("cube");
    browser.select_for_context("cube"); // real folder tree context menu
    assert_eq!(browser.selected_source_rels(), vec!["cube"]);
    assert_eq!(delete_targets(&browser, root), vec![("cube".into(), true)]);
    browser.navigate(BUILTIN_REL);
    browser.tree_click_in(root, "cube", true, false);
    assert_eq!(browser.cwd_rel(), "cube");
    assert_eq!(browser.selected_source_rels(), vec!["cube"]);
    browser.select_single("assets/cube");
    assert_eq!(
        delete_targets(&browser, root),
        vec![("assets/cube".into(), true)]
    );
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"preserve");
}

#[test]
fn reveal_asset_keeps_navigation_and_unrelated_filters() {
    let tmp = TempDir::new("reveal");
    let root = &tmp.0;
    std::fs::create_dir_all(root.join("pack/sub")).unwrap();
    for file in ["image.png", "hidden.wav", "tree.glb", "raw.blend"] {
        std::fs::write(root.join("pack/sub").join(file), []).unwrap();
    }
    let mut browser = Browser::default();
    browser.filters.texture = false;
    browser.filters.sound = false;
    browser.search = "old query".into();
    browser.selected_extra.push("old".into());
    for invalid in [
        "../image.png",
        "pack/sub/raw.blend",
        "pack/sub/gone.png",
        "pack/sub",
    ] {
        assert!(!browser.reveal_in(root, invalid));
        assert!(!browser.open);
        assert_eq!(browser.search, "old query");
    }
    assert!(browser.reveal_in(root, r"pack\sub\image.png"));
    assert!(browser.open && browser.scroll_to_selection);
    assert_eq!(browser.selected.as_deref(), Some("pack/sub/image.png"));
    assert!(browser.search.is_empty() && browser.selected_extra.is_empty());
    assert!(browser.filters.texture && !browser.filters.sound);
    assert!(browser.expanded.contains("pack"));
    assert_eq!(browser.cwd, "pack/sub");
    assert_eq!(browser.listing.as_ref().unwrap().len(), 2);
    Arc::make_mut(&mut browser.mesh_names).insert(
        "pack/sub/tree.glb".into(),
        vec!["Tree_LOD0".into(), "Tree_LOD1".into()],
    );
    let mesh = "file:pack/sub/tree.glb#Tree_LOD1";
    assert!(browser.reveal_in(root, mesh));
    browser.rebuild_order();
    assert_eq!(browser.selected.as_deref(), Some(mesh));
    assert!(browser.order.iter().any(|key| key == mesh));
    assert!(browser.navigate_history(root, false));
    assert!(browser.cwd.is_empty() && !browser.scroll_to_selection);
}

#[test]
fn reveal_asset_click_from_inspector_and_graph_does_not_edit_value() {
    use crate::editor::inspector::{asset_pick_ui, PickChange};
    for docked in [true, false] {
        for path in [
            "material.gmat",
            "assets/textures/image.png",
            "graph.gsg",
            "script.geb",
        ] {
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let kind = classify(path).unwrap();
            let graph = matches!(kind, AssetKind::ShaderGraph | AssetKind::BehaviorGraph);
            let frame = |events| {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0))),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(raw, |ui| {
                    let body = |ui: &mut egui::Ui| {
                        ui.horizontal(|ui| {
                            if graph {
                                reveal_graph_button(ui, Some(path));
                            } else {
                                let choice =
                                    asset_pick_ui(ui, Id::new("reveal_field"), &[kind], Some(path));
                                assert!(matches!(choice, PickChange::None));
                            }
                        });
                        ui.label("Параметры поверхности");
                    };
                    if docked {
                        egui::Panel::right("reveal_panel")
                            .exact_size(270.0)
                            .show(ui, body);
                    } else {
                        egui::Window::new("Инспектор")
                            .default_width(270.0)
                            .show(ui.ctx(), body);
                    }
                });
                out.textures_delta.clear();
                out
            };
            frame(vec![]);
            frame(vec![]);
            let out = frame(vec![]);
            let pos = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::epaint::Shape::Text(t)
                        if graph && t.galley.job.text == "Показать в браузере" =>
                    {
                        let rect = Rect::from_min_size(t.pos, t.galley.size());
                        s.clip_rect.contains_rect(rect).then_some(rect.center())
                    }
                    egui::epaint::Shape::Rect(r)
                        if !graph
                            && r.rect.size() == vec2(14.0, 10.0)
                            && s.clip_rect.contains_rect(r.rect) =>
                    {
                        Some(r.rect.center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("нет кнопки для {path}, docked={docked}"));
            let button = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(vec![button(false)]);
            assert_eq!(
                reveal::take_request(&ctx).as_ref().map(|r| r.path.as_str()),
                Some(path.strip_prefix("assets/").unwrap_or(path))
            );
            assert!(reveal::take_request(&ctx).is_none());
            assert!(!crate::texture_picker::is_open(&ctx));
        }
    }
}

#[test]
fn reveal_asset_scrolls_to_highlight_below_fold_in_dock_and_float() {
    let tmp = TempDir::new("reveal_scroll");
    for i in 0..180 {
        std::fs::write(tmp.0.join(format!("a{i:03}.geb")), []).unwrap();
    }
    let mut world = World::new();
    let previews = PreviewStore::default();
    for docked in [true, false] {
        for view in ViewMode::ALL {
            for screen in [vec2(1280.0, 720.0), vec2(3840.0, 2160.0)] {
                let mut session = crate::editor::test_session();
                session.browser.docked = docked;
                session.browser.view = view;
                session.browser.params_open = false;
                session.browser.dock_height = Some(370.0);
                let ctx = egui::Context::default();
                ctx.all_styles_mut(|s| s.animation_time = 0.0);
                for target in ["a154.geb", "a001.geb"] {
                    assert!(session.browser.reveal_in(&tmp.0, target));
                    let mut visible = false;
                    let mut highlight = false;
                    for frame in 0..5 {
                        let raw = egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
                            ..Default::default()
                        };
                        let mut full = ctx.run_ui(raw, |ui| {
                            let dock = browser_docked_ui(ui, &mut world, &mut session, &previews);
                            browser_float_ui(ui, &mut world, &mut session, &previews, dock);
                        });
                        full.textures_delta.clear();
                        visible = full.shapes.iter().any(|s| matches!(&s.shape,
                            egui::epaint::Shape::Text(t) if t.galley.job.text == target
                                && s.clip_rect.contains_rect(Rect::from_min_size(t.pos, t.galley.size()))));
                        highlight = full.shapes.iter().any(|s| {
                            matches!(&s.shape,
                            egui::epaint::Shape::Rect(r) if r.stroke.color == ACCENT
                                && r.rect.width() >= 50.0 && s.clip_rect.contains(r.rect.center()))
                        });
                        if frame == 0 && target == "a154.geb" {
                            assert!(!visible, "цель должна начинаться ниже сгиба");
                        }
                    }
                    assert!(visible && highlight && !session.browser.scroll_to_selection,
                        "{view:?} docked={docked} screen={screen:?} {target} visible={visible} highlight={highlight}");
                }
            }
        }
    }
}

#[test]
fn search_includes_folders_and_matches_root_relative_paths() {
    let tmp = TempDir::new("folder_search_red");
    let root = &tmp.0;
    std::fs::create_dir_all(root.join("Terrain/Nested")).unwrap();
    std::fs::write(root.join("Terrain/Nested/stone.png"), b"x").unwrap();
    std::fs::write(root.join("Terrain/Nested/source.blend"), b"x").unwrap();
    std::fs::create_dir_all(root.join(".hidden/Terrain")).unwrap();

    let hits = search_all(root, "tErRaIn");
    let rels: Vec<_> = hits.iter().map(|e| (e.rel.as_str(), e.kind)).collect();
    assert!(rels.contains(&("Terrain", AssetKind::Folder)));
    assert!(rels.contains(&("Terrain/Nested", AssetKind::Folder)));
    assert!(rels.contains(&("Terrain/Nested/stone.png", AssetKind::Texture)));
    assert_eq!(hits.len(), 3);
    let path_hits = search_all(root, r"Terrain\Nested");
    assert_eq!(path_hits.len(), 2);

    let mut filters = KindFilters::default();
    filters.texture = false;
    let visible: Vec<_> = hits.iter().filter(|e| filters.allows(e.kind)).collect();
    assert_eq!(visible.len(), 2);
    assert!(visible.iter().all(|e| e.kind == AssetKind::Folder));
    let folder = visible.iter().find(|e| e.rel == "Terrain/Nested").unwrap();
    let mut browser = Browser::default();
    browser.set_search_str("Terrain".into());
    browser.select_single(&folder.rel);
    assert!(browser.navigate_in(root, &folder.rel));
    assert_eq!(browser.cwd_rel(), "Terrain/Nested");
    assert!(browser.search_str().is_empty());
    assert!(browser.expanded.contains("Terrain"));
}

#[test]
fn navigation_history_branches_skips_missing_and_handles_virtual_locations() {
    let t = TempDir::new("navigation_history");
    let root = &t.0;
    for dir in ["alpha/sub", "beta", "gamma"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("file.png"), b"x").unwrap();
    let mut b = Browser::default();
    for dir in ["alpha", "alpha/sub", "beta"] {
        assert!(b.navigate_in(root, dir));
    }
    b.select_single("beta/file.png");
    b.set_search_str("stone".into());
    assert!(b.navigate_history(root, false));
    assert_eq!(b.cwd_rel(), "alpha/sub");
    assert!(b.search_str().is_empty() && b.selected.is_none());
    assert!(b.navigate_history(root, false));
    assert_eq!(b.cwd_rel(), "alpha");
    assert!(b.navigate_history(root, true));
    assert_eq!(b.cwd_rel(), "alpha/sub");
    assert!(b.navigate_in(root, "gamma"));
    assert!(!b.navigate_history(root, true));
    std::fs::remove_dir(root.join("alpha/sub")).unwrap();
    assert!(b.navigate_history(root, false));
    assert_eq!(b.cwd_rel(), "alpha");
    assert!(!b.navigate_in(root, "../escape"));
    assert!(!b.navigate_in(root, "file.png"));
    assert!(!b.navigate_in(root, ":unknown"));
    assert_eq!(b.cwd_rel(), "alpha");
    assert!(b.navigate_in(root, BUILTIN_REL));
    assert!(b.navigate_up(root));
    assert_eq!(b.cwd_rel(), "");
    assert!(b.navigate_history(root, false));
    assert_eq!(b.cwd_rel(), BUILTIN_REL);
    assert!(b.navigate_up(root));
    b.set_search_str("stone".into());
    assert!(b.navigate_up(root));
    assert!(b.search_str().is_empty());
    assert!(!b.navigate_up(root));
}

#[test]
fn navigation_history_is_bounded_and_restores_nearest_valid_parent() {
    let t = TempDir::new("navigation_history_bound");
    let root = &t.0;
    let mut b = Browser::default();
    for i in 0..(NAV_HISTORY_CAPACITY + 6) {
        let rel = format!("folder_{i:02}");
        std::fs::create_dir(root.join(&rel)).unwrap();
        assert!(b.navigate_in(root, &rel));
    }
    assert_eq!(b.navigation.len(), NAV_HISTORY_CAPACITY);
    let mut back = 0;
    while b.navigate_history(root, false) {
        back += 1;
    }
    assert_eq!(back, NAV_HISTORY_CAPACITY - 1);
    b.restore_location_in(root, "folder_10/deleted");
    assert_eq!(b.cwd_rel(), "folder_10");
    assert_eq!(b.navigation.len(), 1);
    assert!(!b.navigate_history(root, false));
    assert!(b.expanded.contains("folder_10"));
    b.restore_location_in(root, "../escape");
    assert_eq!(b.cwd_rel(), "");
    assert_eq!(b.navigation.len(), 1);
}

#[test]
fn navigation_history_retargets_folder_prefix_and_prunes_deleted_locations() {
    let t = TempDir::new("navigation_history_rename");
    let root = &t.0;
    for rel in ["pack/sub", "pack-other", "other"] {
        std::fs::create_dir_all(root.join(rel)).unwrap();
    }
    let mut b = Browser::default();
    for rel in ["pack/sub", "pack-other", "pack/sub", "other"] {
        assert!(b.navigate_in(root, rel));
    }
    std::fs::rename(root.join("pack"), root.join("moved")).unwrap();
    b.remap_folder_state("pack", "moved");
    assert!(b.navigate_history(root, false));
    assert_eq!(b.cwd_rel(), "moved/sub");
    assert!(b.expanded.contains("moved/sub"));
    assert!(!b.expanded.contains("pack/sub"));
    assert!(b.navigate_history(root, false));
    assert_eq!(b.cwd_rel(), "pack-other");
    assert!(b.navigate_history(root, true));
    assert_eq!(b.cwd_rel(), "moved/sub");
    std::fs::remove_dir(root.join("moved/sub")).unwrap();
    std::fs::remove_dir(root.join("moved")).unwrap();
    b.purge_deleted(&[("moved".into(), true)]);
    assert_eq!(b.cwd_rel(), "");
    assert!(!b.expanded.contains("moved/sub"));
    while b.navigate_history(root, false) {
        assert!(!b.cwd_rel().starts_with("moved"));
    }
    while b.navigate_history(root, true) {
        assert!(!b.cwd_rel().starts_with("moved"));
    }
    assert_eq!(b.cwd_rel(), "other");
    assert!(b.expanded.contains("pack-other"));
}

#[test]
fn explorer_command_uses_validated_canonical_path_and_separate_arguments() {
    let t = TempDir::new("explorer_relative_path");
    let root = &t.0;
    let folder = "Folder with spaces";
    let rel = "Folder with spaces/файл.png";
    std::fs::create_dir_all(root.join(folder)).unwrap();
    std::fs::write(root.join(rel), b"x").unwrap();
    for rel in [
        BUILTIN_REL,
        FAVORITES_REL,
        "../escape",
        "missing",
        ".runtimes/file",
    ] {
        assert!(explorer_command(root, rel).is_err(), "{rel}");
    }
    let cmd = explorer_command(root, folder).unwrap();
    let args: Vec<_> = cmd.get_args().collect();
    assert_eq!(args.len(), 1);
    assert_eq!(
        std::fs::canonicalize(Path::new(args[0])).unwrap(),
        std::fs::canonicalize(root.join(folder)).unwrap()
    );
    let root_cmd = explorer_command(root, "").unwrap();
    assert_eq!(root_cmd.get_args().count(), 1);
    let cmd = explorer_command(root, rel).unwrap();
    let args: Vec<_> = cmd.get_args().collect();
    #[cfg(windows)]
    {
        let program = Path::new(cmd.get_program());
        let system_explorer =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("explorer.exe");
        assert!(program.is_absolute());
        assert_eq!(program, system_explorer);
        assert!(program.is_file());
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "/select,");
        assert_eq!(
            std::fs::canonicalize(Path::new(args[1])).unwrap(),
            std::fs::canonicalize(root.join(rel)).unwrap()
        );
    }
    #[cfg(not(windows))]
    {
        assert_eq!(cmd.get_program(), "xdg-open");
        assert_eq!(args.len(), 1);
        assert_eq!(
            std::fs::canonicalize(Path::new(args[0])).unwrap(),
            std::fs::canonicalize(root.join(folder)).unwrap()
        );
    }
    let mut b = Browser::default();
    assert!(b.navigate_in(root, folder));
    assert_eq!(b.explorer_target().as_deref(), Some(folder));
    b.select_single(rel);
    assert_eq!(b.explorer_target().as_deref(), Some(rel));
    b.navigate_in(root, BUILTIN_REL);
    b.select_single("cube");
    assert!(b.explorer_target().is_none());
    b.set_search_str("файл".into());
    b.select_single(rel);
    assert_eq!(b.explorer_target().as_deref(), Some(rel));
    b.selected_extra.push(folder.into());
    assert!(b.explorer_target().is_none());
}

#[test]
fn breadcrumb_ancestors_are_clickable_in_real_headless_ui() {
    let t = TempDir::new("breadcrumb_click_fixture");
    let root = &t.0;
    std::fs::create_dir_all(root.join("top/branch/leaf")).unwrap();
    let mut session = crate::editor::test_session();
    assert!(session.browser.navigate_in(root, "top/branch/leaf"));
    let parts = breadcrumb_parts(session.browser.cwd_rel());
    assert_eq!(
        parts.iter().map(|(_, p)| p.as_str()).collect::<Vec<_>>(),
        ["", "top", "top/branch", "top/branch/leaf"]
    );
    assert_eq!(breadcrumb_parts(BUILTIN_REL)[1].1, BUILTIN_REL);
    assert_eq!(breadcrumb_parts(FAVORITES_REL)[1].1, FAVORITES_REL);

    let ctx = egui::Context::default();
    let mut time = 0.0;
    let mut frame = |session: &mut crate::editor::EditorSession, events: Vec<egui::Event>| {
        time += 0.1;
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(640.0, 360.0)));
        raw.time = Some(time);
        raw.events = events;
        let mut full = ctx.run_ui(raw, |ui| navigation_ui_in(ui, session, root));
        full.textures_delta.clear();
        full
    };
    let _ = frame(&mut session, Vec::new());
    let full = frame(&mut session, Vec::new());
    let center = full
        .shapes
        .iter()
        .find_map(|s| {
            let egui::epaint::Shape::Text(text) = &s.shape else {
                return None;
            };
            let rect = Rect::from_min_size(text.pos, text.galley.size());
            (text.galley.job.text == "branch" && s.clip_rect.contains_rect(rect))
                .then_some(rect.center())
        })
        .expect("visible clickable ancestor");
    let _ = frame(&mut session, vec![egui::Event::PointerMoved(center)]);
    for pressed in [true, false] {
        let _ = frame(
            &mut session,
            vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
    assert_eq!(session.browser.cwd_rel(), "top/branch");
    assert!(session.browser.navigate_history(root, false));
    assert_eq!(session.browser.cwd_rel(), "top/branch/leaf");
    let _ = frame(&mut session, Vec::new());
    let full = frame(&mut session, Vec::new());
    let root_center = full
        .shapes
        .iter()
        .find_map(|s| {
            let egui::epaint::Shape::Text(text) = &s.shape else {
                return None;
            };
            let rect = Rect::from_min_size(text.pos, text.galley.size());
            (text.galley.job.text == ROOT && s.clip_rect.contains_rect(rect))
                .then_some(rect.center())
        })
        .expect("visible clickable root");
    let _ = frame(&mut session, vec![egui::Event::PointerMoved(root_center)]);
    for pressed in [true, false] {
        let _ = frame(
            &mut session,
            vec![egui::Event::PointerButton {
                pos: root_center,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
    assert_eq!(session.browser.cwd_rel(), "");
}

#[test]
fn navigation_and_overflow_breadcrumbs_visible_dock_and_float_at_two_scales() {
    for docked in [true, false] {
        for zoom in [1.0, 2.0] {
            let mut world = crate::world::World::new();
            let mut session = crate::editor::test_session();
            session.browser.open = true;
            session.browser.docked = docked;
            session.browser.dock_height = Some(370.0);
            let long = (0..20)
                .map(|i| format!("long_folder_segment_{i:02}"))
                .collect::<Vec<_>>()
                .join("/");
            session.browser.cwd = format!("{long}/leaf");
            session.browser.listing = Some(
                vec![AssetEntry::new(
                    "Fixture.ges".into(),
                    format!("{long}/leaf/Fixture.ges"),
                    AssetKind::Scene,
                    None,
                )]
                .into(),
            );
            session.browser.params_open = false;
            session.capture_float_rect(
                "Ассеты",
                Rect::from_min_size(egui::pos2(40.0, 40.0), vec2(680.0, 420.0)),
            );
            let previews: PreviewStore =
                std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
            let ctx = egui::Context::default();
            ctx.set_zoom_factor(zoom);
            let mut visible = Vec::new();
            let mut widths = Vec::new();
            for frame in 0..12 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0)));
                raw.time = Some(frame as f64 * 0.1);
                let mut full = ctx.run_ui(raw, |ui| {
                    if docked {
                        if let Some(rect) =
                            browser_docked_ui(ui, &mut world, &mut session, &previews)
                        {
                            widths.push(rect.width());
                        }
                    } else {
                        browser_float_ui(ui, &mut world, &mut session, &previews, None);
                    }
                });
                full.textures_delta.clear();
                visible = full
                    .shapes
                    .iter()
                    .filter_map(|s| {
                        let egui::epaint::Shape::Text(text) = &s.shape else {
                            return None;
                        };
                        let rect = Rect::from_min_size(text.pos, text.galley.size());
                        s.clip_rect
                            .contains_rect(rect)
                            .then_some(text.galley.job.text.clone())
                    })
                    .collect();
            }
            for label in [
                "Назад",
                "Вперёд",
                "Вверх",
                "В проводнике",
                "Копировать",
                "Удалить",
                ROOT,
                "…",
                "leaf",
                "Fixture.ges",
            ] {
                assert!(
                    visible.iter().any(|text| text == label),
                    "docked={docked} zoom={zoom}: {label} clipped; visible={visible:?}"
                );
            }
            if docked {
                // egui's first zoomed pass reports the initial 5000-point
                // viewport, before RawInput's screen_rect takes effect.
                // Compare steady frames (the preceding visibility check
                // independently requires the complete actual content).
                assert!(widths.len() >= 3);
                let min = widths.iter().skip(2).copied().fold(f32::INFINITY, f32::min);
                let max = widths.iter().skip(2).copied().fold(0.0, f32::max);
                assert!(
                    max - min < 5.0,
                    "breadcrumb changed dock width {min}..{max}"
                );
            } else {
                let rect = session.float_rect_of("Ассеты").unwrap();
                assert!(
                    rect[2] <= 700.0,
                    "breadcrumb grew floating window: {rect:?}"
                );
            }
        }
    }
}

#[test]
fn breadcrumb_overflow_menu_navigates_hidden_ancestor_and_long_leaf_fits() {
    let t = TempDir::new("breadcrumb_overflow_menu");
    let root = &t.0;
    let leaf = format!("leaf_{}", "long".repeat(25));
    let rel = format!("first/second_third_long_name/fourth_very_long/another_long_segment/{leaf}");
    std::fs::create_dir_all(root.join(&rel)).unwrap();
    let mut session = crate::editor::test_session();
    assert!(session.browser.navigate_in(root, &rel));
    let ctx = egui::Context::default();
    let mut time = 0.0;
    let mut frame = |session: &mut crate::editor::EditorSession, events: Vec<egui::Event>| {
        time += 0.1;
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(320.0, 400.0)));
        raw.time = Some(time);
        raw.events = events;
        let mut full = ctx.run_ui(raw, |ui| navigation_ui_in(ui, session, root));
        full.textures_delta.clear();
        full
    };
    fn center(full: &egui::FullOutput, label: &str) -> Pos2 {
        full.shapes
            .iter()
            .find_map(|s| {
                let egui::epaint::Shape::Text(text) = &s.shape else {
                    return None;
                };
                let rect = Rect::from_min_size(text.pos, text.galley.size());
                (text.galley.job.text == label && s.clip_rect.contains_rect(rect))
                    .then_some(rect.center())
            })
            .unwrap_or_else(|| panic!("missing visible {label}"))
    }
    let _ = frame(&mut session, Vec::new());
    let full = frame(&mut session, Vec::new());
    let visible_leaf_width = full
        .shapes
        .iter()
        .find_map(|s| {
            let egui::epaint::Shape::Text(text) = &s.shape else {
                return None;
            };
            let rect = Rect::from_min_size(text.pos, text.galley.size());
            (text.galley.job.text == leaf && s.clip_rect.contains_rect(rect))
                .then_some(rect.width())
        })
        .expect("long leaf is elided, not clipped");
    assert!(visible_leaf_width <= 180.0);
    let point = center(&full, "…");
    let _ = frame(&mut session, vec![egui::Event::PointerMoved(point)]);
    for pressed in [true, false] {
        let _ = frame(
            &mut session,
            vec![egui::Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
    let _ = frame(&mut session, Vec::new());
    let full = frame(&mut session, Vec::new());
    let point = center(&full, "first");
    let _ = frame(&mut session, vec![egui::Event::PointerMoved(point)]);
    for pressed in [true, false] {
        let _ = frame(
            &mut session,
            vec![egui::Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
    assert_eq!(session.browser.cwd_rel(), "first");
    assert!(session.browser.navigate_history(root, false));
    assert_eq!(session.browser.cwd_rel(), rel);
}

#[test]
fn blender_menu_visible_dock_and_float() {
    let mut world = World::new();
    world.assets.insert_test(42, "Модель.blend");
    let previews = PreviewStore::default();
    for docked in [true, false] {
        for screen in [vec2(1280.0, 720.0), vec2(3840.0, 2160.0)] {
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let mut session = crate::editor::test_session();
            session.browser.open = true;
            session.browser.docked = docked;
            session.browser.view = ViewMode::List;
            session.browser.params_open = false;
            let name = "Модель_Тело.gem";
            session.browser.listing = Some(
                vec![AssetEntry::new(
                    name.into(),
                    name.into(),
                    AssetKind::Mesh,
                    None,
                )]
                .into(),
            );
            let mut frame = |events| {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(raw, |ui| {
                    let dock = browser_docked_ui(ui, &mut world, &mut session, &previews);
                    browser_float_ui(ui, &mut world, &mut session, &previews, dock);
                });
                out.textures_delta.clear();
                out.shapes
                    .iter()
                    .filter_map(|s| {
                        let egui::epaint::Shape::Text(t) = &s.shape else {
                            return None;
                        };
                        let rect = Rect::from_min_size(t.pos, t.galley.size());
                        s.clip_rect
                            .contains_rect(rect)
                            .then(|| (t.galley.job.text.clone(), rect.center()))
                    })
                    .collect::<HashMap<_, _>>()
            };
            for _ in 0..3 {
                frame(vec![]);
            }
            let labels = frame(vec![]);
            let pos = *labels.get(name).unwrap_or_else(|| panic!("{labels:?}"));
            for pressed in [true, false] {
                frame(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Secondary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]);
            }
            frame(vec![]);
            let labels = frame(vec![]);
            for label in [
                "Открыть в Blender",
                "Открыть Модель.blend",
                "Показать в проводнике",
            ] {
                assert!(
                    labels.contains_key(label),
                    "{docked} {screen:?} {label}: {labels:?}"
                );
            }
        }
    }
}

#[test]
fn advanced_asset_search_fields_and_exclusion() {
    let dir = TempDir::new("advanced_query");
    let file = dir.0.join("meshes/Factory/Bridge.gem");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, b"fixture").unwrap();
    let db = crate::asset_db::AssetDatabase::scan(&dir.0);
    let mesh = db.entry_of_rel("meshes/Factory/Bridge.gem").unwrap();
    let refs = crate::refs_index::RefsIndex::default();
    let duplicates = Default::default();
    let missing = Default::default();
    let runtime = query::QueryRuntime::new(&refs, &duplicates, &missing);
    let matches = |s| query::evaluate(&query::parse(s).unwrap(), mesh, &runtime);
    assert!(matches("type:mesh path:factory"));
    assert!(matches("name:bridge ext:gem"));
    assert!(!matches("type:texture"));
    assert!(!matches("bridge !path:factory"));
}

#[test]
fn browser_sort_preserves_folders_and_has_stable_tiebreaker() {
    let mut list = vec![
        AssetEntry::new("z.gem".into(), "z.gem".into(), AssetKind::Mesh, None),
        AssetEntry::new("dir".into(), "dir".into(), AssetKind::Folder, None),
        AssetEntry::new("a.gem".into(), "a.gem".into(), AssetKind::Mesh, None),
    ];
    list[0].size = 10;
    list[2].size = 10;
    sort_asset_entries(&mut list, BrowserSort::Size, true);
    assert_eq!(
        list.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        vec!["dir", "a.gem", "z.gem"]
    );
}

#[test]
fn render_tiles_cached_when_listing_is_unchanged() {
    let mut browser = Browser::default();
    browser.listing = Some(Arc::from([AssetEntry::new(
        "image.png".into(),
        "textures/image.png".into(),
        AssetKind::Texture,
        None,
    )]));
    browser.rebuild_order();
    assert_eq!(browser.tile_slots.as_ref().unwrap().len(), 1);
    let initial = Arc::clone(browser.tile_slots.as_ref().unwrap());
    browser.rebuild_order();
    assert!(Arc::ptr_eq(&initial, browser.tile_slots.as_ref().unwrap()));
    browser.invalidate();
    assert!(browser.tile_slots.is_none());
    assert!(browser.catalog.is_none());
}

#[test]
fn virtual_collection_uses_stored_members_and_recent_list() {
    let mut settings = crate::editor_settings::EditorSettings::default();
    assert!(settings.create_asset_collection("Props"));
    assert!(!settings.create_asset_collection("props"));
    assert_eq!(
        settings.toggle_asset_in_collection("Props", "meshes/box.gem"),
        Some(true)
    );
    assert_eq!(
        settings.toggle_asset_in_collection("Props", "meshes/box.gem"),
        Some(false)
    );
    settings.record_recent_asset("meshes/box.gem");
    settings.record_recent_asset("meshes/box.gem");
    assert_eq!(settings.recent_assets, vec!["meshes/box.gem"]);
    settings.replace_asset_rel("meshes/box.gem", "meshes/box2.gem");
    assert_eq!(settings.recent_assets, vec!["meshes/box2.gem"]);
}

#[test]
fn asset_tag_search_and_rename() {
    let mut settings = crate::editor_settings::EditorSettings::default();
    assert!(settings.add_asset_tag("meshes/Tree.gem", "Vegetation"));
    assert!(!settings.add_asset_tag("meshes/Tree.gem", "vegetation"));
    let dir = TempDir::new("advanced_query_tag");
    std::fs::create_dir_all(dir.0.join("meshes")).unwrap();
    std::fs::write(dir.0.join("meshes/Tree.gem"), b"fixture").unwrap();
    let mut db = crate::asset_db::AssetDatabase::scan(&dir.0);
    assert!(db.set_tags(
        &dir.0,
        "meshes/Tree.gem",
        &settings.asset_tags["meshes/Tree.gem"]
    ));
    let entry = db.entry_of_rel("meshes/Tree.gem").unwrap();
    let refs = crate::refs_index::RefsIndex::default();
    let duplicates = Default::default();
    let missing = Default::default();
    let runtime = query::QueryRuntime::new(&refs, &duplicates, &missing);
    let matches = |s| query::evaluate(&query::parse(s).unwrap(), entry, &runtime);
    assert!(matches("tag:vegetation type:mesh"));
    assert!(!matches("!tag:vegetation"));
    settings.replace_asset_rel("meshes/Tree.gem", "meshes/Oak.gem");
    assert_eq!(
        settings.asset_tags.get("meshes/Oak.gem").unwrap(),
        &["Vegetation"]
    );
    assert!(settings.remove_asset_tag("meshes/Oak.gem", "vegetation"));
    assert!(!settings.asset_tags.contains_key("meshes/Oak.gem"));
}

#[test]
fn offscreen_meshes_do_not_trigger_file_scans_when_building_tile_index() {
    let mut browser = Browser::default();
    browser.listing = Some(Arc::from([AssetEntry::new(
        "x.gltf".into(),
        "meshes/x.gltf".into(),
        AssetKind::Mesh,
        None,
    )]));
    browser.rebuild_order();
    assert!(browser.mesh_names.is_empty());
    assert_eq!(browser.order, vec!["file:meshes/x.gltf"]);
    Arc::make_mut(&mut browser.mesh_names)
        .insert("meshes/x.gltf".into(), vec!["PartA".into(), "PartB".into()]);
    browser.tile_slots = None;
    browser.rebuild_order();
    assert_eq!(
        browser.order,
        vec!["file:meshes/x.gltf#PartA", "file:meshes/x.gltf#PartB"]
    );
}

/// Exercise the merged controls on the real browser surface, not a stand-in
/// widget. Only in-memory selections and input are changed; no project assets
/// or user settings need to be written by this test.
#[test]
fn content_browser_orbit_and_sort_hit_targets_docked_float_at_two_scales() {
    for docked in [true, false] {
        for scale in [1.0, 2.0] {
            let key = "file:meshes/orbit_guard.gem";
            let mut world = World::new();
            let id =
                Arc::make_mut(&mut world.meshes).push(key.to_owned(), graphon_render::mesh::cube());
            let mut session = crate::editor::test_session();
            session.browser.open = true;
            session.browser.docked = docked;
            session.browser.dock_height = Some(780.0);
            session.browser.params_open = true;
            session.browser.view = ViewMode::List;
            session.browser.listing = Some(Arc::from([AssetEntry::new(
                "orbit_guard.gem".into(),
                "meshes/orbit_guard.gem".into(),
                AssetKind::Mesh,
                None,
            )]));
            session.browser.select_single(key);
            session.capture_float_rect(
                "Ассеты",
                Rect::from_min_size(egui::pos2(32.0, 32.0), vec2(1080.0, 780.0)),
            );
            let previews = PreviewStore::default();
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let mut time = 0.0;
            let mut frame = |session: &mut EditorSession, events| {
                time += 0.1;
                let mut raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 920.0))),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                raw.viewports
                    .get_mut(&raw.viewport_id)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                let mut out = ctx.run_ui(raw, |ui| {
                    let panel = browser_docked_ui(ui, &mut world, session, &previews);
                    browser_float_ui(ui, &mut world, session, &previews, panel);
                });
                out.textures_delta.clear();
                assert_eq!(ctx.pixels_per_point(), scale);
                out.shapes
                    .into_iter()
                    .filter_map(|s| {
                        let egui::epaint::Shape::Text(text) = s.shape else {
                            return None;
                        };
                        let r = Rect::from_min_size(text.pos, text.galley.size());
                        if text.galley.job.text == "Параметры" && !s.clip_rect.contains_rect(r) {
                            eprintln!("clipped inspector heading dock={docked} scale={scale} text={r:?} clip={:?}", s.clip_rect);
                        }
                        s.clip_rect
                            .contains_rect(r)
                            .then(|| (text.galley.job.text.clone(), r.center()))
                    })
                    .collect::<HashMap<_, _>>()
            };
            for _ in 0..5 {
                frame(&mut session, vec![]);
            }
            let labels = frame(&mut session, vec![]);
            for label in [
                "Параметры",
                "Теги ассета",
                "3D-предпросмотр",
                "Подготовка модели",
                "A-Z",
            ] {
                assert!(
                    labels.contains_key(label),
                    "docked={docked} scale={scale} clipped {label}: {labels:?}"
                );
            }
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            let original_generation = session.browser.orbit_generation;
            let start = labels["Подготовка модели"];
            let end = start + vec2(30.0, 16.0);
            let yaw = session.browser.orbit_yaw;
            frame(
                &mut session,
                vec![egui::Event::PointerMoved(start), button(start, true)],
            );
            frame(&mut session, vec![egui::Event::PointerMoved(end)]);
            frame(&mut session, vec![button(end, false)]);
            assert!(session.browser.orbit_yaw > yaw, "orbit drag was swallowed");
            let requested = session
                .browser
                .orbit_requested_key
                .as_deref()
                .expect("orbit request");
            let expected = format!(
                "orbit:{:.3}:{:.3}:{:.2}:g{}:{key}",
                session.browser.orbit_yaw,
                session.browser.orbit_pitch,
                session.browser.orbit_distance,
                session.browser.orbit_generation
            );
            assert_eq!(requested, expected);
            assert!(
                session
                    .browser
                    .preview_requests
                    .iter()
                    .any(|(i, k)| *i == id.0 && *k == expected)
            );
            // A readback produced before a same-asset reload must not become
            // an apparently current preview, even if the camera did not move.
            session.browser.invalidate_asset("meshes/orbit_guard.gem");
            let obsolete_default = format!(
                "orbit:{:.3}:{:.3}:2.60:g{original_generation}:{key}",
                40f32.to_radians(),
                28f32.to_radians()
            );
            previews_lock(&previews).insert(
                obsolete_default.clone(),
                egui::ColorImage::from_rgba_unmultiplied([1, 1], &[255, 0, 0, 255]),
            );
            frame(&mut session, vec![]);
            let new_key = session.browser.orbit_requested_key.as_ref().unwrap();
            assert_ne!(session.browser.orbit_generation, original_generation);
            assert_eq!(
                new_key.split(":g").next(),
                obsolete_default.split(":g").next()
            );
            assert_ne!(
                new_key, &obsolete_default,
                "old and new generations share request ID"
            );
            assert!(
                session.browser.orbit_texture.is_none(),
                "late readback installed"
            );
            let pos = labels["A-Z"];
            frame(
                &mut session,
                vec![egui::Event::PointerMoved(pos), button(pos, true)],
            );
            frame(&mut session, vec![button(pos, false)]);
            assert!(session.browser.sort_desc, "sort was not activated");
            assert!(frame(&mut session, vec![]).contains_key("Z-A"));
            assert_eq!(session.browser.selected.as_deref(), Some(key));
        }
    }
}
