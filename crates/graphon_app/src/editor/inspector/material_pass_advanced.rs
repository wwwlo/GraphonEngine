//! Advanced .gmat pass authoring: attachments, scheduling and graph overrides.
//! Kept separate from object_material.rs to share the same inspector save/undo path.
use super::*;
use crate::graphon_material::{
    GraphonMaterial, GraphonMaterialPass, MaterialFrameTarget, MaterialPassBlend,
    MaterialPassBlendComponent, MaterialPassBlendFactor, MaterialPassBlendOp,
    MaterialPassColorTarget, MaterialPassCompare, MaterialPassDepth, MaterialPassFormat,
    MaterialPassLoad, MaterialPassPhase, MaterialPassRead, MaterialPassReadAccess,
    MaterialPassStencil, MaterialPassStencilFace, MaterialPassStencilOp, MaterialPassStore,
    MaterialPassTarget, MaterialPassTargetSpec,
};
use crate::scene::GesRef;
use graphon_render::shader_graph::{SgCull, SgParamValue};
use std::collections::BTreeSet;
use std::hash::Hash;

pub(super) fn select<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: impl Hash + std::fmt::Debug,
    current: &mut T,
    options: &[(T, &'static str)],
) -> bool {
    let before = *current;
    let label = options
        .iter()
        .find(|(value, _)| value == current)
        .map_or("?", |(_, label)| *label);
    egui::ComboBox::from_id_salt(id)
        .selected_text(label)
        .show_ui(ui, |ui| {
            for &(value, label) in options {
                ui.selectable_value(current, value, label);
            }
        });
    before != *current
}

const FORMATS: &[(MaterialPassFormat, &str)] = &[
    (MaterialPassFormat::Rgba16Float, "RGBA16 Float"),
    (MaterialPassFormat::Rgba8Unorm, "RGBA8 Unorm"),
    (MaterialPassFormat::Rgba32Float, "RGBA32 Float"),
    (MaterialPassFormat::R32Float, "R32 Float"),
    (MaterialPassFormat::R16Float, "R16 Float"),
    (MaterialPassFormat::Rg8Unorm, "RG8 Unorm"),
    (MaterialPassFormat::R8Unorm, "R8 Unorm"),
    (MaterialPassFormat::R32Uint, "R32 Uint"),
    (MaterialPassFormat::Rgba8Uint, "RGBA8 Uint"),
    (MaterialPassFormat::Depth32Float, "Depth32Float"),
    (
        MaterialPassFormat::Depth32FloatStencil8,
        "Depth32Float + Stencil8",
    ),
    (
        MaterialPassFormat::Depth24PlusStencil8,
        "Depth24Plus + Stencil8",
    ),
];

const COMPARES: &[(MaterialPassCompare, &str)] = &[
    (MaterialPassCompare::Never, "Never"),
    (MaterialPassCompare::Less, "Less"),
    (MaterialPassCompare::Equal, "Equal"),
    (MaterialPassCompare::LessEqual, "Less Equal"),
    (MaterialPassCompare::Greater, "Greater"),
    (MaterialPassCompare::NotEqual, "Not Equal"),
    (MaterialPassCompare::GreaterEqual, "Greater Equal"),
    (MaterialPassCompare::Always, "Always"),
];

const LOADS: &[(MaterialPassLoad, &str)] = &[
    (MaterialPassLoad::Load, "Load"),
    (MaterialPassLoad::Clear, "Clear"),
];
const STORES: &[(MaterialPassStore, &str)] = &[
    (MaterialPassStore::Store, "Store"),
    (MaterialPassStore::Discard, "Discard"),
];
const FACTORS: &[(MaterialPassBlendFactor, &str)] = &[
    (MaterialPassBlendFactor::Zero, "Zero"),
    (MaterialPassBlendFactor::One, "One"),
    (MaterialPassBlendFactor::SrcColor, "Src Color"),
    (
        MaterialPassBlendFactor::OneMinusSrcColor,
        "One Minus Src Color",
    ),
    (MaterialPassBlendFactor::SrcAlpha, "Src Alpha"),
    (
        MaterialPassBlendFactor::OneMinusSrcAlpha,
        "One Minus Src Alpha",
    ),
    (MaterialPassBlendFactor::DstColor, "Dst Color"),
    (
        MaterialPassBlendFactor::OneMinusDstColor,
        "One Minus Dst Color",
    ),
    (MaterialPassBlendFactor::DstAlpha, "Dst Alpha"),
    (
        MaterialPassBlendFactor::OneMinusDstAlpha,
        "One Minus Dst Alpha",
    ),
    (
        MaterialPassBlendFactor::SrcAlphaSaturated,
        "Src Alpha Saturated",
    ),
];
const OPS: &[(MaterialPassBlendOp, &str)] = &[
    (MaterialPassBlendOp::Add, "Add"),
    (MaterialPassBlendOp::Subtract, "Subtract"),
    (MaterialPassBlendOp::ReverseSubtract, "Reverse Subtract"),
    (MaterialPassBlendOp::Min, "Min"),
    (MaterialPassBlendOp::Max, "Max"),
];
const STENCIL_OPS: &[(MaterialPassStencilOp, &str)] = &[
    (MaterialPassStencilOp::Keep, "Keep"),
    (MaterialPassStencilOp::Zero, "Zero"),
    (MaterialPassStencilOp::Replace, "Replace"),
    (MaterialPassStencilOp::Invert, "Invert"),
    (MaterialPassStencilOp::IncrementClamp, "Increment Clamp"),
    (MaterialPassStencilOp::DecrementClamp, "Decrement Clamp"),
    (MaterialPassStencilOp::IncrementWrap, "Increment Wrap"),
    (MaterialPassStencilOp::DecrementWrap, "Decrement Wrap"),
];

fn depth_format(format: MaterialPassFormat) -> bool {
    matches!(
        format,
        MaterialPassFormat::Depth32Float
            | MaterialPassFormat::Depth32FloatStencil8
            | MaterialPassFormat::Depth24PlusStencil8
    )
}

fn valid_identifier(s: &str) -> bool {
    !s.is_empty()
        && (s.as_bytes()[0].is_ascii_alphabetic() || s.as_bytes()[0] == b'_')
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn target_refs(mat: &GraphonMaterial, name: &str) -> bool {
    mat.passes.iter().any(|pass| {
        pass.color
            .iter()
            .any(|c| matches!(&c.target, MaterialPassTarget::Custom { custom } if custom == name))
            || pass
                .depth
                .as_ref()
                .and_then(|d| d.target.as_ref())
                .is_some_and(
                    |t| matches!(t, MaterialPassTarget::Custom { custom } if custom == name),
                )
            || pass.reads.iter().any(|r| {
                r.material.is_none()
                    && matches!(&r.target, MaterialPassTarget::Custom { custom } if custom == name)
            })
    })
}

/// All supported material-local formats; renaming updates every local reference.
pub(super) fn targets_ui(ui: &mut egui::Ui, mat: &mut GraphonMaterial) -> bool {
    let mut dirty = false;
    ui.collapsing("Render Targets (локальные)", |ui| {
        let mut removed = None;
        let mut renamed = Vec::new();
        for index in 0..mat.targets.len() {
            let original = mat.targets[index].name.clone();
            let in_use = target_refs(mat, &original);
            let name_is_unique = mat.targets.iter().filter(|t| t.name == original).count() == 1;
            ui.push_id(("target", index), |ui| {
                ui.horizontal(|ui| {
                    ui.label("Имя");
                    let mut candidate = original.clone();
                    let edit =
                        ui.add(egui::TextEdit::singleline(&mut candidate).desired_width(140.0));
                    if edit.changed()
                        && valid_identifier(&candidate)
                        && !mat
                            .targets
                            .iter()
                            .enumerate()
                            .any(|(i, t)| i != index && t.name == candidate)
                    {
                        mat.targets[index].name = candidate.clone();
                        renamed.push((original.clone(), candidate));
                        dirty = true;
                    }
                    if ui
                        .add_enabled(!in_use, egui::Button::new("✕"))
                        .on_disabled_hover_text("Сначала снимите ссылки на target в проходах")
                        .clicked()
                    {
                        removed = Some(index);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Формат");
                    dirty |= select(ui, "format", &mut mat.targets[index].format, FORMATS);
                });
                ui.horizontal(|ui| {
                    ui.label("Масштаб");
                    dirty |= ui
                        .add(
                            egui::DragValue::new(&mut mat.targets[index].scale)
                                .range(0.25..=1.0)
                                .speed(0.01)
                                .prefix("×"),
                        )
                        .changed();
                });
                if !name_is_unique || !valid_identifier(&original) {
                    ui.colored_label(
                        egui::Color32::YELLOW,
                        "Имя должно быть уникальным WGSL-идентификатором",
                    );
                }
            });
        }
        for (old, new) in renamed {
            for pass in &mut mat.passes {
                for c in &mut pass.color {
                    if let MaterialPassTarget::Custom { custom } = &mut c.target {
                        if *custom == old {
                            *custom = new.clone();
                        }
                    }
                }
                if let Some(depth) = &mut pass.depth {
                    if let Some(MaterialPassTarget::Custom { custom }) = &mut depth.target {
                        if *custom == old {
                            *custom = new.clone();
                        }
                    }
                }
                for read in &mut pass.reads {
                    if read.material.is_none() {
                        if let MaterialPassTarget::Custom { custom } = &mut read.target {
                            if *custom == old {
                                *custom = new.clone();
                            }
                        }
                    }
                }
            }
        }
        if let Some(index) = removed {
            mat.targets.remove(index);
            dirty = true;
        }
        if ui.button("＋ Render Target").clicked() {
            let name = (1..)
                .map(|i| format!("target_{i}"))
                .find(|name| !mat.targets.iter().any(|t| &t.name == name))
                .expect("free render target name");
            mat.targets.push(MaterialPassTargetSpec {
                sample_count: 1,
                name,
                format: MaterialPassFormat::Rgba16Float,
                scale: 1.0,
            });
            dirty = true;
        }
    });
    dirty
}

#[derive(Clone, Copy)]
enum TargetUsage {
    Color,
    Depth,
    Read,
}

fn available_targets(
    specs: &[MaterialPassTargetSpec],
    usage: TargetUsage,
) -> Vec<MaterialPassTarget> {
    use MaterialFrameTarget as F;
    let frame: &[F] = match usage {
        TargetUsage::Color => &[
            F::Gbuffer0,
            F::Gbuffer1,
            F::Gbuffer2,
            F::LightBuffer,
            F::GiApplied,
            F::Fogged,
            F::Velocity,
            F::Mask,
        ],
        TargetUsage::Depth => &[F::Depth, F::DepthFade, F::DepthMerged],
        TargetUsage::Read => &[
            F::Gbuffer0,
            F::Gbuffer1,
            F::Gbuffer2,
            F::LightBuffer,
            F::GiApplied,
            F::Fogged,
            F::Depth,
            F::DepthFade,
            F::DepthMerged,
            F::Velocity,
            F::Mask,
        ],
    };
    let mut result: Vec<_> = frame
        .iter()
        .copied()
        .map(MaterialPassTarget::Frame)
        .collect();
    result.extend(
        specs
            .iter()
            .filter(|s| match usage {
                TargetUsage::Color => !depth_format(s.format),
                TargetUsage::Depth => depth_format(s.format),
                TargetUsage::Read => s.sample_count == 1,
            })
            .map(|s| MaterialPassTarget::Custom {
                custom: s.name.clone(),
            }),
    );
    result
}

fn target_combo(
    ui: &mut egui::Ui,
    id: impl Hash + std::fmt::Debug,
    value: &mut MaterialPassTarget,
    targets: &[MaterialPassTargetSpec],
    usage: TargetUsage,
) -> bool {
    let mut changed = false;
    let full_label = value.label();
    let abbreviated: String = full_label.chars().take(24).collect();
    let selected = if full_label.chars().count() > 24 {
        format!("{abbreviated}…")
    } else {
        full_label.clone()
    };
    let combo = egui::ComboBox::from_id_salt(id)
        .selected_text(selected)
        .show_ui(ui, |ui| {
            for target in available_targets(targets, usage) {
                if ui
                    .selectable_label(*value == target, target.label())
                    .clicked()
                {
                    if *value != target {
                        *value = target;
                        changed = true;
                    }
                }
            }
        });
    combo.response.on_hover_text(full_label);
    if !available_targets(targets, usage).contains(value) {
        ui.colored_label(egui::Color32::YELLOW, "⚠")
            .on_hover_text("Цель отсутствует или формат несовместим");
    }
    changed
}

fn default_blend_component() -> MaterialPassBlendComponent {
    MaterialPassBlendComponent {
        src: MaterialPassBlendFactor::One,
        dst: MaterialPassBlendFactor::Zero,
        op: MaterialPassBlendOp::Add,
    }
}

fn blend_component_ui(
    ui: &mut egui::Ui,
    name: &str,
    value: &mut MaterialPassBlendComponent,
) -> bool {
    let mut dirty = false;
    ui.label(name);
    ui.horizontal_wrapped(|ui| {
        dirty |= select(ui, ("src", name), &mut value.src, FACTORS);
        dirty |= select(ui, ("dst", name), &mut value.dst, FACTORS);
        dirty |= select(ui, ("op", name), &mut value.op, OPS);
    });
    dirty
}

fn blend_ui(ui: &mut egui::Ui, value: &mut MaterialPassBlend) -> bool {
    let mut dirty = false;
    let mut kind = match value {
        MaterialPassBlend::Replace => 0,
        MaterialPassBlend::Alpha => 1,
        MaterialPassBlend::Premultiplied => 2,
        MaterialPassBlend::Additive => 3,
        MaterialPassBlend::Multiply => 4,
        MaterialPassBlend::Custom { .. } => 5,
    };
    if select(
        ui,
        "blend",
        &mut kind,
        &[
            (0, "Replace"),
            (1, "Alpha"),
            (2, "Premultiplied"),
            (3, "Additive"),
            (4, "Multiply"),
            (5, "Custom"),
        ],
    ) {
        *value = match kind {
            0 => MaterialPassBlend::Replace,
            1 => MaterialPassBlend::Alpha,
            2 => MaterialPassBlend::Premultiplied,
            3 => MaterialPassBlend::Additive,
            4 => MaterialPassBlend::Multiply,
            _ => MaterialPassBlend::Custom {
                color: default_blend_component(),
                alpha: default_blend_component(),
            },
        };
        dirty = true;
    }
    if let MaterialPassBlend::Custom { color, alpha } = value {
        dirty |= blend_component_ui(ui, "Color", color);
        dirty |= blend_component_ui(ui, "Alpha", alpha);
    }
    dirty
}

fn color_ui(
    ui: &mut egui::Ui,
    colors: &mut Vec<MaterialPassColorTarget>,
    targets: &[MaterialPassTargetSpec],
) -> bool {
    let mut dirty = false;
    ui.collapsing(format!("Color Attachments ({})", colors.len()), |ui| {
        let mut removed = None;
        for (i, color) in colors.iter_mut().enumerate() {
            ui.push_id(("color", i), |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("#{i}"));
                    dirty |=
                        target_combo(ui, "target", &mut color.target, targets, TargetUsage::Color);
                    if ui.small_button("✕").clicked() {
                        removed = Some(i);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Load");
                    dirty |= select(ui, "load", &mut color.load, LOADS);
                    ui.label("Store");
                    dirty |= select(ui, "store", &mut color.store, STORES);
                });
                if color.load == MaterialPassLoad::Clear {
                    let clear = color.clear.get_or_insert([0.0; 4]);
                    ui.label("Clear RGBA");
                    ui.horizontal_wrapped(|ui| {
                        for channel in clear.iter_mut() {
                            dirty |= ui.add(egui::DragValue::new(channel).speed(0.01)).changed();
                        }
                    });
                }
                ui.horizontal(|ui| {
                    ui.label("Blend");
                    dirty |= blend_ui(ui, &mut color.blend);
                });
                ui.label("RGBA Write Mask");
                ui.horizontal(|ui| {
                    dirty |= ui.checkbox(&mut color.write.r, "R").changed();
                    dirty |= ui.checkbox(&mut color.write.g, "G").changed();
                    dirty |= ui.checkbox(&mut color.write.b, "B").changed();
                    dirty |= ui.checkbox(&mut color.write.a, "A").changed();
                });
                ui.separator();
            });
        }
        if let Some(i) = removed {
            colors.remove(i);
            dirty = true;
        }
        if ui.button("＋ Color Attachment").clicked() {
            colors.push(MaterialPassColorTarget {
                target: MaterialPassTarget::Frame(MaterialFrameTarget::GiApplied),
                load: MaterialPassLoad::Load,
                store: MaterialPassStore::Store,
                blend: MaterialPassBlend::Alpha,
                write: Default::default(),
                clear: None,
            });
            dirty = true;
        }
    });
    dirty
}

fn stencil_face_ui(ui: &mut egui::Ui, name: &str, face: &mut MaterialPassStencilFace) -> bool {
    let mut dirty = false;
    ui.collapsing(name, |ui| {
        ui.horizontal(|ui| {
            ui.label("Compare");
            dirty |= select(ui, "compare", &mut face.compare, COMPARES);
        });
        ui.horizontal(|ui| {
            ui.label("Pass");
            dirty |= select(ui, "pass", &mut face.pass, STENCIL_OPS);
        });
        ui.horizontal(|ui| {
            ui.label("Fail");
            dirty |= select(ui, "fail", &mut face.fail, STENCIL_OPS);
        });
        ui.horizontal(|ui| {
            ui.label("Depth Fail");
            dirty |= select(ui, "depth_fail", &mut face.depth_fail, STENCIL_OPS);
        });
    });
    dirty
}

fn depth_ui(
    ui: &mut egui::Ui,
    depth: &mut Option<MaterialPassDepth>,
    specs: &[MaterialPassTargetSpec],
) -> bool {
    let mut dirty = false;
    ui.collapsing("Depth / Stencil State", |ui| {
        let mut enabled = depth.is_some();
        if ui.checkbox(&mut enabled, "Depth Attachment").changed() {
            *depth = if enabled {
                Some(MaterialPassDepth {
                    target: Some(MaterialPassTarget::Frame(MaterialFrameTarget::Depth)),
                    compare: MaterialPassCompare::LessEqual,
                    write: false,
                    output: false,
                    load: MaterialPassLoad::Load,
                    store: MaterialPassStore::Store,
                    clear: 1.0,
                    stencil: None,
                })
            } else {
                None
            };
            dirty = true;
        }
        if let Some(d) = depth {
            ui.horizontal(|ui| {
                ui.label("Depth Target");
                let mut has_target = d.target.is_some();
                if ui.checkbox(&mut has_target, "").changed() {
                    d.target =
                        has_target.then_some(MaterialPassTarget::Frame(MaterialFrameTarget::Depth));
                    dirty = true;
                }
                if let Some(target) = &mut d.target {
                    dirty |= target_combo(ui, "depth_target", target, specs, TargetUsage::Depth);
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Compare");
                dirty |= select(ui, "depth_compare", &mut d.compare, COMPARES);
                dirty |= ui.checkbox(&mut d.write, "Z Write").changed();
                dirty |= ui.checkbox(&mut d.output, "Fragment Depth").changed();
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Load");
                dirty |= select(ui, "depth_load", &mut d.load, LOADS);
                ui.label("Store");
                dirty |= select(ui, "depth_store", &mut d.store, STORES);
                if d.load == MaterialPassLoad::Clear {
                    ui.label("Clear");
                    dirty |= ui
                        .add(
                            egui::DragValue::new(&mut d.clear)
                                .range(0.0..=1.0)
                                .speed(0.01),
                        )
                        .changed();
                }
            });
            let stencil_compatible = matches!(d.target.as_ref(), Some(MaterialPassTarget::Custom { custom })
                if specs.iter().any(|s| &s.name == custom && depth_format(s.format)));
            let mut has_stencil = d.stencil.is_some();
            if ui.add_enabled(stencil_compatible || has_stencil,
                egui::Checkbox::new(&mut has_stencil, "Stencil Test"))
                .on_disabled_hover_text("Нужен локальный Depth/Stencil target")
                .changed() {
                d.stencil = has_stencil.then_some(MaterialPassStencil {
                    reference: 0,
                    read_mask: 0xff,
                    write_mask: 0xff,
                    front: MaterialPassStencilFace::default(),
                    back: MaterialPassStencilFace::default(),
                });
                dirty = true;
            }
            if let Some(stencil) = &mut d.stencil {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Reference");
                    dirty |= ui
                        .add(egui::DragValue::new(&mut stencil.reference).range(0..=255))
                        .changed();
                    ui.label("Read Mask");
                    dirty |= ui
                        .add(egui::DragValue::new(&mut stencil.read_mask).range(0..=255))
                        .changed();
                    ui.label("Write Mask");
                    dirty |= ui
                        .add(egui::DragValue::new(&mut stencil.write_mask).range(0..=255))
                        .changed();
                });
                dirty |= stencil_face_ui(ui, "Front Face", &mut stencil.front);
                dirty |= stencil_face_ui(ui, "Back Face", &mut stencil.back);
                if d.target.as_ref().is_none_or(|t| match t {
                    MaterialPassTarget::Custom { custom } => !specs
                        .iter()
                        .any(|s| &s.name == custom && depth_format(s.format)),
                    MaterialPassTarget::Frame(_) => true,
                }) {
                    ui.small("Stencil требует совместимого depth-stencil target");
                }
            }
        }
    });
    dirty
}

fn phase_rank(phase: MaterialPassPhase) -> u8 {
    match phase {
        MaterialPassPhase::PreLighting => 0,
        MaterialPassPhase::PostLighting => 1,
        MaterialPassPhase::PostFogging => 2,
    }
}

pub(super) type PassCatalog = Vec<(String, MaterialPassPhase)>;
pub(super) type ExternalCatalog = Vec<(u64, String, PassCatalog)>;

pub(super) fn external_catalog(world: &World, exclude_uid: u64) -> ExternalCatalog {
    let mut items: ExternalCatalog = world
        .materials
        .iter()
        .filter(|(uid, _)| **uid != exclude_uid)
        .map(|(&uid, mat)| {
            (
                uid,
                world
                    .material_paths
                    .get(&uid)
                    .cloned()
                    .unwrap_or_else(|| mat.name.clone()),
                mat.passes
                    .iter()
                    .map(|p| (p.name.clone(), p.phase))
                    .collect(),
            )
        })
        .collect();
    items.sort_by(|a, b| a.1.cmp(&b.1));
    items
}

fn after_ui(
    ui: &mut egui::Ui,
    after: &mut Vec<String>,
    index: usize,
    phase: MaterialPassPhase,
    local: &PassCatalog,
    external: &ExternalCatalog,
) -> bool {
    let mut dirty = false;
    ui.collapsing(format!("Зависимости after ({})", after.len()), |ui| {
        ui.small("Поздние фазы и локальные циклы исключены; межматериальные зависимости проверяет рендерер.");
        for (i, (name, other_phase)) in local.iter().enumerate() {
            if i == index || phase_rank(*other_phase) > phase_rank(phase)
                || (*other_phase == phase && i > index) { continue; }
            let mut on = after.contains(name);
            if ui.checkbox(&mut on, format!("{} · {}", name, other_phase.label())).changed() {
                if on {
                    after.push(name.clone());
                } else {
                    after.retain(|v| v != name);
                }
                dirty = true;
            }
        }
        egui::ComboBox::from_id_salt("external_after")
            .selected_text("＋ Внешний проход")
            .show_ui(ui, |ui| {
                for (uid, mat_name, passes) in external {
                    for (pass_name, other_phase) in passes {
                        if phase_rank(*other_phase) > phase_rank(phase) { continue; }
                        let key = format!("{uid}/{pass_name}");
                        if !after.contains(&key) && ui.selectable_label(false, format!("{mat_name} / {pass_name}")).clicked() {
                            after.push(key);
                            dirty = true;
                        }
                    }
                }
            });
        let allowed: BTreeSet<String> = local.iter().enumerate()
            .filter(|(i, (_, other_phase))| {
                *i != index
                    && phase_rank(*other_phase) <= phase_rank(phase)
                    && (*other_phase != phase || *i < index)
            })
            .map(|(_, (name, _))| name.clone())
            .chain(external.iter().flat_map(|(uid, _, passes)| {
                passes.iter()
                    .filter(|(_, other_phase)| phase_rank(*other_phase) <= phase_rank(phase))
                    .map(move |(name, _)| format!("{uid}/{name}"))
            }))
            .collect();
        let mut remove = None;
        for (j, dep) in after.iter().enumerate() {
            if dep.contains('/') || !allowed.contains(dep) {
                ui.horizontal(|ui| {
                    ui.monospace(dep);
                    if !allowed.contains(dep) {
                        ui.colored_label(egui::Color32::YELLOW, "недопустима / не найдена");
                    }
                    if ui.small_button("✕").clicked() { remove = Some(j); }
                });
            }
        }
        if let Some(j) = remove { after.remove(j); dirty = true; }
    });
    dirty
}

/// Sample requires a filterable floating-point texture; depth, integer and
/// 32-bit float targets use textureLoad regardless of the previous choice.
fn can_sample_target(target: &MaterialPassTarget, specs: &[MaterialPassTargetSpec]) -> bool {
    match target {
        MaterialPassTarget::Frame(frame) => !matches!(
            frame,
            MaterialFrameTarget::Depth
                | MaterialFrameTarget::DepthFade
                | MaterialFrameTarget::DepthMerged
                | MaterialFrameTarget::Mask
        ),
        MaterialPassTarget::Custom { custom } => {
            specs.iter().find(|t| &t.name == custom).is_some_and(|t| {
                matches!(
                    t.format,
                    MaterialPassFormat::Rgba16Float
                        | MaterialPassFormat::Rgba8Unorm
                        | MaterialPassFormat::R16Float
                        | MaterialPassFormat::Rg8Unorm
                        | MaterialPassFormat::R8Unorm
                )
            })
        }
    }
}

fn reads_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    reads: &mut Vec<MaterialPassRead>,
    targets: &[MaterialPassTargetSpec],
) -> bool {
    use crate::content_browser::AssetKind;
    let mut dirty = false;
    ui.collapsing(
        format!("Чтение буферов / межматериальные связи ({})", reads.len()),
        |ui| {
            let mut removed = None;
            let known_names: Vec<_> = reads.iter().map(|r| r.name.clone()).collect();
            for (i, read) in reads.iter_mut().enumerate() {
                ui.push_id(("read", i), |ui| {
                    ui.horizontal(|ui| {
                        ui.label("WGSL имя");
                        let mut name = read.name.clone();
                        if ui.text_edit_singleline(&mut name).changed()
                            && valid_identifier(&name)
                            && !known_names
                                .iter()
                                .enumerate()
                                .any(|(j, old)| j != i && old == &name)
                        {
                            read.name = name;
                            dirty = true;
                        }
                        if ui.small_button("✕").clicked() {
                            removed = Some(i);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Материал");
                        let current = read.material.as_ref().map(|r| r.path.clone());
                        let picked = super::object_material::asset_pick_ui_labeled(
                            ui,
                            egui::Id::new(("read_mat", i)),
                            &[AssetKind::Material],
                            current.as_deref(),
                            current.as_deref().and_then(|path| path.rsplit('/').next()),
                        );
                        match picked {
                            super::object_material::PickChange::None => {}
                            super::object_material::PickChange::Clear => {
                                read.material = None;
                                dirty = true;
                            }
                            super::object_material::PickChange::Assign(rel) => {
                                match world.load_material_asset(&rel) {
                                    Ok(uid) => {
                                        let first = world
                                            .materials
                                            .get(&uid)
                                            .and_then(|m| m.targets.first());
                                        if let Some(first) = first {
                                            read.target = MaterialPassTarget::Custom {
                                                custom: first.name.clone(),
                                            };
                                            read.material = Some(GesRef { uid, path: rel });
                                            read.access = MaterialPassReadAccess::Load;
                                            dirty = true;
                                        } else {
                                            ui.colored_label(
                                                egui::Color32::YELLOW,
                                                "У материала нет Render Targets для чтения",
                                            );
                                        }
                                    }
                                    Err(e) => {
                                        ui.colored_label(egui::Color32::RED, e);
                                    }
                                }
                            }
                        }
                    });
                    let target_specs = read
                        .material
                        .as_ref()
                        .and_then(|r| world.materials.get(&r.uid))
                        .map(|m| m.targets.clone())
                        .unwrap_or_else(|| targets.to_vec());
                    ui.horizontal(|ui| {
                        ui.label("Source");
                        dirty |= target_combo(
                            ui,
                            "source",
                            &mut read.target,
                            &target_specs,
                            TargetUsage::Read,
                        );
                        ui.label("Access");
                        let sample_ok = can_sample_target(&read.target, &target_specs);
                        if !sample_ok && read.access == MaterialPassReadAccess::Sample {
                            read.access = MaterialPassReadAccess::Load;
                            dirty = true;
                        }
                        let access_options: &[(MaterialPassReadAccess, &str)] = if sample_ok {
                            &[
                                (MaterialPassReadAccess::Sample, "Sample"),
                                (MaterialPassReadAccess::Load, "Load"),
                            ]
                        } else {
                            &[(MaterialPassReadAccess::Load, "Load")]
                        };
                        dirty |= select(ui, "access", &mut read.access, access_options);
                        if !sample_ok {
                            ui.small("Нужен textureLoad (нефильтруемый формат)");
                        }
                    });
                    ui.separator();
                });
            }
            if let Some(i) = removed {
                reads.remove(i);
                dirty = true;
            }
            if ui.button("＋ Read Binding").clicked() {
                let name = (1..)
                    .map(|i| format!("read_{i}"))
                    .find(|candidate| !reads.iter().any(|r| &r.name == candidate))
                    .expect("free read name");
                reads.push(MaterialPassRead {
                    name,
                    target: MaterialPassTarget::Frame(MaterialFrameTarget::GiApplied),
                    material: None,
                    access: MaterialPassReadAccess::Sample,
                });
                dirty = true;
            }
        },
    );
    dirty
}

fn pass_params_ui(
    ui: &mut egui::Ui,
    world: &World,
    _session: &mut EditorSession,
    pass: &mut GraphonMaterialPass,
) -> bool {
    let mut dirty = false;
    ui.collapsing(
        format!(
            "Параметры и Keywords ({} / {})",
            pass.params.len(),
            pass.keywords.len()
        ),
        |ui| {
            let params = pass
                .shader
                .as_ref()
                .and_then(|r| world.shader_uid_of(&r.path))
                .and_then(|uid| world.shader_graphs.get(&uid))
                .map(|g| g.params.clone())
                .unwrap_or_default();
            let textures = world.texture_names();
            let valid_keys: BTreeSet<String> = params.iter().map(|p| p.name.clone()).collect();
            for param in &params {
                let name = &param.name;
                ui.push_id(("param", name), |ui| {
                    let keyworded = param.is_static
                        && matches!(param.default, SgParamValue::Bool(_))
                        && pass.keywords.contains(name);
                    let mut value = pass
                        .params
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| param.default.clone());
                    ui.horizontal(|ui| {
                        ui.label(name);
                        if keyworded {
                            ui.weak("Keyword: true");
                        } else if crate::sg_blackboard::param_value_ui(
                            ui,
                            egui::Id::new("value"),
                            &mut value,
                            &textures,
                            param.range,
                            false,
                            param.options.as_deref(),
                            true,
                        ) {
                            pass.params.insert(name.clone(), value.clone());
                            dirty = true;
                        }
                        if pass.params.contains_key(name) && ui.small_button("Сброс").clicked()
                        {
                            pass.params.remove(name);
                            dirty = true;
                        }
                    });
                    if let SgParamValue::Texture(t) = &mut value {
                        if crate::sg_blackboard::texture_transform_ui(ui, egui::Id::new("uv"), t) {
                            pass.params
                                .insert(name.clone(), SgParamValue::Texture(t.clone()));
                            dirty = true;
                        }
                    }
                    if let Some(_count) = param.count {
                        if super::object_material::array_override_rows_ui(
                            ui,
                            param,
                            &mut pass.params,
                        ) {
                            dirty = true;
                        }
                    }
                    if param.is_static && matches!(param.default, SgParamValue::Bool(_)) {
                        let mut on = pass.keywords.contains(name);
                        if ui
                            .checkbox(&mut on, "Keyword (статический вариант)")
                            .changed()
                        {
                            if on {
                                pass.keywords.insert(name.clone());
                            } else {
                                pass.keywords.remove(name);
                            }
                            dirty = true;
                        }
                    }
                });
            }
            let unknown: Vec<_> = pass
                .params
                .keys()
                .filter(|k| {
                    !valid_keys.contains(*k)
                        && !params
                            .iter()
                            .any(|p| p.count.is_some() && k.starts_with(&format!("{}[", p.name)))
                })
                .cloned()
                .collect();
            for k in unknown {
                ui.horizontal(|ui| {
                    ui.colored_label(egui::Color32::YELLOW, format!("Неизвестный параметр: {k}"));
                    if ui.small_button("Удалить").clicked() {
                        pass.params.remove(&k);
                        dirty = true;
                    }
                });
            }
            let invalid: Vec<_> = pass
                .keywords
                .iter()
                .filter(|key| {
                    !params.iter().any(|p| {
                        p.name == **key && p.is_static && matches!(p.default, SgParamValue::Bool(_))
                    })
                })
                .cloned()
                .collect();
            for k in invalid {
                ui.horizontal(|ui| {
                    ui.colored_label(egui::Color32::YELLOW, format!("Неизвестный keyword: {k}"));
                    if ui.small_button("Удалить").clicked() {
                        pass.keywords.remove(&k);
                        dirty = true;
                    }
                });
            }
        },
    );
    dirty
}

pub(super) fn pass_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    pass: &mut GraphonMaterialPass,
    index: usize,
    targets: &[MaterialPassTargetSpec],
    local: &PassCatalog,
    external: &ExternalCatalog,
) -> bool {
    let mut dirty = false;
    ui.collapsing(
        "Расширенные настройки прохода",
        |ui| {
            ui.horizontal(|ui| {
                ui.label("Cull");
                dirty |= select(
                    ui,
                    ("pass_cull", index),
                    &mut pass.cull,
                    &[
                        (SgCull::Off, "Off"),
                        (SgCull::Back, "Back"),
                        (SgCull::Front, "Front"),
                    ],
                );
            });
            dirty |= after_ui(ui, &mut pass.after, index, pass.phase, local, external);
            dirty |= color_ui(ui, &mut pass.color, targets);
            dirty |= depth_ui(ui, &mut pass.depth, targets);
            dirty |= reads_ui(ui, world, &mut pass.reads, targets);
            dirty |= pass_params_ui(ui, world, session, pass);
        },
    );
    dirty
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn target_identifier_and_compatible_formats() {
        assert!(valid_identifier("target_7"));
        assert!(!valid_identifier("7target"));
        assert!(!valid_identifier("two words"));
        assert!(depth_format(MaterialPassFormat::Depth24PlusStencil8));
        assert!(!depth_format(MaterialPassFormat::Rgba16Float));
    }

    #[test]
    fn target_candidates_have_correct_kind() {
        let specs = vec![
            MaterialPassTargetSpec {
                sample_count: 1,
                name: "color".into(),
                format: MaterialPassFormat::Rgba16Float,
                scale: 1.0,
            },
            MaterialPassTargetSpec {
                sample_count: 1,
                name: "depth".into(),
                format: MaterialPassFormat::Depth24PlusStencil8,
                scale: 1.0,
            },
        ];
        let color = available_targets(&specs, TargetUsage::Color);
        let depth = available_targets(&specs, TargetUsage::Depth);
        assert!(color.contains(&MaterialPassTarget::Custom {
            custom: "color".into()
        }));
        assert!(!color.contains(&MaterialPassTarget::Custom {
            custom: "depth".into()
        }));
        assert!(depth.contains(&MaterialPassTarget::Custom {
            custom: "depth".into()
        }));
    }

    #[test]
    fn target_ref_prevents_removal() {
        let mut mat = GraphonMaterial::new("test");
        mat.targets.push(MaterialPassTargetSpec {
            sample_count: 1,
            name: "rt".into(),
            format: MaterialPassFormat::Rgba16Float,
            scale: 1.0,
        });
        let mut pass = GraphonMaterialPass::new("post");
        pass.color.push(MaterialPassColorTarget {
            target: MaterialPassTarget::Custom {
                custom: "rt".into(),
            },
            load: MaterialPassLoad::Load,
            store: MaterialPassStore::Store,
            blend: MaterialPassBlend::Replace,
            write: Default::default(),
            clear: None,
        });
        mat.passes.push(pass);
        assert!(target_refs(&mat, "rt"));
    }
}

#[cfg(test)]
mod read_access_tests {
    use super::*;
    #[test]
    fn sample_requires_filterable_target() {
        let specs = vec![
            MaterialPassTargetSpec {
                sample_count: 1,
                name: "color".into(),
                format: MaterialPassFormat::Rgba16Float,
                scale: 1.0,
            },
            MaterialPassTargetSpec {
                sample_count: 1,
                name: "integer".into(),
                format: MaterialPassFormat::R32Uint,
                scale: 1.0,
            },
            MaterialPassTargetSpec {
                sample_count: 1,
                name: "float32".into(),
                format: MaterialPassFormat::R32Float,
                scale: 1.0,
            },
        ];
        for name in ["integer", "float32"] {
            assert!(!can_sample_target(
                &MaterialPassTarget::Custom {
                    custom: name.into()
                },
                &specs
            ));
        }
        assert!(can_sample_target(
            &MaterialPassTarget::Custom {
                custom: "color".into()
            },
            &specs
        ));
        assert!(!can_sample_target(
            &MaterialPassTarget::Frame(MaterialFrameTarget::Depth),
            &specs
        ));
    }
}
