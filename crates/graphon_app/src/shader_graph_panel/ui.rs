//! UI панели: Events/PendingAction/AlignOp/MinimapFit/draw_*, show/docked_ui/sg_window_ui/show_*/body_ui/snarl_ui, InstanceBody, dist_to_segment (этап R9: механический вынос из shader_graph_panel.rs без изменения логики).
use super::*;
use crate::editor_hotkeys::{Chord, EditorAction};

/// События структурных правок из колбэков вьюера.
#[derive(Default)]
pub(crate) struct Events {
    pub(crate) changed: bool,
    /// Отложенное действие подграфа (SG10c): применяет snarl_ui, у которой
    /// есть &mut PanelState (вьюер панель не видит).
    pub(crate) action: Option<PendingAction>,
}

/// Структурное действие над подграфами из меню ноды.
#[derive(Debug)]
pub(crate) enum PendingAction {
    /// Свернуть выделение (ids нод) в подграф с именем.
    Collapse { ids: Vec<u64>, name: String },
    /// Войти в подграф (показать внутренности записи).
    Expand { sub: u64 },
    /// Расформировать подграф (внутренности — в основной список).
    Dissolve { sub: u64 },
}

/// Совместимость провода out→in: общая логика `connect` и авто-подключения
/// ноды, созданной из брошенного провода (первый совместимый порт).
pub(crate) fn port_match(snarl: &Snarl<SgNode>, from: &OutPin, to: &InPin) -> bool {
    let (want, target_poly, target_swizzle, target_reroute) = match snarl.get_node(to.id.node) {
        Some(n) => (
            n.kind
                .inputs()
                .get(to.id.input as usize)
                .map(|p: &SgPortVal| p.ty)
                .unwrap_or(SgType::Scalar),
            is_polymorphic(&n.kind),
            matches!(n.kind, SgNodeKind::Swizzle { .. }),
            matches!(n.kind, SgNodeKind::Reroute),
        ),
        None => return false,
    };
    let got = match snarl.get_node(from.id.node) {
        // Рерут как источник: фактический тип за ним (ребро решает).
        Some(n) if matches!(n.kind, SgNodeKind::Reroute) => reroute_in_type(snarl, from.id.node),
        Some(n) => out_type(n, from.id.output as u32),
        None => SgType::Scalar,
    };
    // Bool со float не смешивается вовсе (SG13b): даже на полиморфный
    // вход — иначе кодоген дал бы vecNf(bool). Свизл принимает любой
    // float-вектор (объявлен vec2 ради дефолта). Рерут проводит любой
    // тип: несовместимость честно покажет кодоген у потребителя.
    // Ресурсные типы (SamplerState и текстура-объект) — строго к своим
    // портам, как в кодогене (матрица — на общем пути: в полиморфные
    // ноды она легальна).
    let resource = SgType::is_resource;
    if target_reroute {
        true
    } else if got.is_bool() || want.is_bool() {
        got == want
    } else if resource(got) || resource(want) {
        got == want
    } else if target_swizzle {
        matches!(got, SgType::Vec2 | SgType::Vec3 | SgType::Vec4)
    } else {
        target_poly
            || got == want
            || got == SgType::Scalar
            || want == SgType::Scalar
            // Float-векторы разной ширины — как в Blender: сужение
            // срезает хвост, расширение добивает нулями (конвертацию
            // делает кодоген, coerce_vector).
            || (matches!(got, SgType::Vec2 | SgType::Vec3 | SgType::Vec4)
                && matches!(want, SgType::Vec2 | SgType::Vec3 | SgType::Vec4))
    }
}

/// Первый совместимый вход ноды `node` для провода из `src` — авто-подключение
/// ноды из брошенного провода (провод тянули ИЗ выхода). Порт — usize:
/// id пинов snarl usize, домен портов GE (u32) конвертирует вызывающий.
pub(crate) fn first_compatible_input(
    snarl: &Snarl<SgNode>,
    node: egui_snarl::NodeId,
    src: OutPinId,
) -> Option<usize> {
    let inputs = snarl.get_node(node)?.kind.inputs();
    let out_pin = snarl.out_pin(src);
    (0..inputs.len())
        .find(|&i| port_match(snarl, &out_pin, &snarl.in_pin(InPinId { node, input: i })))
}

/// Первый совместимый выход ноды `node` для провода во вход `dst` —
/// авто-подключение ноды из брошенного провода (провод тянули ИЗ входа).
pub(crate) fn first_compatible_output(
    snarl: &Snarl<SgNode>,
    node: egui_snarl::NodeId,
    dst: InPinId,
) -> Option<usize> {
    let outputs = snarl.get_node(node)?.kind.outputs();
    let in_pin = snarl.in_pin(dst);
    (0..outputs.len())
        .find(|&o| port_match(snarl, &snarl.out_pin(OutPinId { node, output: o }), &in_pin))
}

/// Операции выравнивания/распределения выделенных нод (подменю холста,
/// как в Unity SG).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AlignOp {
    Left,
    Right,
    Top,
    Bottom,
    CenterH,
    CenterV,
    DistributeH,
    DistributeV,
}

impl AlignOp {
    /// Подписи подменю в порядке показа.
    pub(crate) const ALL: &[(&str, AlignOp)] = &[
        ("По левому краю", AlignOp::Left),
        ("По правому краю", AlignOp::Right),
        ("По верхнему краю", AlignOp::Top),
        ("По нижнему краю", AlignOp::Bottom),
        ("Центр по горизонтали", AlignOp::CenterH),
        ("Центр по вертикали", AlignOp::CenterV),
        ("Распределить по горизонтали", AlignOp::DistributeH),
        ("Распределить по вертикали", AlignOp::DistributeV),
    ];
}

/// Новые позиции для align/distribute. Выравнивание — по позициям нод
/// (рамки нод примерно одной ширины, как в Blender); распределение —
/// равные промежутки между соседними по оси (крайние неподвижны).
pub(crate) fn align_positions(
    positions: &[(u64, egui::Pos2)],
    op: AlignOp,
) -> Vec<(u64, egui::Pos2)> {
    let mut out: Vec<(u64, egui::Pos2)> = positions.to_vec();
    if positions.len() < 2 {
        return out;
    }
    let (mut xs, mut ys): (Vec<f32>, Vec<f32>) = (Vec::new(), Vec::new());
    for (_, p) in positions {
        xs.push(p.x);
        ys.push(p.y);
    }
    let set_x = |out: &mut Vec<(u64, egui::Pos2)>, f: &dyn Fn(f32, f32, usize, f32) -> f32| {
        let min = xs.iter().copied().fold(f32::INFINITY, f32::min);
        let max = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let n = xs.len();
        let span = max - min;
        // Порядок распределения — по возрастанию x (stable sort).
        let mut order: Vec<usize> = (0..out.len()).collect();
        order.sort_by(|&a, &b| out[a].1.x.partial_cmp(&out[b].1.x).unwrap());
        for (rank, idx) in order.into_iter().enumerate() {
            out[idx].1.x = f(min, span, n, rank as f32);
        }
    };
    match op {
        AlignOp::Left => {
            let x = xs.iter().copied().fold(f32::INFINITY, f32::min);
            for (_, p) in &mut out {
                p.x = x;
            }
        }
        AlignOp::Right => {
            let x = xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            for (_, p) in &mut out {
                p.x = x;
            }
        }
        AlignOp::Top => {
            let y = ys.iter().copied().fold(f32::INFINITY, f32::min);
            for (_, p) in &mut out {
                p.y = y;
            }
        }
        AlignOp::Bottom => {
            let y = ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            for (_, p) in &mut out {
                p.y = y;
            }
        }
        AlignOp::CenterH => {
            let mean = xs.iter().sum::<f32>() / xs.len() as f32;
            for (_, p) in &mut out {
                p.x = mean;
            }
        }
        AlignOp::CenterV => {
            let mean = ys.iter().sum::<f32>() / ys.len() as f32;
            for (_, p) in &mut out {
                p.y = mean;
            }
        }
        AlignOp::DistributeH => {
            set_x(&mut out, &|min, span, n, rank| {
                min + span * rank / (n - 1) as f32
            });
        }
        AlignOp::DistributeV => {
            let min = ys.iter().copied().fold(f32::INFINITY, f32::min);
            let max = ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let n = ys.len();
            let span = max - min;
            let mut order: Vec<usize> = (0..out.len()).collect();
            order.sort_by(|&a, &b| out[a].1.y.partial_cmp(&out[b].1.y).unwrap());
            for (rank, idx) in order.into_iter().enumerate() {
                out[idx].1.y = min + span * rank as f32 / (n - 1) as f32;
            }
        }
    }
    out
}

/// Раскладка миникарты (SG27b): равномерный масштаб (мм-пиксель на единицу
/// графа) + смещение; содержимое центрируется в рамке с воздухом вокруг,
/// чтобы вьюпорт за край не упирался.
pub(crate) struct MinimapFit {
    /// Мм-пикселей на единицу графа.
    pub(crate) scale: f32,
    /// mm = graph * scale + offset.
    pub(crate) offset: egui::Vec2,
}

pub(crate) fn minimap_fit(bounds: egui::Rect, mm: egui::Rect, pad: f32) -> MinimapFit {
    let inner = mm.shrink(pad);
    // Воздух вокруг содержимого — вьюпорт и точки не прилипают к краю.
    let content = bounds.expand(30.0);
    let scale =
        (inner.width() / content.width().max(1.0)).min(inner.height() / content.height().max(1.0));
    let used = content.size() * scale;
    let center_shift = (inner.size() - used) * 0.5;
    MinimapFit {
        scale,
        offset: inner.min.to_vec2() + center_shift - content.min.to_vec2() * scale,
    }
}

impl MinimapFit {
    pub(crate) fn to_mm(&self, p: egui::Pos2) -> egui::Pos2 {
        p * self.scale + self.offset
    }
}

/// Миникарта холста (Unity SG): точки нод + рамка видимой области; клик
/// центрирует вид на точке, драг тащит вид (пан следующего кадра).
/// Панорамирование вида — не правка графа.
pub(crate) fn draw_minimap(
    ui: &egui::Ui,
    panel: &mut PanelState,
    snarl_rect: egui::Rect,
    t_view: egui::emath::TSTransform,
    node_rects: &HashMap<u64, egui::Rect>,
) {
    let mm = egui::Rect::from_min_size(
        egui::pos2(snarl_rect.right() - 190.0, snarl_rect.bottom() - 130.0),
        egui::vec2(180.0, 120.0),
    )
    .intersect(snarl_rect);
    if !mm.is_positive() {
        return;
    }
    let resp = ui.interact(
        mm,
        ui.id().with("sg_minimap"),
        egui::Sense::click_and_drag(),
    );
    // Rect'ы нод — экранные (final_node_rect); переводим в граф-координаты.
    let nodes: Vec<egui::Rect> = node_rects
        .values()
        .map(|r| egui::Rect::from_min_size(t_view.inverse() * r.min, r.size() / t_view.scaling))
        .collect();
    let mut bounds = egui::Rect::NOTHING;
    for r in &nodes {
        bounds = bounds.union(*r);
    }
    let has_content = bounds.is_positive();
    let fit = has_content.then(|| minimap_fit(bounds, mm, 6.0));
    let painter = ui.painter().with_clip_rect(snarl_rect);
    painter.rect_filled(mm, 5, egui::Color32::from_black_alpha(150));
    painter.rect_stroke(
        mm,
        5,
        if resp.hovered() {
            egui::Stroke::new(1.5, crate::theme::ACCENT)
        } else {
            egui::Stroke::new(1.0, egui::Color32::from_white_alpha(40))
        },
        egui::StrokeKind::Inside,
    );
    let Some(fit) = fit else {
        return;
    };
    for r in &nodes {
        let r_mm = egui::Rect::from_min_size(fit.to_mm(r.min), r.size() * fit.scale);
        painter.rect_filled(r_mm, 1.5, egui::Color32::from_white_alpha(90));
    }
    // Рамка видимой области холста (обратный трансформ её углов).
    let vis = t_view.inverse() * snarl_rect;
    let v_mm = egui::Rect::from_min_size(fit.to_mm(vis.min), vis.size() * fit.scale);
    painter.rect_stroke(
        v_mm,
        2.0,
        egui::Stroke::new(1.5, crate::theme::ACCENT),
        egui::StrokeKind::Inside,
    );
    // Ввод: клик центрирует вид на точке, драг тащит его.
    let to_graph = |p: egui::Pos2| (p.to_vec2() - fit.offset) / fit.scale;
    let delta_graph = if resp.dragged() {
        Some(resp.drag_delta() / fit.scale)
    } else if resp.clicked() {
        let target = resp.interact_pointer_pos().map(to_graph);
        let center_now = to_graph(t_view.inverse() * snarl_rect.center());
        target.map(|t| t - center_now)
    } else {
        None
    };
    if let Some(d) = delta_graph {
        panel.minimap_pan = Some(-d * t_view.scaling);
    }
}

/// Меши главного превью (SG27e) — выбор в оверлее холста.
pub(crate) const PREVIEW_MESHES: &[(&str, graphon_render::mesh::MeshId)] = &[
    ("Сфера", graphon_render::mesh::MeshId::SPHERE),
    ("Плоскость", graphon_render::mesh::MeshId::PLANE),
    ("Куб", graphon_render::mesh::MeshId::CUBE),
];

/// Главное превью материала графа (SG27e, как main preview в Unity SG):
/// живой граф панели (model()) — несохранённые правки видны; ключ несёт
/// счётчик правок (mat_preview_seq) — кадр пересчитывается после каждой
/// правки. Оверлей в правом верхнем углу холста, layout не трогает.
pub(crate) fn draw_mat_preview(
    ui: &mut egui::Ui,
    world: &World,
    panel: &mut PanelState,
    browser: &mut crate::content_browser::Browser,
    previews: &crate::content_browser::PreviewStore,
    snarl_rect: egui::Rect,
) {
    let uid = panel
        .loaded
        .as_deref()
        .filter(|r| !r.is_empty())
        .and_then(|r| world.shader_uid_of(r));
    let Some(uid) = uid else {
        return; // новый несохранённый граф — uid не резолвится
    };
    let w = 172.0;
    let rect = egui::Rect::from_min_size(
        egui::pos2(snarl_rect.right() - w - 8.0, snarl_rect.top() + 8.0),
        egui::vec2(w, 200.0),
    )
    .intersect(snarl_rect);
    if !rect.is_positive() {
        return;
    }
    ui.painter().with_clip_rect(snarl_rect).rect_filled(
        rect,
        6,
        egui::Color32::from_black_alpha(150),
    );
    let mesh = panel.preview_mesh;
    let seq = panel.mat_preview_seq;
    let g = panel.model();
    let request = Some(crate::content_browser::SgPreviewRequest {
        uid,
        key: format!("sgpreview:{uid}:edit:{}:{seq}", mesh.0),
        graph: g,
        mesh,
        overrides: Default::default(),
    });
    // scope_builder (а не allocate_new_ui): не трогаем раскладку холста.
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink(6.0)), |ui| {
        let selected = PREVIEW_MESHES
            .iter()
            .find(|(.., id)| *id == mesh)
            .map(|(l, _)| *l)
            .unwrap_or("?");
        egui::ComboBox::from_id_salt("sg_mat_preview_mesh")
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (label, id) in PREVIEW_MESHES {
                    ui.selectable_value(&mut panel.preview_mesh, *id, *label);
                }
            });
        if let Some((id, pw, ph)) =
            crate::content_browser::preview_tile_id(ui, world, browser, previews, request)
        {
            let (r, _) = ui.allocate_exact_size(egui::vec2(160.0, 160.0), egui::Sense::hover());
            crate::content_browser::paint_image(ui.painter(), r, id, pw, ph);
        } else {
            // Кадр печётся — ячейка под тайл, чтобы оверлей не прыгал.
            ui.allocate_exact_size(egui::vec2(160.0, 160.0), egui::Sense::hover());
        }
    });
}

/// Показ окна из плавающей секции (этап 29): ветка дока рисуется в
/// док-блоке ([`docked_ui`]), здесь — только плавающий режим. Окно с
/// выбором ассета — без загруженного .gsg редактор закрывается.
pub fn show(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &crate::content_browser::PreviewStore,
) {
    if !(session.shader_editor_open && !session.shader_editor_docked) {
        return;
    }
    show_core(ui, world, session, previews, false);
}

/// Ветка дока из док-блока (этап 29): нижний док с холстом snarl.
/// None — не прикреплён (или закрыт) и здесь не рисуется.
pub fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &crate::content_browser::PreviewStore,
) -> Option<egui::Rect> {
    if !(session.shader_editor_open && session.shader_editor_docked) {
        return None;
    }
    show_core(ui, world, session, previews, true)
}

/// Общее ядро: пре-логика загрузки, контейнер (док/окно), пост-логика
/// сохранения и undo. Возвращает прямоугольник панели в доке (для пина
/// открепления).
/// Общий скелет окна SG-панели (R2): плавающее/прикреплённое окно, пин
/// док/ундок, синхронизация open-флага. Тело получает `&mut EditorSession`
/// параметром — chrome и тело не спорят за заёмы сессии. Возвращает
/// прямоугольник показанного окна (для раскладки редактора).
pub(crate) fn sg_window_ui(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    docked: bool,
    title: &str,
    body: impl FnOnce(&mut egui::Ui, &mut EditorSession),
) -> Option<egui::Rect> {
    let mut open = session.shader_editor_open;
    let dock_rect = if docked {
        crate::editor::docked_window_ui(&SHADER_SPEC, ui, true, true, |ui| body(ui, session))
    } else {
        let saved = session.float_rect_of(title);
        let out = crate::editor::floating_window_ui(
            &SHADER_SPEC,
            ui,
            open,
            false,
            title.to_string(),
            saved,
            |ui| body(ui, session),
        );
        open = out.open;
        if out.pin_dock_clicked {
            session.shader_editor_docked = true;
        }
        if !open && session.shader_panel.dirty {
            // Страж закрытия: крестик при несохранённых правках — окно
            // держится открытым до решения модалки (shader_guard_ui).
            session.shader_close_pending = true;
            open = true;
        }
        out.persist_rect
    };
    session.shader_editor_open = open;
    dock_rect
}

/// Migrate the working copy only. Neither this step nor its undo needs an asset write.
pub(crate) fn migrate_texture_draft(session: &mut EditorSession, world: &World) -> usize {
    let panel = &mut session.shader_panel;
    let Some(rel) = panel.loaded.clone().filter(|rel| !rel.is_empty()) else {
        return 0;
    };
    if !panel.can_migrate_texture_draft() {
        return 0;
    }
    // On open/reload the original parsed graph retains even a malformed
    // dangling edge. Do not lose that information in the canvas projection
    // before strict migration validates it. Edited drafts use live wires.
    let mut model = if panel.dirty {
        panel.model()
    } else {
        panel.base.clone().unwrap_or_else(|| panel.model())
    };
    let Ok(before) = model.to_gsg_string() else {
        return 0;
    };
    let old_ids: std::collections::BTreeSet<_> = model
        .nodes
        .iter()
        .chain(model.subgraphs.iter().flat_map(|group| &group.nodes))
        .map(|node| node.id)
        .collect();
    let report = match shader_graph::migrate_legacy_textures(&mut model) {
        Ok(report) => report,
        Err(err) => {
            session.add_toast(
                crate::toast::Kind::Error,
                format!("Текстурные узлы не обновлены: {err}"),
            );
            return 0;
        }
    };
    if let Err(err) = validate_new_literal_sources(world, &model, &old_ids) {
        session.add_toast(
            crate::toast::Kind::Warn,
            format!("Текстурные узлы оставлены без изменений: {err}"),
        );
        return 0;
    }
    let count = report.converted;
    let raw = matches!(panel.kind, SgKind::Free | SgKind::Function);
    for reason in &report.skipped {
        if raw {
            log::info!("Совместимость Free/Function {rel}: {reason}");
        } else {
            log::warn!("Миграция текстур {rel}: {reason}");
        }
    }
    // Raw arrays and unsupported native views remain legitimate operations.
    let skipped_message = report.skipped.first().filter(|_| !raw).map(|reason| {
        format!(
            "Текстурные узлы оставлены без изменений: {}. {reason}",
            report.skipped.len()
        )
    });
    if count == 0 {
        if let Some(message) = skipped_message {
            session.add_toast(crate::toast::Kind::Warn, message);
        }
        return 0;
    }
    let Ok(after) = model.to_gsg_string() else {
        return 0;
    };
    let subgraph = panel.open_subgraph;
    panel.replace_model(model);
    if let Some(subgraph) = subgraph {
        panel.enter_subgraph(subgraph);
    }
    panel.texture_migration_notice = count;
    panel.mat_preview_seq += 1;
    session.push_shader_graph_migration(rel, before, after);
    if let Some(message) = skipped_message {
        session.add_toast(crate::toast::Kind::Warn, message);
    }
    count
}

/// The graph-only migration cannot prove that a newly extracted asset can be
/// loaded in the old role. Validate all added literal producers before changing
/// the draft, without reimporting textures or modifying sidecars.
fn validate_new_literal_sources(
    world: &World,
    graph: &ShaderGraph,
    old_ids: &std::collections::BTreeSet<u64>,
) -> Result<(), String> {
    let mut checked = std::collections::BTreeSet::new();
    for node in graph
        .nodes
        .iter()
        .chain(graph.subgraphs.iter().flat_map(|group| &group.nodes))
    {
        let SgNodeKind::TextureAsset2D { path, role } = &node.kind else {
            continue;
        };
        let data = *role == shader_graph::SgTextureObj::MaterialData;
        if old_ids.contains(&node.id) || !checked.insert((path.as_str(), data)) {
            continue;
        }
        let library = if data {
            &world.textures_data
        } else {
            &world.textures
        };
        if let Some(id) = library.id_of(path) {
            if !library.asset(id as usize).is_material_texture_2d() {
                return Err(format!("{path}: прежний ресурс не является Texture 2D"));
            }
            // Residency alone is not proof: a missing source in today's VRAM
            // may turn into a different fallback after restarting the editor.
        }
        if path == "procedural:soft" && !data {
            continue;
        }
        let resolved = crate::gltf::resolve_asset_path(path);
        if !resolved.is_file() {
            if crate::texture_import::has_persistent_material_runtime_2d(path, &resolved) {
                continue;
            }
            return Err(format!(
                "{path}: исходная текстура и пригодный runtime не найдены"
            ));
        }
        // Use the importer's own decoders, but not its cooking or registration
        // path. Unsupported and malformed literals retain their old fallback.
        let extension = resolved
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let valid = if extension == "ggrass" {
            crate::grass_ga::read(path, &resolved).is_ok_and(|asset| asset.is_material_texture_2d())
        } else if crate::texture_import::SOURCE_EXTS.contains(&extension.as_str()) {
            crate::texture_import::decode_source(&resolved).is_ok()
        } else {
            // Legacy nonstandard-extension import is PNG-only.
            crate::gltf::load_png_rgba(&resolved.to_string_lossy()).is_ok()
        };
        if !valid {
            return Err(format!("{path}: исходная Texture 2D не декодируется"));
        }
    }
    Ok(())
}

pub(crate) fn show_core(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &crate::content_browser::PreviewStore,
    docked: bool,
) -> Option<egui::Rect> {
    let Some(rel) = session.shader_editing.clone() else {
        session.shader_editor_open = false;
        return None;
    };
    // Материал-ассет (.gmat, SG22i): отдельное ядро — редактор материала
    // (параметры/текстуры/PBR), как Material Editor в UE по двойному клику.
    if rel.ends_with(".gmat") {
        return show_material_core(ui, world, session, docked, &rel);
    }
    if rel.is_empty() {
        session.shader_panel.ensure_blank();
    } else {
        let panel = &mut session.shader_panel;
        let opening = panel.loaded.as_deref() != Some(&rel) && panel.fn_drill.is_empty();
        let previous_mtime = panel.loaded_mtime;
        let opened = panel.ensure_loaded(&rel);
        // SG24c: внешняя смена .gsg — раньше «Сохранить»: чистый snarl
        // перечитывается, правки пользователя дают конфликт с решением.
        panel.check_external();
        if opening || previous_mtime != panel.loaded_mtime {
            if let Some(graph) = &panel.base {
                world.autoload_fn_deps(graph, &rel);
            }
        }
        // A clean external reload introduces another old file snapshot just
        // like opening it. Never re-run after Undo, or on a dirty conflict.
        let refreshed = !opening && !panel.conflict && previous_mtime != panel.loaded_mtime;
        if (opening && opened) || refreshed {
            migrate_texture_draft(session, world);
        }
    }
    let title = format!(
        "{} — {}",
        crate::editor::WIN_SHADER_GRAPH,
        session.shader_panel.name
    );
    // Снимок «до» кадра — на случай структурной правки в нём.
    let before = session
        .shader_panel
        .model()
        .to_gsg_string()
        .unwrap_or_default();
    let mut changed = false;
    let mut save_requested = false;
    session.shader_panel.separate_undo_step = false;
    session.shader_panel.blackboard.draft_step = false;

    let loaded_before_body = session.shader_panel.loaded.clone();
    let drill_before_body = session.shader_panel.fn_drill.len();
    let dock_rect = sg_window_ui(ui, session, docked, &title, |ui, session| {
        body_ui(
            ui,
            world,
            &mut session.shader_panel,
            &mut session.browser,
            previews,
            &mut changed,
            &mut save_requested,
        )
    });
    if !docked {
        if let Some(rect) = dock_rect {
            session.capture_float_rect(&title, rect);
        }
    } else {
        // DnD из браузера: drop_payload сверяет релиз с этим rect (панель
        // рисуется ниже браузера — важен rect прошлого кадра, см.
        // sg_canvas_surface в content_browser).
        session.shader_panel.dock_rect = dock_rect;
    }
    if save_requested {
        save_open_graph(session, previews, world);
    }
    if changed && session.shader_editor_open {
        // SG24c: правка панели — аргумент для конфликта при внешней смене.
        session.shader_panel.dirty = true;
        // SG27e: главное превью материала пересчитывается по счётчику правок.
        session.shader_panel.mat_preview_seq += 1;
        let after = session
            .shader_panel
            .model()
            .to_gsg_string()
            .unwrap_or_default();
        if before != after {
            // В drill-down .gsf команда принадлежит активному телу функции,
            // а не вызывающему .gsg из session.shader_editing.
            let edited_rel = session
                .shader_panel
                .loaded
                .clone()
                .unwrap_or_else(|| rel.clone());
            if session.shader_panel.blackboard.draft_step {
                session.push_shader_graph_draft_step(
                    edited_rel,
                    before,
                    after,
                    "Правка Blackboard",
                );
            } else if session.shader_panel.separate_undo_step {
                session.push_shader_graph_step(edited_rel, before, after);
            } else {
                session.push_shader_graph(edited_rel, before, after);
            }
        }
    }
    let entered_function = session.shader_panel.fn_drill.len() > drill_before_body
        && session.shader_panel.loaded != loaded_before_body
        && session.shader_panel.kind == SgKind::Function
        && !session.shader_panel.dirty;
    if std::mem::take(&mut session.shader_panel.texture_migrate_requested) || entered_function {
        migrate_texture_draft(session, world);
    }
    dock_rect
}

/// Режим материала (.gmat, SG22i): рабочая копия берётся из мира каждый
/// кадр, правки пишутся в ассет сразу (файл + мир + undo — цикл
/// `save_material_asset` инспектора, 43). Двойной клик в браузере.
pub(crate) fn show_material_core(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    docked: bool,
    rel: &str,
) -> Option<egui::Rect> {
    let uid = match world.material_asset_uid_of(rel) {
        Some(u) => Some(u),
        None => world.load_material_asset(rel).ok(),
    };
    let Some(uid) = uid.filter(|u| world.materials.contains_key(u)) else {
        log::warn!("материал «{rel}»: не читается");
        session.shader_editing = None;
        return None;
    };
    let mut mat = world.materials[&uid].clone();
    let name = mat.name.clone();
    let parent_rel = mat
        .shader
        .as_ref()
        .map(|g| world.assets.path_of(g.uid).unwrap_or(&g.path).to_owned())
        .unwrap_or_default();

    let mut open_parent = false;
    let title = format!("{} — {} (материал)", crate::editor::WIN_SHADER_GRAPH, name);
    let dock_rect = sg_window_ui(ui, session, docked, &title, |ui, session| {
        material_body_ui(ui, world, session, rel, &mut mat, &mut open_parent)
    });
    if open_parent && !parent_rel.is_empty() {
        // Граф материала — в редакторе графа (SG22h: живой список
        // параметров в этом окне материала).
        session.shader_editing = Some(parent_rel);
    }
    dock_rect
}

/// Тело режима материала: шапка (шейдер + «Открыть граф»), параметры
/// графа (оверрайды материала «•»/сброс), слоты текстур, PBR-строки.
pub(crate) fn material_body_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
    mat: &mut crate::graphon_material::GraphonMaterial,
    open_parent: &mut bool,
) {
    // Шапка (Unity-инспектор материала): пикер шейдера — «(нет)» =
    // встроенный PBR; смена сохраняется сразу (цикл 43, как в инспекторе).
    let mut picked: Option<Option<String>> = None;
    ui.horizontal_wrapped(|ui| {
        crate::content_browser::reveal_graph_button(ui, Some(rel));
        ui.label("Шейдер:");
        let shaders = [
            crate::content_browser::AssetKind::ShaderGraph,
            crate::content_browser::AssetKind::ShaderCode,
        ];
        let (choice, _) = crate::editor::inspector::material_ref_pick_ui(
            ui,
            egui::Id::new(("mat_win_shader_pick", rel)),
            &shaders,
            &world.assets,
            mat.shader.as_ref(),
            |s| crate::sg_blackboard::clip_middle(s, 42),
        );
        match choice {
            crate::editor::inspector::PickChange::Assign(p) => picked = Some(Some(p)),
            crate::editor::inspector::PickChange::Clear => picked = Some(None),
            crate::editor::inspector::PickChange::None => {}
        }
        if mat.shader.is_some() {
            if ui.button("Открыть граф →").clicked() {
                *open_parent = true;
            }
        } else {
            ui.weak("(дефолтная PBR)");
        }
    });
    if let Some(new_shader) = picked {
        mat.shader = new_shader.map(|path| crate::scene::GesRef { uid: 0, path });
        crate::editor::inspector::save_material_asset(world, session, rel, mat.clone());
    }
    ui.separator();

    // Параметры графа шейдера материала.
    let shader_uid = mat.shader.as_ref().and_then(|g| {
        if g.uid != 0 && world.shader_graphs.contains_key(&g.uid) {
            Some(g.uid)
        } else {
            world.shader_uid_of(&g.path)
        }
    });
    let root_uid = shader_uid;
    // Класс графа проверяется по типу материала, как и в рендерере.
    if let Some(r) = root_uid {
        if let Some(kind) = world.shader_kind_of(r) {
            if !world.graph_applies(r, mat.transparent) {
                ui.colored_label(
                    crate::sg_blackboard::WARN_ORANGE,
                    format!(
                        "Граф не применяется: класс {kind:?} не подходит под прозрачность материала (рендер даст встроенный PBR)"
                    ),
                )
                .on_hover_text(
                    "Surface-графы рисуют непрозрачные поверхности, Glass — прозрачные. Назначенный материал определяет тип поверхности независимо от старого флага меша.",
                );
            }
        }
    }
    let graph_params: Vec<_> = root_uid
        .and_then(|r| world.shader_graphs.get(&r))
        .map(|g| g.params.iter().filter(|p| p.exposed).cloned().collect())
        .unwrap_or_default();
    if !graph_params.is_empty() {
        ui.strong("Параметры графа");
        let mut dirty_params = false;
        for p in &graph_params {
            let overridden = mat.sg_params.contains_key(&p.name);
            // Keyword форсит true на резолве — редактор значения бессилен
            // (любая правка молча перекроется); рисуем задизейбленный
            // флажок и тег, редактирование — через список Keywords ниже.
            let keyworded = p.is_static
                && mat.keywords.contains(&p.name)
                && matches!(p.default, shader_graph::SgParamValue::Bool(_));
            let mut value = mat
                .sg_params
                .get(&p.name)
                .cloned()
                .unwrap_or_else(|| p.default.clone());
            ui.horizontal(|ui| {
                ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
                ui.label(&p.name);
                // SG22b: общий редактор значений (все типы + слайдер).
                if keyworded {
                    let mut on = true;
                    ui.add_enabled(false, egui::Checkbox::without_text(&mut on))
                        .on_hover_text(
                            "Включён keyword’ом материала: значение форсится в true при резолве, у материала свой вариант пайплайнов. Снимите keyword в списке ниже, чтобы редактировать.",
                        );
                    ui.weak("keyword");
                } else if crate::sg_blackboard::param_value_ui(
                    ui,
                    egui::Id::new("gmat_param").with(&p.name),
                    &mut value,
                    Some(world),
                    p.range,
                    false,
                    p.options.as_deref(),
                    false,
                ) {
                    mat.sg_params.insert(p.name.clone(), value);
                    dirty_params = true;
                }
                if overridden && !keyworded && ui.small_button("сброс").clicked() {
                    mat.sg_params.remove(&p.name);
                    dirty_params = true;
                }
                // Propagate-вверх (Unity Apply to Parent): значение уезжает
                // родителю материала (.gsg — дефолт параметра), локальный
                // оверрайд снимается.
                if overridden && !keyworded {
                    let parent_rel = mat
                        .shader
                        .as_ref()
                        .map(|g| g.path.clone())
                        .unwrap_or_default();
                    if let Some(v) = mat.sg_params.get(&p.name).cloned() {
                        if ui
                            .small_button("↑")
                            .on_hover_text(
                                "Применить к родителю — значение уедет вверх, оверрайд снимется",
                            )
                            .clicked()
                        {
                            match propagate_param_up(world, session, None, &parent_rel, &p.name, v)
                            {
                                Ok(()) => {
                                    mat.sg_params.remove(&p.name);
                                    dirty_params = true;
                                }
                                Err(e) => {
                                    log::warn!("пропагейт «{}»: {e}", p.name);
                                    session.add_toast(
                                        crate::toast::Kind::Error,
                                        format!("Пропагейт: {e}"),
                                    );
                                }
                            }
                        }
                    }
                }
            });
        }
        if dirty_params {
            crate::editor::inspector::save_material_asset(world, session, rel, mat.clone());
        }
        ui.separator();
    }

    // Keywords (аналог [Toggle]/multi_compile у Unity): форсируют true у
    // статических булевых параметров графа с этими именами; набор keywords
    // выбирает вариант пайплайнов (statics_key). Гейт — назначен шейдер.
    if mat.shader.is_some() {
        ui.horizontal(|ui| {
            ui.strong("Keywords");
            ui.weak("(форсируют стат-bool графа)").on_hover_text(
                "Аналог [Toggle]/multi_compile в Unity: каждый keyword принудительно включает статический булев параметр графа с тем же именем. Разные наборы — разные варианты пайплайнов; значение в таблице выше при этом блокируется.",
            );
        });
        let mut removed: Option<String> = None;
        for kw in mat.keywords.iter() {
            ui.horizontal(|ui| {
                ui.label(format!("«{kw}»"));
                if ui
                    .small_button("✕")
                    .on_hover_text("Убрать keyword")
                    .clicked()
                {
                    removed = Some(kw.clone());
                }
            });
        }
        let kw_removed = removed.is_some();
        if let Some(kw) = removed {
            mat.keywords.remove(&kw);
        }
        // Ввод нового keyword'а — буфер в памяти egui (паттерн тегов проекта).
        let buf_id = egui::Id::new(("mat_keywords_add", rel));
        let mut buf = ui
            .ctx()
            .data_mut(|d| d.get_temp::<String>(buf_id).unwrap_or_default());
        let mut added: Option<String> = None;
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut buf)
                    .id(buf_id)
                    .desired_width(160.0)
                    .hint_text("имя стат-bool"),
            );
            let submit = ui.button("＋").clicked()
                || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            if submit && !buf.trim().is_empty() {
                added = Some(buf.trim().to_string());
            }
        });
        let kw_added = added.is_some();
        match added {
            Some(kw) => {
                mat.keywords.insert(kw);
                ui.ctx()
                    .data_mut(|d| d.insert_temp::<String>(buf_id, String::new()));
            }
            None => {
                ui.ctx().data_mut(|d| d.insert_temp::<String>(buf_id, buf));
            }
        }
        if kw_removed || kw_added {
            crate::editor::inspector::save_material_asset(world, session, rel, mat.clone());
        }
        ui.separator();
    }

    // Текстуры и PBR — те же строки, что в инспекторе (43/44d). Гейт: при
    // назначенном шейдере графа PBR/карты/тесс ассета мёртвы (рендер идёт
    // по графу) — живые тип поверхности, срез альфы и рендер-путь
    // (forward-пасс поддерживает SG-материалы, hashed-срез честает
    // params6.y и в графовых вариантах mesh.wgsl/sg_shadow).
    let has_shader = mat
        .shader
        .as_ref()
        .is_some_and(|g| g.uid != 0 || !g.path.is_empty());
    if matches!(root_uid.and_then(|id| world.shader_kind_of(id)), Some(SgKind::Surface | SgKind::Glass)) {
        if let Some(material) = world.material_asset_uid_of(rel) {
            crate::editor::inspector::planar_material_row(ui, world, session, material);
        }
    }
    let mut dirty = crate::editor::inspector::surface_type_row_ui(ui, &mut mat.transparent);
    dirty |=
        crate::editor::inspector::glass_depth_row_ui(ui, mat.transparent, &mut mat.glass_depth);
    if mat.transparent && root_uid.and_then(|uid| world.shader_kind_of(uid)) == Some(SgKind::Glass)
    {
        dirty |= crate::editor::inspector::drag_f32_dec(ui, "IOR", &mut mat.ior, 0.01);
    }
    dirty |= crate::editor::inspector::pbr_cull_row_ui(
        ui,
        !mat.transparent && !has_shader,
        &mut mat.cull,
    );
    dirty |= crate::editor::inspector::alpha_clip_rows_ui(ui, &mut mat.alpha_cutoff);
    dirty |= crate::editor::inspector::render_path_rows_ui(
        ui,
        &mut mat.forward,
        &mut mat.alpha_hashed,
        &mut mat.fade_distance,
        mat.alpha_cutoff > 0.0,
    );
    if has_shader {
        ui.weak("Тесселяция недоступна: назначен шейдер-граф");
    } else {
        dirty |= crate::editor::inspector::tess_rows_ui(ui, &mut mat.tess);
        dirty |= crate::editor::inspector::gmat_texture_rows_ui(ui, world, session, mat);
        dirty |= crate::editor::inspector::gmat_pbr_rows_ui(ui, mat);
    }
    if dirty {
        crate::editor::inspector::save_material_asset(world, session, rel, mat.clone());
    }
}

/// Propagate-вверх оверрайда параметра (Unity «Apply to Parent»): значение
/// уезжает в корневой .gsg (в default параметра — меняет дефолт для ВСЕХ
/// материалов графа). Локальный оверрайд вызывающий снимает сам после Ok.
pub(crate) fn propagate_param_up(
    world: &mut World,
    session: &mut EditorSession,
    previews: Option<&crate::content_browser::PreviewStore>,
    parent_rel: &str,
    key: &str,
    value: graphon_render::shader_graph::SgParamValue,
) -> Result<(), String> {
    // Корневой граф: значение становится дефолтом параметра. Смена дефолта
    // — данные, не структура: генерация WGSL не меняется, валидация панели
    // не нужна.
    let uid = world
        .shader_uid_of(parent_rel)
        .ok_or_else(|| format!("граф {parent_rel} не в мире"))?;
    let mut g = world
        .shader_graphs
        .get(&uid)
        .cloned()
        .ok_or_else(|| format!("граф {parent_rel} не в мире"))?;
    let param = g
        .params
        .iter_mut()
        .find(|p| p.name == key)
        .ok_or_else(|| format!("параметр «{key}» не найден в {parent_rel}"))?;
    param.default = value;
    let rel = parent_rel.to_string();
    let after = g.to_gsg_string().map_err(|e| format!("{rel}: {e}"))?;
    let path = crate::gltf::resolve_asset_path(&rel);
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    if after != before {
        std::fs::write(&path, &after).map_err(|e| format!("запись {rel}: {e}"))?;
        world.load_shader_graph(&rel).map_err(|e| e.to_string())?;
        session.push_shader_graph(rel, before, after);
        // Превью графа протухло (как в save_open_graph).
        let pk = format!("sgpreview:{uid}");
        session.browser.thumbs.remove(&pk);
        session.browser.pending_previews.remove(&pk);
        if let Some(pv) = previews {
            crate::content_browser::previews_lock(pv).remove(&pk);
        }
    }
    Ok(())
}

/// Тело редактора — общее для дока и плавающего окна (этап 29).
/// Раскладка как в UE Material Editor + Unity Shader Graph: колонка
/// «Детали» слева (тоггл), холст по центру, «Blackboard» справа (SG22b,
/// тоггл) — вместо блока «Параметры» над холстом.
/// Вставить ноду-рерут в разрыв провода (даблклик по соединению):
/// провод out→in переподключается через «Перенаправить» в точке g
/// (координаты графа). None — провода не было.
pub(crate) fn insert_reroute_in_wire(
    snarl: &mut Snarl<SgNode>,
    next_id: u64,
    out: egui_snarl::OutPinId,
    inp: egui_snarl::InPinId,
    g: egui::Pos2,
) -> Option<u64> {
    if !snarl.disconnect(out, inp) {
        return None;
    }
    let node = SgNode::new(next_id, [g.x - 9.0, g.y - 9.0], SgNodeKind::Reroute);
    let nid = snarl.insert_node(g, node);
    let _ = snarl.connect(
        out,
        egui_snarl::InPinId {
            node: nid,
            input: 0,
        },
    );
    let _ = snarl.connect(
        egui_snarl::OutPinId {
            node: nid,
            output: 0,
        },
        inp,
    );
    Some(next_id)
}

/// Расстояние точки до отрезка (хит-тест провода по хорде).
pub(crate) fn dist_to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 == 0.0 {
        return (p - a).length();
    }
    let t = (((p - a).dot(ab) / len2).clamp(0.0, 1.0)) as f32;
    (a + ab * t).distance(p)
}

/// Маленький треугольник-шеврон (кнопки сворачивания превью, стиль шапки).
pub(crate) fn paint_chevron(ui: &mut egui::Ui, rect: egui::Rect, up: bool, hovered: bool) {
    let c = rect.center();
    let pts = if up {
        // ▲ (свернуть превью)
        vec![
            egui::pos2(c.x - 3.5, c.y + 1.5),
            egui::pos2(c.x + 3.5, c.y + 1.5),
            egui::pos2(c.x, c.y - 2.5),
        ]
    } else {
        // ▼ (вернуть превью)
        vec![
            egui::pos2(c.x - 3.5, c.y - 1.5),
            egui::pos2(c.x + 3.5, c.y - 1.5),
            egui::pos2(c.x, c.y + 2.5),
        ]
    };
    let color = if hovered {
        egui::Color32::WHITE
    } else {
        egui::Color32::from_white_alpha(170)
    };
    ui.painter()
        .add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
}

#[derive(Clone, Copy)]
pub(crate) enum NodeAction {
    Copy,
    Paste,
    Duplicate,
    DuplicateAtCursor,
    Cut,
    Delete,
}

/// Без текстового фокуса редактор фильтрует Key до run_ui. Принимаем
/// команды из диспетчера до обработки гизмо и выделения сцены.
pub(crate) fn queue_node_shortcut(
    session: &mut EditorSession,
    ctx: &egui::Context,
    chord: Chord,
    action: Option<EditorAction>,
) -> bool {
    use winit::keyboard::KeyCode;

    if !session.visible || !session.shader_editor_open || session.shader_editing.is_none() {
        return false;
    }
    let panel = &mut session.shader_panel;
    let frame = ctx.cumulative_frame_nr();
    if panel.shortcut_frame != Some(frame) || ctx.egui_wants_keyboard_input() {
        return false;
    }
    let command = match action {
        None | Some(EditorAction::Duplicate)
            if chord == Chord::key(KeyCode::KeyD, false, true, false) =>
        {
            NodeAction::DuplicateAtCursor
        }
        Some(EditorAction::Copy) => NodeAction::Copy,
        Some(EditorAction::Paste) => NodeAction::Paste,
        Some(EditorAction::Duplicate) => NodeAction::Duplicate,
        Some(EditorAction::DeleteSelected) => NodeAction::Delete,
        Some(EditorAction::GizmoToggleLocal) | None
            if chord == Chord::key(KeyCode::KeyX, chord.ctrl, false, false) =>
        {
            NodeAction::Cut
        }
        _ => return false,
    };
    panel.pending_node_action = Some((frame, command));
    true
}

fn clipboard_buttons(ui: &mut egui::Ui, panel: &PanelState) -> Option<NodeAction> {
    let can_copy = panel.copyable_selection().next().is_some();
    let select_hint = "Выделите узлы на холсте. Выходы графа и подграфы не копируются.";
    let copy = ui
        .add_enabled(can_copy, egui::Button::new("Копировать"))
        .on_hover_text("Скопировать выделенные узлы и связи между ними (Ctrl+C)")
        .on_disabled_hover_text(select_hint);
    let clipboard = panel.clipboard.as_ref();
    let paste_label = clipboard.map_or_else(
        || "Вставить".to_owned(),
        |cb| format!("Вставить ({})", cb.nodes.len()),
    );
    let paste = ui
        .add_enabled(panel.can_paste(), egui::Button::new(paste_label))
        .on_hover_text("Вставить скопированные узлы со смещением (Ctrl+V)")
        .on_disabled_hover_text(if clipboard.is_some() {
            "Скопированные узлы относятся к другому типу графа"
        } else {
            "Сначала скопируйте узлы в шейдер-графе"
        });
    let duplicate = ui
        .add_enabled(can_copy, egui::Button::new("Дублировать"))
        .on_hover_text("Создать копию выделенных узлов рядом, сохранив буфер обмена (Ctrl+D). Shift+D на холсте создаёт копию под курсором")
        .on_disabled_hover_text(select_hint);
    if copy.clicked() {
        Some(NodeAction::Copy)
    } else if paste.clicked() {
        Some(NodeAction::Paste)
    } else if duplicate.clicked() {
        Some(NodeAction::Duplicate)
    } else {
        None
    }
}

pub(crate) fn body_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    browser: &mut crate::content_browser::Browser,
    previews: &crate::content_browser::PreviewStore,
    changed: &mut bool,
    save_requested: &mut bool,
) {
    // SG10c: вход в подграф — крошка с возвратом (правки кадра пишутся
    // в запись через model()).
    if let Some(sub) = panel.open_subgraph {
        let name = panel
            .base
            .as_ref()
            .and_then(|b| b.subgraphs.iter().find(|r| r.id == sub))
            .map(|r| r.name.clone())
            .unwrap_or_else(|| "?".into());
        ui.horizontal(|ui| {
            if ui.button("← Основной граф").clicked() {
                panel.exit_subgraph();
            }
            ui.label(format!("▣ подграф «{name}»"));
        });
        ui.separator();
    }
    // Drill-down функции (волна .gsf-2): крошки по стеку — исходный граф
    // и промежуточные тела .gsf; клик возвращает на уровень. Кадр-снапшот
    // восстанавливается вместе с dirty/mtime.
    if !panel.fn_drill.is_empty() {
        // Копия подписей: клик мутабельно заимствует панель поверх итерации.
        let crumbs: Vec<String> = panel.fn_drill.iter().map(|f| f.name.clone()).collect();
        ui.horizontal(|ui| {
            for (i, name) in crumbs.iter().enumerate() {
                if ui
                    .small_button(name.as_str())
                    .on_hover_text("вернуться в этот граф")
                    .clicked()
                {
                    panel.exit_function_to(i);
                }
                ui.label("›");
            }
            ui.strong(panel.name.clone());
            ui.weak("— тело функции");
        });
        ui.separator();
    }
    let mut node_action = None;
    ui.horizontal_wrapped(|ui| {
        ui.label("Имя:");
        if ui.text_edit_singleline(&mut panel.name).changed() {
            *changed = true;
        }
        ui.separator();
        if ui.button("Сохранить (Ctrl+S)").clicked() {
            *save_requested = true;
        }
        crate::content_browser::reveal_graph_button(ui, panel.loaded.as_deref());
        ui.separator();
        node_action = clipboard_buttons(ui, panel);
        ui.separator();
        // Как в Behavior Graph: ≥2 выделенных раскладываются отдельно,
        // остальные ноды остаются на месте. Хоткей обрабатывается на холсте.
        let selected =
            egui_snarl::ui::get_selected_nodes(ui.make_persistent_id("shader_graph"), ui.ctx());
        let sel_count = selected.len();
        if ui
            .button("Упорядочить")
            .on_hover_text(if sel_count >= 2 {
                format!(
                    "Автоматически разложить выделенные ноды ({sel_count}) по слоям (Ctrl+Shift+A)"
                )
            } else {
                "Автоматически разложить ноды по слоям (слева направо, Ctrl+Shift+A)".to_owned()
            })
            .clicked()
        {
            let subset = (sel_count >= 2).then_some(selected.as_slice());
            if arrange_panel(panel, ui, subset) {
                panel.separate_undo_step = true;
                *changed = true;
            }
        }
        // SG24c: файл меняли снаружи при несохранённых правках — выбор за
        // пользователем; сохранение оставляет версию панели.
        if panel.conflict {
            ui.colored_label(
                crate::sg_blackboard::ERROR_RED,
                "файл изменён снаружи при несохранённых правках",
            );
            if ui
                .button("Перечитать с диска")
                .on_hover_text("отбросить правки панели и загрузить файл (правки будут потеряны)")
                .clicked()
            {
                panel.reload();
                // The user explicitly chose the external snapshot. Convert its
                // compatible nodes in a separate undoable draft action.
                panel.texture_migrate_requested = !panel.conflict;
            }
        }
        ui.toggle_value(&mut panel.details_open, "Детали")
            .on_hover_text("Панель свойств выделенной ноды (как Details в Unreal)");
        if ui
            .toggle_value(&mut panel.blackboard_open, "Параметры")
            .on_hover_text("Blackboard: Properties и Keywords / Static Parameters")
            .changed()
            && panel.blackboard_open
        {
            panel.stage_io_open = false;
        }
        if ui
            .toggle_value(&mut panel.stage_io_open, "Входы/выходы")
            .on_hover_text("Интерфейс шейдера, включая стадии и сигнатуру функции")
            .changed()
            && panel.stage_io_open
        {
            panel.blackboard_open = false;
        }
        if panel.can_migrate_texture_draft() {
            if ui
                .button("Обновить текстурные ноды")
                .on_hover_text("Обновляет совместимые узлы в рабочей копии .gsg/.gsf; остальные остаются редактируемыми")
                .clicked()
            {
                panel.texture_migrate_requested = true;
            }
        }
        if panel.texture_migration_notice > 0 && panel.dirty {
            ui.weak(format!(
                "Текстурные узлы обновлены: {} · не сохранено",
                panel.texture_migration_notice
            ));
        }
        ui.toggle_value(&mut panel.palette_open, "Ноды")
            .on_hover_text(
                "Палитра нод: клик — добавить в центре холста, перетаскивание — в точку дропа",
            );
        ui.toggle_value(&mut panel.previews_on, "Превью")
            .on_hover_text(
                "Миниатюра выхода каждой ноды в её теле (как в Unreal/Unity). \
             Ноды с движковыми входами (кадр, солнце, экран) — штриховка",
            );
        ui.toggle_value(&mut panel.minimap_on, "Миникарта")
            .on_hover_text("Обзорная карта холста с рамкой видимой области (как в Unity SG)");
        ui.toggle_value(&mut panel.mat_preview_on, "Материал")
            .on_hover_text(
                "Главное превью материала графа (как main preview в Unity SG): \
                 тайл в углу холста, меш — сфера/плоскость/куб",
            );
        ui.toggle_value(&mut panel.wgsl_open, "WGSL");
        if ui
            .button("Экспорт в .wgsl")
            .on_hover_text("Сохранить сгенерированный WGSL рядом с .gsg (SG14: цикл граф ↔ код)")
            .clicked()
        {
            match export_wgsl(panel, world) {
                Ok(rel) => log::info!("экспорт: {rel}"),
                Err(e) => log::warn!("{e}"),
            }
        }
    });
    // Превью compute-графа (П.2): dispatch в 256² по хэшу кода — правка
    // графа меняет хэш и даёт перерендер. Движковые ресурсы честно
    // отказывают (причина в логе), тайл просто не показывается.
    if panel
        .base
        .as_ref()
        .is_some_and(|g| g.kind == SgKind::Free && g.entry_workgroup[0] > 0)
    {
        let fns = fn_graphs(world);
        let (src, gen_err) = panel.generated_with(&fns);
        if gen_err.is_none() {
            let uid = panel
                .loaded
                .as_deref()
                .and_then(|rel| world.shader_uid_of(rel));
            if let Some(uid) = uid {
                let request = crate::content_browser::SgComputePreviewRequest {
                    uid,
                    key: format!(
                        "sgcompute:{uid}:{:x}",
                        graphon_render::hash::fnv1a(src.as_bytes())
                    ),
                    graph: panel.model(),
                };
                if let Some((id, w, h)) = crate::content_browser::compute_preview_tile_id(
                    ui,
                    browser,
                    previews,
                    Some(request),
                ) {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(160.0, 160.0), egui::Sense::hover());
                    crate::content_browser::paint_image(ui.painter(), rect, id, w, h);
                }
            }
        }
    }
    if panel.wgsl_open {
        let (src, err) = PanelState::source_in_world(&panel.model(), world, SourceMode::Preview);
        egui::ScrollArea::vertical()
            .max_height(180.0)
            .show(ui, |ui| {
                ui.monospace(egui::RichText::new(src).small());
            });
        if let Some(e) = err {
            ui.colored_label(crate::sg_blackboard::ERROR_RED, e);
        }
        ui.separator();
    }
    ui.horizontal_top(|ui| {
        // ScrollArea-колонки обязаны быть vertical с явными ширинами и
        // внутренним ui.vertical — иначе содержимое ложится в одну строку
        // (поймано смоуком и пробом раскладки; max_width обязателен: длинные
        // подписи иначе растянут колонку и сдавят холст).
        if panel.details_open {
            let width = crate::sg_details::DETAILS_WIDTH;
            egui::ScrollArea::vertical()
                .id_salt("sg_details")
                .min_scrolled_width(width)
                .max_width(width)
                .show(ui, |ui| {
                    ui.set_min_width(width - 8.0);
                    ui.set_max_width(width - 8.0);
                    ui.vertical(|ui| {
                        crate::sg_details::details_ui(ui, world, panel, changed);
                    });
                });
            ui.separator();
        }
        // Холст не должен съедать всю строку: когда открыты колонки справа
        // (Blackboard, палитра «Ноды»), оставляем им место. Резерв — не
        // только ширина колонок: сепаратор + межвиджетные отступы egui
        // добавляют ~12–16 px, и если их не учесть, контент каждый кадр на
        // пару пикселей шире окна — окно дорастает, снarl снова заполняет
        // «доступное» — петля бесконечного растягивания вправо (поймано
        // пробом 8 кадров, +6 px/кадр). Щедрый запас возвращает устойчивую
        // точку покоя.
        let properties_or_interface = panel.blackboard_open || panel.stage_io_open;
        let right_w = if properties_or_interface {
            crate::sg_blackboard::BLACKBOARD_WIDTH
        } else {
            0.0
        } + if panel.palette_open {
            crate::sg_palette::PALETTE_WIDTH
        } else {
            0.0
        };
        // Каждая правая колонка после холста добавляет свой сепаратор с
        // отступами (~14–17 px): слак -24 покрывал один, вторая колонка
        // требует ещё столько же (иначе снова петля роста).
        let slack = if properties_or_interface && panel.palette_open {
            48.0
        } else {
            24.0
        };
        ui.vertical(|ui| {
            if right_w > 0.0 {
                ui.set_max_width((ui.available_width() - right_w - slack).max(220.0));
            }
            snarl_ui(ui, world, panel, browser, previews, changed, node_action);
        });
        if properties_or_interface {
            ui.separator();
            let width = crate::sg_blackboard::BLACKBOARD_WIDTH;
            egui::ScrollArea::vertical()
                .id_salt("sg_blackboard")
                .min_scrolled_width(width)
                .max_width(width)
                .show(ui, |ui| {
                    ui.set_min_width(width - 8.0);
                    ui.set_max_width(width - 8.0);
                    ui.vertical(|ui| {
                        if panel.stage_io_open {
                            crate::sg_blackboard::graph_interface_ui(ui, panel, changed);
                        } else {
                            crate::sg_blackboard::blackboard_ui(ui, world, panel, changed);
                        }
                    });
                });
        }
        if panel.palette_open {
            ui.separator();
            let width = crate::sg_palette::PALETTE_WIDTH;
            egui::ScrollArea::vertical()
                .id_salt("sg_palette")
                .min_scrolled_width(width)
                .max_width(width)
                .show(ui, |ui| {
                    ui.set_min_width(width - 8.0);
                    ui.set_max_width(width - 8.0);
                    ui.vertical(|ui| {
                        crate::sg_palette::palette_ui(
                            ui,
                            world,
                            panel,
                            &mut browser.settings,
                            changed,
                        );
                    });
                });
        }
    });
}

/// Ctrl+Shift+A принадлежит только верхнему граф-холсту под указателем и не
/// перехватывает ввод в текстовых полях. Общий gate behavior/shader панелей.
pub(crate) fn arrange_hotkey(ui: &egui::Ui, canvas_rect: egui::Rect) -> bool {
    if ui.ctx().egui_wants_keyboard_input() {
        return false;
    }
    let pointer = ui.input(|input| input.pointer.latest_pos());
    if !pointer.is_some_and(|pointer| {
        canvas_rect.contains(pointer) && ui.ctx().layer_id_at(pointer) == Some(ui.layer_id())
    }) {
        return false;
    }
    ui.input(|input| {
        input.modifiers.ctrl
            && input.modifiers.shift
            && input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        physical_key: Some(egui::Key::A),
                        pressed: true,
                        ..
                    }
                )
            })
    })
}

/// Дельта «якоря» холста с прошлого кадра (+ запись текущего): якорь —
/// clip-прямоугольник Ui тела ОКНА (вызов передаёт `ui.clip_rect().min`).
/// Трансформ снarla хранится в egui-data в ЭКРАННЫХ координатах — при
/// переносе плавающего окна ноды оставались бы на месте экрана («отрывались»
/// от окна). Якорь именно окна, а не вьюпорта холста: смена раскладки
/// колонок (закрытие «Деталей») тоже сдвигает вьюпорт холста, но окно
/// стоит — там компенсация не нужна. Ключ — тот же persistent id, что у
/// снarla, плюс суффикс.
pub(crate) fn snarl_viewport_shift(
    ui: &egui::Ui,
    salt: &str,
    anchor_min: egui::Pos2,
) -> egui::Vec2 {
    let key = ui.make_persistent_id(salt).with("viewport_min");
    let prev = ui.ctx().data(|d| d.get_temp::<egui::Pos2>(key));
    ui.ctx().data_mut(|d| d.insert_temp(key, anchor_min));
    prev.map_or(egui::Vec2::ZERO, |prev| anchor_min - prev)
}

/// Холст snarl (общий для раскладок): рендер + снимок выделения в
/// `panel.selected` для колонки «Детали» (читает egui temp data снarla
/// по тому же persistent id — выражение повторяет вызов `Snarl::show`).
fn snarl_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    panel: &mut PanelState,
    browser: &mut crate::content_browser::Browser,
    previews: &crate::content_browser::PreviewStore,
    changed: &mut bool,
    node_action: Option<NodeAction>,
) {
    // Драг ноды не должен выделять текст (как в Blender): выбор текста на
    // холсте выключен; egui сам гасит уже активное выделение, когда флаги
    // выключены. Дети (ноды, шапки, пины) наследуют стиль.
    ui.style_mut().interaction.selectable_labels = false;
    ui.style_mut().interaction.multi_widget_text_select = false;
    let style = crate::theme::snarl_style();
    let mut events = Events::default();
    let tex_names: Vec<String> = world.texture_names();
    let fn_list = crate::sg_palette::fn_entries(world);
    let read_only = false;
    // Snarl::show не отдаёт Response — область холста берём до отрисовки
    // (снarl заполняет всё доступное место своей ячейки).
    let snarl_rect = ui.available_rect_before_wrap();
    if arrange_hotkey(ui, snarl_rect) {
        let selected =
            egui_snarl::ui::get_selected_nodes(ui.make_persistent_id("shader_graph"), ui.ctx());
        let subset = (selected.len() >= 2).then_some(selected.as_slice());
        if arrange_panel(panel, ui, subset) {
            panel.separate_undo_step = true;
            *changed = true;
        }
    }
    // Колесо без Ctrl над холстом — зум (как в Blender): скролл съедается
    // здесь (InputState::smooth_scroll_delta — документированный канал
    // потребления), фактор применит current_transform после pan/zoom
    // snarl. Ctrl-скролл зумит нативно, не трогаем (иначе двойной зум).
    let mut pending_zoom = None;
    if snarl_rect.contains(
        ui.input(|i| i.pointer.latest_pos())
            .unwrap_or(egui::Pos2::ZERO),
    ) {
        ui.input_mut(|i| {
            let scroll = i.smooth_scroll_delta;
            if scroll.y != 0.0 && !i.modifiers.ctrl {
                i.smooth_scroll_delta = egui::Vec2::ZERO;
                let pointer = i.pointer.latest_pos().unwrap_or(egui::Pos2::ZERO);
                // Скорость egui для скролл-зума: scroll_zoom_speed = 1/200.
                pending_zoom = Some(((scroll.y / 200.0).exp(), pointer));
            }
        });
    }
    // Пан СКМ (перехват в UiPanel::on_window_event): egui кнопки не видит,
    // ноды драг не забирают; дельта — от позиции прошлого кадра.
    let mut pending_pan = if panel.mmb_down {
        let p = ui.input(|i| i.pointer.latest_pos());
        let d = panel
            .mmb_last
            .zip(p)
            .map_or(egui::Vec2::ZERO, |(l, p)| p - l);
        panel.mmb_last = p;
        d
    } else {
        egui::Vec2::ZERO
    };
    // Пан от миникарты (клик/драг по ней): тот же канал, что у СКМ.
    if let Some(p) = panel.minimap_pan.take() {
        pending_pan += p;
    }
    // Превью нод (Unreal/Unity): пересчёт кэша до show — вьюер только
    // рисует готовые текстуры. Время — часы egui: графы с нодой «Время»
    // оживают тиками (TIME_REFRESH внутри кэша).
    let preview_graph = crate::sg_node_preview::EvalGraph::from_snarl(&panel.snarl);
    let preview_env = crate::sg_node_preview::EvalEnv {
        params: &panel.params,
        consts: &panel.consts,
        layer_paths: &tex_names,
        time: ui.input(|i| i.time) as f32,
    };
    panel
        .node_previews
        .update(ui.ctx(), &preview_graph, &preview_env, panel.previews_on);
    let mip_stages = crate::sg_details::FreeMipStages::for_panel(panel);
    let mut viewer = GraphViewer {
        mip_stages,
        events: &mut events,
        kind: panel.kind,
        textures: &tex_names,
        params: &panel.params,
        custom: crate::sg_palette::snapshot_pins(&world.custom_params.surface),
        custom_material: crate::sg_palette::snapshot_pins(&world.custom_params.material),
        fns: &fn_list,
        favorites: &browser.settings.favorite_nodes,
        transform: egui::emath::TSTransform::IDENTITY,
        snarl_id: ui.make_persistent_id("shader_graph"),
        // Якорь — clip тела окна (едет с окном при переносе, стоит при
        // смене раскладки колонок) — см. snarl_viewport_shift.
        viewport_shift: snarl_viewport_shift(ui, "shader_graph", ui.clip_rect().min),
        next_id: panel.next_node_id(),
        read_only,
        pending_zoom,
        // Выделение прошлого кадра (индексы) → id нод: меню «Свернуть в
        // подграф» работает по выделению (отставание на кадр незаметно).
        selected: panel
            .selected
            .iter()
            .filter_map(|i| panel.snarl.get_node(egui_snarl::NodeId(*i)).map(|n| n.id))
            .collect(),
        previews: &mut panel.node_previews,
        previews_on: panel.previews_on,
        pending_pan,
        pin_pos: HashMap::new(),
        node_rects: HashMap::new(),
    };
    panel.snarl.show(&mut viewer, &style, "shader_graph", ui);
    panel.selected =
        egui_snarl::ui::get_selected_nodes(ui.make_persistent_id("shader_graph"), ui.ctx())
            .into_iter()
            .map(|n| n.0)
            .collect();
    // Палитра («Ноды») спавнит кликом в центр видимого: трансформ после
    // show валиден (им же пользуется дроп ниже), рект снят до отрисовки.
    panel.canvas_view = Some((viewer.transform, snarl_rect));
    // Трансформ/пины/rect'ы живёт в копиях: заимствование previews вьюером
    // кончается здесь, ниже панель мутабельно читает next_node_id/snarl.
    let viewer_transform = viewer.transform;
    let pin_pos = std::mem::take(&mut viewer.pin_pos);
    let node_rects = std::mem::take(&mut viewer.node_rects);
    // ── Копипаст/удаление нод (Unity SG) ──
    // Учитываем перекрывающие окна. Если граф свернули, старое наведение
    // и отложенные команды не должны сработать при повторном открытии.
    let frame = ui.ctx().cumulative_frame_nr();
    let accepts_keys =
        ui.rect_contains_pointer(snarl_rect) && !ui.ctx().egui_wants_keyboard_input();
    panel.shortcut_frame = accepts_keys.then_some(frame + 1);
    let shortcut = panel
        .pending_node_action
        .take()
        .filter(|(queued, _)| accepts_keys && *queued == frame)
        .map(|(_, action)| action);
    let edited = match node_action.or(shortcut) {
        Some(NodeAction::Copy) => {
            panel.copy_selection();
            false
        }
        Some(NodeAction::Paste) => panel.paste_selection(),
        Some(NodeAction::Duplicate) => panel.duplicate_selection(),
        Some(NodeAction::DuplicateAtCursor) => ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|p| panel.duplicate_selection_at(viewer_transform.inverse() * p)),
        Some(NodeAction::Cut) => panel.cut_selection(),
        Some(NodeAction::Delete) => panel.delete_selection(),
        None => false,
    };
    if edited {
        panel.separate_undo_step = true;
        *changed = true;
        egui_snarl::ui::set_selected_nodes(
            ui.make_persistent_id("shader_graph"),
            ui.ctx(),
            panel.selected.iter().copied().map(egui_snarl::NodeId),
        );
    }
    // Миникарта холста (Unity SG) — поверх, после всей обработки холста.
    if panel.minimap_on {
        draw_minimap(ui, panel, snarl_rect, viewer_transform, &node_rects);
    }
    // Главное превью материала (Unity SG main preview, SG27e).
    if panel.mat_preview_on {
        draw_mat_preview(ui, world, panel, browser, previews, snarl_rect);
    }
    // ── Рерут Unity-стиля: ЛКМ-драг за точку двигает ноду ──
    // Пины рерута тянут новый провод, а отобрать чужой драг у egui нельзя —
    // оверлей регистрируется ПОСЛЕ show в под-слое snarl (в слое побеждает
    // последний виджет под курсором) и забирает драг центра себе. Дроп
    // провода на пин не страдает: contains_pointer послойный, не поштучный.
    let Some((t_view, _)) = panel.canvas_view else {
        unreachable!("canvas_view присвоен строкой выше")
    };
    {
        let snarl_id = ui.make_persistent_id("shader_graph");
        let layer = egui::LayerId::new(ui.layer_id().order, snarl_id);
        let overlay = ui.new_child(
            egui::UiBuilder::new()
                .layer_id(layer)
                .max_rect(egui::Rect::EVERYTHING),
        );
        let reroutes: Vec<(egui_snarl::NodeId, egui::Pos2)> = panel
            .snarl
            .nodes_pos_ids()
            .filter(|(_, _, n)| matches!(n.kind, SgNodeKind::Reroute))
            .map(|(nid, pos, _)| (nid, pos))
            .collect();
        // Слой snarl хранит виджеты в ЛОКАЛЬНЫХ (графовых) координатах
        // (хит-тест переводит курсор в пространство слоя) — и прямоугольник
        // захвата, и рисование тоже в локальных; drag_delta у egui уже
        // локальный (им же snarl двигает ноды).
        for (nid, pos) in reroutes {
            // pos — угол капсулы рерута (нода = 2 пина вширь, 1 ввысоту);
            // центр = +(10, 5).
            let c = pos + egui::vec2(10.0, 5.0);
            let grab = egui::vec2(26.0, 26.0) / t_view.scaling;
            let rect = egui::Rect::from_center_size(c, grab);
            let r = overlay.interact(
                rect,
                egui::Id::new(("sg_reroute_grab", nid)),
                egui::Sense::click_and_drag(),
            );
            if r.hovered() || r.dragged() {
                // Подсветка — обводка капсулы (под пальцем вся нода, не точка).
                overlay.painter().rect_stroke(
                    egui::Rect::from_min_size(pos, egui::vec2(20.0, 10.0)).expand(2.5),
                    7.0,
                    egui::Stroke::new(1.5 / t_view.scaling, crate::theme::ACCENT),
                    egui::StrokeKind::Inside,
                );
            }
            if r.dragged_by(egui::PointerButton::Primary) {
                if let Some(n) = panel.snarl.get_node_info_mut(nid) {
                    n.pos += r.drag_delta();
                }
                *changed = true;
            }
        }
        // ── Даблклик по проводу: вставить «Перенаправить» в разрыв ──
        // (как в Unity). Хит — по хорде между пинами (позиции записаны
        // вьюером); под нодой вставки нет (даблклик по ноде — не вставка).
        if !read_only
            && ui.input(|i| {
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary)
            })
        {
            if let Some(p) = ui
                .input(|i| i.pointer.interact_pos())
                .filter(|p| snarl_rect.contains(*p) && node_rects.values().all(|r| !r.contains(*p)))
            {
                let sg_id = |n: egui_snarl::NodeId| panel.snarl.get_node(n).map(|nd| nd.id);
                let mut best: Option<(f32, egui_snarl::OutPinId, egui_snarl::InPinId)> = None;
                for (out, inp) in panel.snarl.wires().collect::<Vec<_>>() {
                    let (Some(from_sg), Some(to_sg)) = (sg_id(out.node), sg_id(inp.node)) else {
                        continue;
                    };
                    let (Some(&a), Some(&b)) = (
                        pin_pos.get(&(true, from_sg, out.output as u32)),
                        pin_pos.get(&(false, to_sg, inp.input as u32)),
                    ) else {
                        continue;
                    };
                    // shortcut: хит по хорде, дуга сильного изгиба промахивается — заменить на кривую при жалобах
                    let d = dist_to_segment(p, a, b);
                    if d <= 10.0 && best.is_none_or(|(bd, ..)| d < bd) {
                        best = Some((d, out, inp));
                    }
                }
                if let Some((_, out, inp)) = best {
                    let g = t_view.inverse() * p;
                    let id = panel.next_node_id();
                    if insert_reroute_in_wire(&mut panel.snarl, id, out, inp, g).is_some() {
                        *changed = true;
                    }
                }
            }
        }
        // Даблклик по ноде вызова функции (волна .gsf-2): тело .gsf в этой
        // же панели — drill-down со стеком (крошки над холстом). Это не
        // правка графа — dirty не трогаем.
        if !read_only
            && ui.input(|i| {
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary)
            })
        {
            if let Some(p) = ui
                .input(|i| i.pointer.interact_pos())
                .filter(|p| snarl_rect.contains(*p))
            {
                let hit = node_rects
                    .iter()
                    .find(|(_, r)| r.contains(p))
                    .map(|(id, _)| *id);
                let call = hit.and_then(|id| {
                    panel
                        .snarl
                        .nodes()
                        .find(|n| n.id == id)
                        .and_then(|n| match &n.kind {
                            SgNodeKind::FunctionCall { uid, path, .. } => {
                                Some((*uid, path.clone()))
                            }
                            _ => None,
                        })
                });
                if let Some((uid, path)) = call {
                    panel.enter_function_from_world(world, uid, &path);
                }
            }
        }
    }
    let over_canvas = |p| snarl_rect.contains(p) && ui.ctx().layer_id_at(p) == Some(ui.layer_id());
    let press = ui.input(|input| {
        input
            .pointer
            .any_pressed()
            .then(|| input.pointer.latest_pos())
            .flatten()
    });
    if !read_only && press.is_some_and(over_canvas) {
        panel.blackboard.clear_selection();
    }
    let drag = egui::DragAndDrop::payload::<crate::sg_blackboard::DragProperties>(ui.ctx());
    // SG22g: вход стадии — спавн ноды соответствующего вида (kind уже
    // легален классу: строки секции отфильтрованы).
    let mut drag_stage: Option<SgNodeKind> = None;
    if drag.is_none()
        && egui::DragAndDrop::has_payload_of_type::<crate::sg_blackboard::DragStageNode>(ui.ctx())
    {
        if let Some(p) =
            egui::DragAndDrop::payload::<crate::sg_blackboard::DragStageNode>(ui.ctx()).as_deref()
        {
            drag_stage = Some(p.kind.clone());
        }
    }
    if let Some(stage_kind) = drag_stage.filter(|_| !read_only) {
        let released = ui.input(|i| i.pointer.any_released());
        let pos = ui.input(|i| i.pointer.latest_pos());
        if released {
            let over = pos.is_some_and(|p| snarl_rect.contains(p));
            if over && !crate::sg_palette::retired_texture_creation_kind(panel.kind, &stage_kind) {
                let p = pos.unwrap();
                let snarl_pos = viewer_transform.inverse() * p;
                let next_id = panel.next_node_id();
                insert_node_kind(&mut panel.snarl, next_id, snarl_pos, stage_kind);
                *changed = true;
            }
            egui::DragAndDrop::clear_payload(ui.ctx());
        }
    }
    if let Some(properties) = drag.filter(|_| ui.input(|i| i.pointer.any_released())) {
        if let Some(p) = ui
            .input(|i| i.pointer.latest_pos())
            .filter(|p| !read_only && over_canvas(*p))
        {
            if let Some(kinds) = properties
                .node_kinds(panel)
                .filter(|kinds| !kinds.is_empty())
            {
                let origin = viewer_transform.inverse() * p;
                // Keep a useful separation in canvas coordinates at every zoom.
                let first_id = panel.next_node_id();
                for (i, kind) in kinds.into_iter().enumerate() {
                    let pos = origin + egui::vec2(0.0, i as f32 * 128.0);
                    insert_node_kind(&mut panel.snarl, first_id + i as u64, pos, kind);
                }
                panel.blackboard.draft_step = true;
                *changed = true;
            }
        }
        egui::DragAndDrop::clear_payload(ui.ctx());
    }
    // DnD текстуры из браузера: в material-графах создаём типизированные узлы
    // в точке дропа (браузер над этим rect груз не съел — см.
    // sg_canvas_surface). Payload вне холста не гасим: отложенный
    // финализатор в конце кадра обработает папку/Hierarchy/viewport.
    if egui::DragAndDrop::has_payload_of_type::<crate::content_browser::DragAsset>(ui.ctx()) {
        if let Some(drag) =
            egui::DragAndDrop::payload::<crate::content_browser::DragAsset>(ui.ctx()).as_deref()
        {
            if drag.kind == crate::content_browser::AssetKind::Texture {
                let pos = ui.input(|i| i.pointer.latest_pos());
                let released = ui.input(|i| i.pointer.any_released());
                if !read_only && pos.is_some_and(|p| snarl_rect.contains(p)) {
                    ui.painter().rect_stroke(
                        snarl_rect,
                        0.0,
                        egui::Stroke::new(2.0, crate::theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    if released {
                        let p = pos.unwrap();
                        let snarl_pos = viewer_transform.inverse() * p;
                        if matches!(panel.kind, SgKind::Surface | SgKind::MaterialPass) {
                            let source_only = ui.input(|i| i.modifiers.alt);
                            if let Some(kind) = crate::sg_texture_picker::request_material_drop(
                                ui.ctx(),
                                world,
                                &drag.key,
                            ) {
                                insert_material_texture_drop(panel, snarl_pos, kind, source_only);
                                *changed = true;
                            }
                        } else {
                            // Other hosts have no equivalent material resource
                            // producer. Keep their existing direct-sampling path.
                            if world.textures.id_of(&drag.key).is_none() {
                                match crate::texture_import::load_material_asset(&drag.key) {
                                    Ok(asset) => {
                                        std::sync::Arc::make_mut(&mut world.textures)
                                            .push_asset(asset);
                                        world.touch();
                                    }
                                    Err(e) => log::warn!("текстура {}: {e}", drag.key),
                                }
                            }
                            let next_id = panel.next_node_id();
                            panel.snarl.insert_node(
                                snarl_pos,
                                SgNode::new(
                                    next_id,
                                    [snarl_pos.x, snarl_pos.y],
                                    SgNodeKind::ConstantTexture {
                                        path: drag.key.clone(),
                                        clamp: false,
                                        mip: Default::default(),
                                        sampler: None,
                                        ty: Default::default(),
                                        space: Default::default(),
                                    },
                                ),
                            );
                            *changed = true;
                        }
                    }
                }
                if released && pos.is_some_and(|p| snarl_rect.contains(p)) {
                    egui::DragAndDrop::clear_payload(ui.ctx());
                }
            } else if drag.kind == crate::content_browser::AssetKind::ShaderFunction {
                // Дроп .gsf на холст (SG19b): вызов функции с заполненной
                // сигнатурой; функция догружается в мир, если её ещё нет
                // (как текстура выше догружает библиотеку). В редакторе
                // функции вызовы не спавним — там входы/выходы.
                let pos = ui.input(|i| i.pointer.latest_pos());
                let released = ui.input(|i| i.pointer.any_released());
                if !read_only
                    && panel.kind != SgKind::Function
                    && pos.is_some_and(|p| snarl_rect.contains(p))
                {
                    ui.painter().rect_stroke(
                        snarl_rect,
                        0.0,
                        egui::Stroke::new(2.0, crate::theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    if released {
                        let p = pos.unwrap();
                        let snarl_pos = viewer_transform.inverse() * p;
                        let uid = world.shader_function_uid_of(&drag.rel);
                        let uid = if uid == 0 {
                            match world.load_shader_function(&drag.rel) {
                                Ok(u) => u,
                                Err(e) => {
                                    log::warn!("функция {}: {e}", drag.rel);
                                    0
                                }
                            }
                        } else {
                            uid
                        };
                        if uid != 0 {
                            if let Some(fg) = world.shader_functions.get(&uid) {
                                let (args, rets) = crate::sg_details::fn_signature_of(&fg.graph);
                                let (name, path) = (fg.graph.name.clone(), drag.rel.clone());
                                let next_id = panel.next_node_id();
                                panel.snarl.insert_node(
                                    snarl_pos,
                                    SgNode::new(
                                        next_id,
                                        [snarl_pos.x, snarl_pos.y],
                                        SgNodeKind::FunctionCall {
                                            name,
                                            uid,
                                            path,
                                            args,
                                            rets,
                                        },
                                    ),
                                );
                                *changed = true;
                            }
                        }
                    }
                }
                if released && pos.is_some_and(|p| snarl_rect.contains(p)) {
                    egui::DragAndDrop::clear_payload(ui.ctx());
                }
            }
        }
    }
    if events.changed {
        *changed = true;
    }
    // SG10c: структурные действия подграфов — панель здесь под рукой.
    match events.action.take() {
        Some(PendingAction::Collapse { ids, name }) => {
            let mut g = panel.model();
            match shader_graph::collapse(&mut g, &ids, &name) {
                Ok(_) => panel.replace_model(g),
                Err(reason) => log::warn!("свернуть в подграф: {reason}"),
            }
            *changed = true;
        }
        Some(PendingAction::Expand { sub }) => {
            panel.enter_subgraph(sub);
        }
        Some(PendingAction::Dissolve { sub }) => {
            let mut g = panel.model();
            match shader_graph::dissolve(&mut g, sub) {
                Ok(_) => panel.replace_model(g),
                Err(reason) => log::warn!("расформировать подграф: {reason}"),
            }
            *changed = true;
        }
        None => {}
    }
}

/// Ordinary material texture drag creates the same typed pair as the palette.
/// Alt intentionally drops only the resource handle for manual wiring.
fn insert_material_texture_drop(
    panel: &mut PanelState,
    position: egui::Pos2,
    producer: SgNodeKind,
    source_only: bool,
) {
    let sample = match producer {
        SgNodeKind::TextureAsset2D { .. } => SgNodeKind::SampleTexture {
            mip: Default::default(),
            ty: Default::default(),
            space: Default::default(),
        },
        SgNodeKind::TextureArrayAsset { .. } => SgNodeKind::SampleTextureArray {
            mip: Default::default(),
        },
        _ => return,
    };
    let input = sample
        .inputs()
        .iter()
        .position(|port| port.name == "texture")
        .expect("typed sample requires a resource port");
    let source_pos = if source_only {
        position
    } else {
        position - egui::vec2(200.0, 0.0)
    };
    let source_id = panel.next_node_id();
    let source = panel.snarl.insert_node(
        source_pos,
        SgNode::new(source_id, [source_pos.x, source_pos.y], producer),
    );
    if !source_only {
        let sample_id = panel.next_node_id();
        let consumer = panel.snarl.insert_node(
            position,
            SgNode::new(sample_id, [position.x, position.y], sample),
        );
        panel.snarl.connect(
            egui_snarl::OutPinId {
                node: source,
                output: 0,
            },
            egui_snarl::InPinId {
                node: consumer,
                input,
            },
        );
    }
}
