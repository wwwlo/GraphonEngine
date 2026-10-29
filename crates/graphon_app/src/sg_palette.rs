//! Палитра нод шейдер-графа: колонка «Ноды» с поиском и добавлением на
//! холст (аналог Palette в UE Material Editor). Источник списка —
//! [`spawnable_categories`]: им же пользуется ПКМ-меню холста, так что
//! палитра и меню не разъезжаются.

use graphon_render::shader_graph::{self, SgFnPin, SgKind, SgNode, SgNodeKind};

use crate::sg_blackboard::{param_node_kind, DragStageNode};
use crate::shader_graph_panel::PanelState;
use crate::world::World;

pub const PALETTE_WIDTH: f32 = 190.0;

/// Нода легальна классу графа (SG15/SG18b/SG24b): compute-шаблон не биндит
/// фрагментные ресурсы и наоборот; vertex-only — только surface; free-only —
/// только свободный граф.
pub(crate) fn kind_allowed(panel_kind: SgKind, k: &SgNodeKind) -> bool {
    (if panel_kind == SgKind::Compute {
        !k.fragment_only()
    } else {
        !k.compute_only()
    }) && (panel_kind == SgKind::Surface || !k.vertex_only())
        && (panel_kind == SgKind::Free || !k.free_only())
        && (panel_kind == SgKind::Sky || !k.sky_only())
        && (panel_kind == SgKind::Surface || !k.surface_only())
}

/// Снапшот пинов кастомных параметров (42a/42b): имена/типы layout'а
/// «Мира» на момент создания ноды.
pub(crate) fn snapshot_pins(list: &[crate::world::CustomParam]) -> Vec<SgFnPin> {
    list.iter()
        .map(|p| SgFnPin {
            name: p.name.clone(),
            ty: p.kind.as_str().to_string(),
            default: String::new(),
        })
        .collect()
}

/// Полный список добавляемых нод по категориям для класса графа — единый
/// источник палитры и ПКМ-меню холста. Пустые категории пропускаются.
pub(crate) fn spawnable_categories(
    panel_kind: SgKind,
    params: &[shader_graph::SgParam],
    custom_surface: &[SgFnPin],
    custom_material: &[SgFnPin],
) -> Vec<(&'static str, Vec<SgNodeKind>)> {
    let mut cats: Vec<(&'static str, Vec<SgNodeKind>)> = Vec::new();
    // Статические категории каталога (R3); для Surface «Входы» дополняются
    // кастомными параметрами (42a/42b) — пины из снапшота layout'а.
    for (category, makers) in shader_graph::NODE_MENU {
        let mut kinds: Vec<SgNodeKind> = makers
            .iter()
            .map(|make| make())
            .filter(|k| kind_allowed(panel_kind, k))
            .collect();
        if *category == "Входы" && panel_kind == SgKind::Surface {
            kinds.push(SgNodeKind::SurfaceParameters {
                params: custom_surface.to_vec(),
            });
            kinds.push(SgNodeKind::MaterialParameters {
                params: custom_material.to_vec(),
            });
        }
        if !kinds.is_empty() {
            cats.push((category, kinds));
        }
    }
    // Функции .gsf (SG19b): вход/выход — в редакторе функции, вызов —
    // в любом шаблонном классе (кросс-класс SG19: тело валидируется по
    // классу потребителя; free-графы резолвят вызовы своей дорожкой).
    let mut fns = Vec::new();
    if panel_kind == SgKind::Function {
        fns.push(SgNodeKind::FunctionInput {
            name: "arg".into(),
            ty: "vec3f".into(),
            default: String::new(),
        });
        fns.push(SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "out".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        });
    } else if panel_kind != SgKind::Function {
        fns.push(SgNodeKind::FunctionCall {
            name: String::new(),
            uid: 0,
            path: String::new(),
            args: Vec::new(),
            rets: Vec::new(),
        });
    }
    if !fns.is_empty() {
        cats.push(("Функции .gsf", fns));
    }
    // Переключатели (SG11b/SG27d) — по статическим параметрам: bool-статам
    // — StaticSwitch, Int-статам с вариантами (options) — EnumSwitch.
    let statics: Vec<SgNodeKind> = params
        .iter()
        .filter(|p| p.is_static)
        .flat_map(|p| {
            let mut v = vec![SgNodeKind::StaticSwitch {
                name: p.name.clone(),
            }];
            if let (Some(opts), shader_graph::SgParamValue::Int(_)) = (&p.options, &p.default) {
                if !opts.is_empty() {
                    v.push(SgNodeKind::EnumSwitch {
                        name: p.name.clone(),
                        cases: opts.clone(),
                    });
                }
            }
            v
        })
        .filter(|k| kind_allowed(panel_kind, k))
        .collect();
    if !statics.is_empty() {
        cats.push(("Переключатели", statics));
    }
    // Параметры (SG8) — по ноде на объявленное имя.
    let params_cat: Vec<SgNodeKind> = params
        .iter()
        .map(|p| param_node_kind(&p.name, &p.default))
        .filter(|k| kind_allowed(panel_kind, k))
        .collect();
    if !params_cat.is_empty() {
        cats.push(("Параметры", params_cat));
    }
    // Выходы (SG18b): surface — master stack из двух нод, остальным —
    // по классу.
    let outs: &[SgNodeKind] = match panel_kind {
        SgKind::Surface => &[SgNodeKind::SurfaceOutput, SgNodeKind::VertexOutput],
        SgKind::Glass => &[SgNodeKind::GlassOutput],
        SgKind::Post => &[SgNodeKind::PostOutput],
        SgKind::Sky => &[SgNodeKind::SkyOutput],
        SgKind::Compute => &[SgNodeKind::ComputeOutput],
        SgKind::Function => &[SgNodeKind::FunctionOutput {
            outputs: Vec::new(),
        }],
        SgKind::Free => &[
            SgNodeKind::FreeOutput {
                outputs: Vec::new(),
            },
            SgNodeKind::FreeVertexOutput,
        ],
    };
    let outs: Vec<SgNodeKind> = outs
        .iter()
        .cloned()
        .filter(|k| kind_allowed(panel_kind, k))
        .collect();
    if !outs.is_empty() {
        cats.push(("Выход", outs));
    }
    cats
}

/// Колонка «Ноды»: поиск + категории; клик — нода в центре холста,
/// перетаскивание — нода в точке дропа (дроп обрабатывает [`snarl_ui`]).
pub fn palette_ui(ui: &mut egui::Ui, world: &World, panel: &mut PanelState, changed: &mut bool) {
    // Граф инстанса (SG17c) — только чтение: правки в его собственном окне.
    if panel.instance_loaded.is_some() {
        ui.weak("инстанс — только чтение");
        return;
    }
    ui.add_sized(
        [ui.available_width(), 18.0],
        egui::TextEdit::singleline(&mut panel.palette_search).hint_text("поиск…"),
    );
    let cats = spawnable_categories(
        panel.kind,
        &panel.params,
        &snapshot_pins(&world.custom_params.surface),
        &snapshot_pins(&world.custom_params.material),
    );
    let search = panel.palette_search.trim().to_lowercase();
    for (category, kinds) in &cats {
        let matched: Vec<&SgNodeKind> = kinds
            .iter()
            .filter(|k| search.is_empty() || k.title().to_lowercase().contains(&search))
            .collect();
        if matched.is_empty() {
            continue;
        }
        if search.is_empty() {
            egui::CollapsingHeader::new(*category)
                .default_open(true)
                .show(ui, |ui| {
                    for k in matched {
                        node_row(ui, k, panel, changed);
                    }
                });
        } else {
            ui.weak(egui::RichText::new(*category).small().weak());
            for k in matched {
                node_row(ui, k, panel, changed);
            }
        }
    }
}

/// Строка ноды: клик — спавн в центре видимого холста, драг — payload
/// [`DragStageNode`] (точка дропа обработана в snarl_ui, как у Blackboard).
fn node_row(ui: &mut egui::Ui, kind: &SgNodeKind, panel: &mut PanelState, changed: &mut bool) {
    let resp = ui.add_sized(
        [ui.available_width(), 18.0],
        egui::Button::new(egui::RichText::new(kind.title()).small())
            .sense(egui::Sense::click_and_drag()),
    );
    if resp.clicked() {
        spawn_at_center(panel, kind.clone(), changed);
    }
    if resp.drag_started() {
        egui::DragAndDrop::set_payload(ui.ctx(), DragStageNode { kind: kind.clone() });
    }
}

/// Спавн в центре видимого холста (трансформ и рект прошлого кадра пишет
/// snarl_ui); каскад разводит подряд добавленные ноды.
fn spawn_at_center(panel: &mut PanelState, kind: SgNodeKind, changed: &mut bool) {
    let Some((ts, rect)) = panel.canvas_view else {
        return;
    };
    let next_id = panel.next_node_id();
    let off = (next_id % 4) as f32 * 24.0;
    let p = ts.inverse() * (rect.center() + egui::vec2(off, off));
    panel
        .snarl
        .insert_node(p, SgNode::new(next_id, [p.x, p.y], kind));
    *changed = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Билдер фильтрует классы (SG15/SG18b/SG24b) и не теряет master stack.
    #[test]
    fn spawnable_filter_and_master_stack() {
        // Compute: ни одной фрагментной ноды.
        let cats = spawnable_categories(SgKind::Compute, &[], &[], &[]);
        let all: Vec<&SgNodeKind> = cats.iter().flat_map(|(_, k)| k.iter()).collect();
        assert!(!all.is_empty(), "compute-палитра пуста");
        assert!(
            all.iter().all(|k| !k.fragment_only()),
            "compute-палитра получила фрагментные ноды"
        );
        // Surface: master stack — фрагментный и вершинный выходы.
        let cats = spawnable_categories(SgKind::Surface, &[], &[], &[]);
        let (_, outs) = cats
            .iter()
            .find(|(c, _)| *c == "Выход")
            .expect("категория «Выход»");
        assert!(outs.iter().any(|k| matches!(k, SgNodeKind::SurfaceOutput)));
        assert!(outs.iter().any(|k| matches!(k, SgNodeKind::VertexOutput)));
        // Функция: вход/выход есть, «Вызов функции» — нет.
        let cats = spawnable_categories(SgKind::Function, &[], &[], &[]);
        let (_, fns) = cats
            .iter()
            .find(|(c, _)| *c == "Функции .gsf")
            .expect("категория функций");
        assert!(fns
            .iter()
            .any(|k| matches!(k, SgNodeKind::FunctionInput { .. })));
        assert!(!fns
            .iter()
            .any(|k| matches!(k, SgNodeKind::FunctionCall { .. })));
    }
}
