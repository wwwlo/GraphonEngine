//! Editor-side texture controls. Resource dimensions, sampling modes and port
//! descriptions themselves come from the renderer's Shader Graph model.
use super::{
    pick_path, shader_graph, PanelState, SgKind, SgMipMode, SgNode, SgNodeKind, SgSmpAniso,
    SgSmpFilter, SgSmpWrap, TextureOptions, TextureTarget, World,
};

/// A Free graph may contain both fragment and vertex outputs. Restrict only
/// nodes feeding the vertex output, not unrelated fragment branches in the graph.
#[derive(Default)]
pub(crate) struct FreeMipStages {
    compute: bool,
    vertex_nodes: std::collections::HashSet<egui_snarl::NodeId>,
}

impl FreeMipStages {
    pub(crate) fn for_panel(panel: &PanelState) -> Self {
        let mut stages = Self::default();
        if panel.kind != SgKind::Free {
            return stages;
        }
        stages.compute = panel
            .base
            .as_ref()
            .is_some_and(|g| g.entry_workgroup[0] != 0);
        if stages.compute {
            return stages;
        }
        let mut pending: Vec<_> = panel
            .snarl
            .nodes_pos_ids()
            .filter(|(_, _, n)| matches!(n.kind, SgNodeKind::FreeVertexOutput))
            .map(|(id, _, _)| id)
            .collect();
        if !pending.is_empty() {
            let mut upstream = std::collections::HashMap::<_, Vec<_>>::new();
            for (from, to) in panel.snarl.wires() {
                upstream.entry(to.node).or_default().push(from.node);
            }
            while let Some(node) = pending.pop() {
                if stages.vertex_nodes.insert(node) {
                    pending.extend(upstream.remove(&node).unwrap_or_default());
                }
            }
        }
        stages
    }

    pub(crate) fn explicit_only(&self, node: egui_snarl::NodeId) -> bool {
        self.compute || self.vertex_nodes.contains(&node)
    }
}

/// Both canvas and Details present the same stage-valid modes. An incompatible
/// imported selection remains visible and is never mutated merely by opening it.
pub(crate) fn mip_mode_combo(
    ui: &mut egui::Ui,
    id: egui::Id,
    mip: &mut SgMipMode,
    explicit_only: bool,
) -> bool {
    let current = *mip;
    egui::ComboBox::from_id_salt(id)
        .selected_text(current.label())
        .show_ui(ui, |ui| {
            for &mode in SgMipMode::ALL {
                if !explicit_only || matches!(mode, SgMipMode::Lod | SgMipMode::Gradient) {
                    ui.selectable_value(mip, mode, mode.label());
                }
            }
        });
    *mip != current
}

pub(super) fn mip_mode_row(
    ui: &mut egui::Ui,
    node_id: u64,
    mip: &mut SgMipMode,
    explicit_only: bool,
) -> bool {
    ui.horizontal(|ui| {
        ui.label("Мип-режим");
        mip_mode_combo(
            ui,
            egui::Id::new(("sg_details_mip", node_id)),
            mip,
            explicit_only,
        )
    })
    .inner
}

/// The graph supplies the view dimension. Never infer it from the selected path.
pub(super) fn material_texture_asset_ui(
    ui: &mut egui::Ui,
    node_id: u64,
    world: &World,
    path: &mut String,
    role: &mut shader_graph::SgTextureObj,
    array: bool,
) -> bool {
    use shader_graph::SgTextureObj::{MaterialColor, MaterialData};
    let old_role = *role;
    ui.horizontal(|ui| {
        ui.label("Роль");
        egui::ComboBox::from_id_salt(("texture_asset_role", node_id))
            .selected_text(if old_role == MaterialData {
                "Data (линейная)"
            } else {
                "Color (цвет)"
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(role, MaterialColor, "Color (цвет)");
                ui.selectable_value(role, MaterialData, "Data (линейная)");
            });
    });
    let data = *role == MaterialData;
    let target = if array {
        TextureTarget::Asset2dArray { data }
    } else {
        TextureTarget::Asset2d { data }
    };
    let mut changed = old_role != *role;
    if changed && !path.is_empty() {
        crate::sg_texture_picker::request_material_asset(ui.ctx(), world, path, target);
    }
    changed |= pick_path(
        ui,
        egui::Id::new(("texture_asset2d_pick", node_id)),
        world,
        path,
        target,
        TextureOptions::optional(
            if array {
                "Выбрать 2D-массив"
            } else {
                "Выбрать Texture 2D"
            },
            "Снять назначение",
        ),
    );
    if !path.is_empty() {
        ui.add(egui::Label::new(path.as_str()).truncate())
            .on_hover_text(path.as_str());
        let lib = if data {
            &world.textures_data
        } else {
            &world.textures
        };
        let resident = lib.graph_asset(path).is_some_and(|(texture, _)| {
            if array {
                texture.is_material_texture_2d_array()
            } else {
                texture.is_material_texture_2d()
            }
        });
        if !resident && !crate::sg_texture_picker::loading(ui.ctx(), path) {
            let shape = if array {
                "Texture 2D Array"
            } else {
                "Texture 2D"
            };
            ui.colored_label(
                crate::sg_blackboard::WARN_AMBER,
                format!("{shape} отсутствует или несовместима с ролью."),
            );
        }
    }
    ui.weak(if array {
        "Массив R8/R16 UNORM KTX2. Слой задаёт вход Array Index."
    } else {
        "Ссылка на ассет для нод «Образец текстуры», «Трипланар» и «Нормаль из высоты»."
    });
    changed
}

pub(crate) fn preserve_sample_mip_wires(
    snarl: &mut egui_snarl::Snarl<SgNode>,
    idx: egui_snarl::NodeId,
    previous: SgMipMode,
) {
    let Some(node) = snarl.get_node(idx) else {
        return;
    };
    if node.kind.mip_mode() == previous {
        return;
    }
    let mut previous_kind = node.kind.clone();
    let Some(mode) = previous_kind.mip_mode_mut() else {
        return;
    };
    *mode = previous;
    let before = previous_kind.inputs();
    let after = node.kind.inputs();
    // Defaults are serialized by name, wires by index. Do not silently reinterpret
    // either when an old pin disappears (notably lod and bias occupying the same slot).
    snarl[idx].defaults.retain(|name, _| {
        before
            .iter()
            .find(|p| &p.name == name)
            .is_none_or(|old| after.iter().any(|p| p.name == old.name && p.ty == old.ty))
    });
    let wires: Vec<_> = snarl
        .wires()
        .filter(|(_, to)| {
            to.node == idx
                && before.get(to.input).map(|p| (&p.name, p.ty))
                    != after.get(to.input).map(|p| (&p.name, p.ty))
        })
        .collect();
    for (from, to) in &wires {
        snarl.disconnect(*from, *to);
    }
    for (from, to) in wires {
        if let Some(port) = before.get(to.input) {
            if let Some(input) = after
                .iter()
                .position(|next| next.name == port.name && next.ty == port.ty)
            {
                snarl.connect(from, egui_snarl::InPinId { node: idx, input });
            }
        }
    }
}

/// A material node, a node hint and the Blackboard must expose precisely the
/// same finite set of supported sampler presets. Never "repair" an imported
/// unsupported combination just by inspecting it: only user edits reset aniso.
pub(crate) fn sampler_rows_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    filter: &mut SgSmpFilter,
    wrap: &mut SgSmpWrap,
    aniso: &mut SgSmpAniso,
    compact: bool,
) -> bool {
    fn row<T: Copy + PartialEq>(
        ui: &mut egui::Ui,
        id: egui::Id,
        caption: &str,
        value: &mut T,
        options: &[T],
        label: impl Fn(T) -> &'static str,
        compact: bool,
    ) {
        ui.horizontal(|ui| {
            if compact {
                ui.weak(caption);
            } else {
                ui.label(caption);
            }
            egui::ComboBox::from_id_salt(id)
                .selected_text(label(*value))
                .show_ui(ui, |ui| {
                    for &option in options {
                        ui.selectable_value(value, option, label(option));
                    }
                });
        });
    }
    let before = (*filter, *wrap, *aniso);
    row(
        ui,
        id.with("f"),
        "Фильтр",
        filter,
        SgSmpFilter::ALL,
        SgSmpFilter::label,
        compact,
    );
    row(
        ui,
        id.with("w"),
        if compact {
            "Адрес"
        } else {
            "Адрес UV"
        },
        wrap,
        SgSmpWrap::ALL,
        SgSmpWrap::label,
        compact,
    );
    if (*filter, *wrap) != (before.0, before.1) && !aniso.allowed(*filter, *wrap) {
        *aniso = SgSmpAniso::None;
    }
    row(
        ui,
        id.with("a"),
        if compact {
            "Анизо"
        } else {
            "Анизотропия"
        },
        aniso,
        SgSmpAniso::choices(*filter, *wrap),
        SgSmpAniso::label,
        compact,
    );
    before != (*filter, *wrap, *aniso)
}
