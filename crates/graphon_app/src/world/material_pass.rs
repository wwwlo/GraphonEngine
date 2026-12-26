//! Резолв pass-list многопроходного материала (`.gmat` v2): app-типы →
//! render-снапшот. Здесь только данные и проверки; аллокация текстур,
//! пайплайны и порядок проходов — в `graphon_render`.

use std::collections::{BTreeMap, BTreeSet};

use graphon_render::material_pass::{
    FrameTarget, MaterialPassLayout, PassColorLayout, PassDepthLayout, PassExecution, PassPhase,
    PassReadAccess, PassReadLayout, PassReadType, PassTarget,
};
use graphon_render::snapshot::{
    InstanceSnapshot, MaterialPassSnapshot, MaterialPipelineSnapshot, MaterialTargetSnapshot,
    SgFrameGraph,
};
use wgpu::{
    BlendComponent, BlendFactor, BlendOperation, BlendState, Color, ColorWrites, CompareFunction,
    LoadOp, StencilFaceState, StencilOperation, StencilState, StoreOp, TextureFormat,
};

use crate::graphon_material::{
    GraphonMaterial, MaterialPassBlend, MaterialPassBlendComponent, MaterialPassBlendFactor,
    MaterialPassBlendOp, MaterialPassColorWrite, MaterialPassCompare, MaterialPassDepth,
    MaterialPassExecution, MaterialPassFormat, MaterialPassLoad, MaterialPassPhase,
    MaterialPassRead, MaterialPassStencil, MaterialPassStencilFace, MaterialPassStencilOp,
    MaterialPassStore, MaterialPassTarget,
};

use super::World;

impl World {
    /// Pass-chain'ы всех `.gmat`, реально используемых видимыми инстансами.
    /// Возвращает также pass-графы для `RenderSnapshot.surface_graphs`.
    pub(crate) fn material_pipeline_snapshots(
        &self,
        instances: &[InstanceSnapshot],
    ) -> (Vec<MaterialPipelineSnapshot>, Vec<SgFrameGraph>) {
        let mut uids = BTreeSet::new();
        for inst in instances {
            if inst.material.material_asset != 0 {
                uids.insert(inst.material.material_asset);
            }
        }
        let mut pipelines = Vec::new();
        let mut graphs = Vec::new();
        for uid in uids {
            let Some(mat) = self.materials.get(&uid) else {
                continue;
            };
            if mat.passes.is_empty() {
                continue;
            }
            let (pipeline, mut entries) = self.material_pipeline_of(uid, mat);
            graphs.append(&mut entries);
            pipelines.push(pipeline);
        }
        (pipelines, graphs)
    }

    fn material_pipeline_of(
        &self,
        uid: u64,
        mat: &GraphonMaterial,
    ) -> (MaterialPipelineSnapshot, Vec<SgFrameGraph>) {
        let targets: Vec<MaterialTargetSnapshot> = mat
            .targets
            .iter()
            .map(|t| MaterialTargetSnapshot {
                sample_count: t.sample_count,
                owner: uid,
                name: t.name.clone(),
                format: format_of(t.format),
                scale: t.scale.clamp(0.25, 1.0),
            })
            .collect();
        let mut name_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for p in &mat.passes {
            *name_counts.entry(p.name.as_str()).or_default() += 1;
        }

        let mut passes = Vec::new();
        let mut graphs = Vec::new();
        for (order, p) in mat.passes.iter().enumerate() {
            let mut pass = MaterialPassSnapshot {
                name: p.name.clone(),
                order,
                phase: phase_of(p.phase),
                shader: 0,
                identity_hash: 0,
                params_key: 0,
                statics_key: 0,
                layout: MaterialPassLayout::default(),
                targets: targets.clone(),
                after: p.after.clone(),
                error: None,
            };
            if name_counts.get(p.name.as_str()).copied().unwrap_or(0) > 1 {
                pass.error = Some(format!(
                    "проход «{}»: имя повторяется в pass-list — имена проходов должны быть уникальны",
                    p.name
                ));
                passes.push(pass);
                continue;
            }
            let Some(shader_uid) = p.shader.as_ref().and_then(|r| self.shader_uid_of_ref(r)) else {
                pass.error = Some(format!("проход «{}»: шейдер не найден", p.name));
                passes.push(pass);
                continue;
            };
            if self.shader_kind_of(shader_uid) != Some(graphon_render::SgKind::MaterialPass) {
                pass.error = Some(format!(
                    "проход «{}»: шейдер uid {shader_uid} — не MaterialPass",
                    p.name
                ));
                passes.push(pass);
                continue;
            }
            if let Some(e) = self.validate_after(uid, mat, order, p) {
                pass.error = Some(e);
                passes.push(pass);
                continue;
            }
            if let Some(e) = self.validate_read_dependencies(uid, mat, order, p) {
                pass.error = Some(e);
                passes.push(pass);
                continue;
            }
            pass.shader = shader_uid;
            let params = self.material_pass_params(shader_uid, p);
            let mut entries = self.sg_frame_entries(std::iter::once((shader_uid, params)));
            if let Some(entry) = entries.pop() {
                pass.identity_hash = entry.identity_hash;
                pass.params_key = entry.params_key;
                pass.statics_key = graphon_render::ShaderGraph::static_hash_of(&entry.statics);
                graphs.push(entry);
            }
            let layout = self.material_pass_layout(uid, mat, p);
            match layout.and_then(|l| l.validate().map(|_| l)) {
                Ok(l) => pass.layout = l,
                Err(e) => pass.error = Some(format!("проход «{}»: {e}", p.name)),
            }
            passes.push(pass);
        }
        (
            MaterialPipelineSnapshot {
                uid,
                base_pass: mat.base_pass,
                passes,
            },
            graphs,
        )
    }

    fn material_pass_params(
        &self,
        shader_uid: u64,
        p: &crate::graphon_material::GraphonMaterialPass,
    ) -> BTreeMap<String, graphon_render::shader_graph::SgParamValue> {
        use graphon_render::shader_graph::SgParamValue;

        let mut params = p.params.clone();
        if p.keywords.is_empty() {
            return params;
        }
        let mut matched = 0usize;
        if let Some(graph) = self.shader_graphs.get(&shader_uid) {
            for param in &graph.params {
                if param.is_static
                    && p.keywords.contains(&param.name)
                    && matches!(param.default, SgParamValue::Bool(_))
                {
                    params.insert(param.name.clone(), SgParamValue::Bool(true));
                    matched += 1;
                }
            }
        }
        if matched != p.keywords.len() {
            log::warn!(
                "MaterialPass «{}»: {} keywords не совпали со стат-bool графа — игнорируются",
                p.name,
                p.keywords.len() - matched
            );
        }
        params
    }

    fn validate_after(
        &self,
        uid: u64,
        mat: &GraphonMaterial,
        order: usize,
        p: &crate::graphon_material::GraphonMaterialPass,
    ) -> Option<String> {
        for a in &p.after {
            if let Some((owner, name)) = a.split_once('/') {
                let Some(owner) = owner.parse::<u64>().ok() else {
                    return Some(format!(
                        "проход «{}»: after «{a}» — uid должен быть числом",
                        p.name
                    ));
                };
                let Some(other) = self.materials.get(&owner) else {
                    return Some(format!(
                        "проход «{}»: after «{a}» — материал не загружен",
                        p.name
                    ));
                };
                let found: Vec<_> = other
                    .passes
                    .iter()
                    .enumerate()
                    .filter(|(_, x)| x.name == name)
                    .collect();
                if found.is_empty() {
                    return Some(format!(
                        "проход «{}»: after «{a}» — у материала нет прохода «{name}»",
                        p.name
                    ));
                }
                if found.len() > 1 {
                    return Some(format!(
                        "проход «{}»: after «{a}» неоднозначен — имя «{name}» повторяется",
                        p.name
                    ));
                }
                let (producer_order, producer) = found[0];
                if phase_rank(producer.phase) > phase_rank(p.phase) {
                    return Some(format!(
                        "проход «{}»: after «{a}» указывает на более позднюю фазу",
                        p.name
                    ));
                }
                if owner == uid && producer.phase == p.phase {
                    if producer_order == order {
                        return Some(format!(
                            "проход «{}»: after не может ссылаться на сам проход",
                            p.name
                        ));
                    }
                    if producer_order > order {
                        return Some(format!(
                            "проход «{}»: after «{a}» ссылается на более поздний проход той же фазы и создаёт цикл порядка",
                            p.name
                        ));
                    }
                }
            } else {
                let found: Vec<_> = mat
                    .passes
                    .iter()
                    .enumerate()
                    .filter(|(_, x)| x.name == *a)
                    .collect();
                if found.is_empty() {
                    return Some(format!(
                        "проход «{}»: after «{a}» — нет такого прохода в материале uid {uid}",
                        p.name
                    ));
                }
                if found.len() > 1 {
                    return Some(format!(
                        "проход «{}»: after «{a}» неоднозначен — имя прохода повторяется",
                        p.name
                    ));
                }
                let (producer_order, producer) = found[0];
                if producer_order == order {
                    return Some(format!(
                        "проход «{}»: after не может ссылаться на сам проход",
                        p.name
                    ));
                }
                if phase_rank(producer.phase) > phase_rank(p.phase) {
                    return Some(format!(
                        "проход «{}»: after «{a}» указывает на более позднюю фазу",
                        p.name
                    ));
                }
                if producer.phase == p.phase && producer_order > order {
                    return Some(format!(
                        "проход «{}»: after «{a}» ссылается на более поздний проход той же фазы и создаёт цикл порядка",
                        p.name
                    ));
                }
            }
        }
        None
    }

    fn validate_read_dependencies(
        &self,
        uid: u64,
        mat: &GraphonMaterial,
        order: usize,
        p: &crate::graphon_material::GraphonMaterialPass,
    ) -> Option<String> {
        for read in &p.reads {
            let MaterialPassTarget::Custom { custom } = &read.target else {
                continue;
            };
            let (owner, source) = if let Some(ext) = &read.material {
                let Some(owner) = self.external_material_uid(ext) else {
                    return Some(format!(
                        "проход «{}»: read «{}» — внешний материал не найден",
                        p.name, read.name
                    ));
                };
                let Some(source) = self.materials.get(&owner) else {
                    return Some(format!(
                        "проход «{}»: read «{}» — внешний материал uid {owner} не загружен",
                        p.name, read.name
                    ));
                };
                (owner, source)
            } else {
                (uid, mat)
            };

            let writers: Vec<_> = source
                .passes
                .iter()
                .enumerate()
                .filter(|(_, writer)| pass_writes_custom(writer, custom))
                .collect();
            if writers.is_empty() {
                continue;
            }

            if owner == uid
                && writers
                    .iter()
                    .any(|(writer_order, writer)| writer.phase == p.phase && *writer_order >= order)
            {
                return Some(format!(
                    "проход «{}»: read «{}» читает custom:{custom} до его записи в той же фазе",
                    p.name, read.name
                ));
            }

            if !writers
                .iter()
                .any(|(_, writer)| phase_rank(writer.phase) <= phase_rank(p.phase))
            {
                return Some(format!(
                    "проход «{}»: read «{}» читает custom:{custom}, который пишется только в более поздней фазе",
                    p.name, read.name
                ));
            }
        }
        None
    }

    pub(super) fn shader_uid_of_ref(&self, r: &crate::scene::GesRef) -> Option<u64> {
        if r.uid != 0
            && (self.shader_graphs.contains_key(&r.uid) || self.shader_codes.contains_key(&r.uid))
        {
            return Some(r.uid);
        }
        self.shader_uid_of(&r.path)
            .or_else(|| self.shader_code_uid_of(&r.path))
    }

    fn external_material_uid(&self, r: &crate::scene::GesRef) -> Option<u64> {
        if r.uid != 0 && self.materials.contains_key(&r.uid) {
            return Some(r.uid);
        }
        self.material_asset_uid_of(&r.path)
    }

    fn resolve_target(
        &self,
        uid: u64,
        mat: &GraphonMaterial,
        t: &MaterialPassTarget,
    ) -> Result<(PassTarget, TextureFormat, f32, u32), String> {
        match t {
            MaterialPassTarget::Frame(f) => {
                let ft = frame_target_of(*f);
                Ok((PassTarget::Frame(ft), self.frame_target_format(ft), 1.0, 1))
            }
            MaterialPassTarget::Custom { custom } => {
                let spec = mat
                    .targets
                    .iter()
                    .find(|s| s.name == *custom)
                    .ok_or_else(|| format!("target custom:{custom} не объявлен в targets"))?;
                Ok((
                    PassTarget::Custom {
                        owner: uid,
                        name: custom.clone(),
                    },
                    format_of(spec.format),
                    spec.scale.clamp(0.25, 1.0),
                    spec.sample_count,
                ))
            }
        }
    }

    fn resolve_read_target(
        &self,
        uid: u64,
        mat: &GraphonMaterial,
        r: &MaterialPassRead,
    ) -> Result<(PassTarget, TextureFormat, f32, u32), String> {
        let Some(ext) = &r.material else {
            return self.resolve_target(uid, mat, &r.target);
        };
        let owner = self
            .external_material_uid(ext)
            .ok_or_else(|| format!("read «{}»: материал не найден", r.name))?;
        let other = self
            .materials
            .get(&owner)
            .ok_or_else(|| format!("read «{}»: материал uid {owner} не загружен", r.name))?;
        match &r.target {
            MaterialPassTarget::Frame(f) => {
                let ft = frame_target_of(*f);
                Ok((PassTarget::Frame(ft), self.frame_target_format(ft), 1.0, 1))
            }
            MaterialPassTarget::Custom { custom } => {
                let spec = other
                    .targets
                    .iter()
                    .find(|s| s.name == *custom)
                    .ok_or_else(|| {
                        format!(
                            "read «{}»: custom:{custom} не объявлен у материала uid {owner}",
                            r.name
                        )
                    })?;
                Ok((
                    PassTarget::Custom {
                        owner,
                        name: custom.clone(),
                    },
                    format_of(spec.format),
                    spec.scale.clamp(0.25, 1.0),
                    spec.sample_count,
                ))
            }
        }
    }

    fn material_pass_layout(
        &self,
        uid: u64,
        mat: &GraphonMaterial,
        p: &crate::graphon_material::GraphonMaterialPass,
    ) -> Result<MaterialPassLayout, String> {
        let mut colors = Vec::with_capacity(p.color.len());
        let mut attachments: BTreeSet<PassTarget> = BTreeSet::new();
        let mut scales: Vec<f32> = Vec::new();
        let mut sample_counts = Vec::new();
        for c in &p.color {
            let (target, format, scale, samples) = self.resolve_target(uid, mat, &c.target)?;
            self.check_frame_available(&target, p.phase)?;
            if !attachments.insert(target.clone()) {
                return Err(format!("target {} прикреплён дважды", target.label()));
            }
            scales.push(scale);
            sample_counts.push(samples);
            colors.push(PassColorLayout {
                target,
                format,
                blend: blend_of(c.blend),
                write: writes_of(&c.write),
                load: color_load_of(c.load, c.clear),
                store: store_of(c.store),
            });
        }
        let depth = match &p.depth {
            None => None,
            Some(d) => {
                let layout = self.depth_layout(uid, mat, p.phase, d)?;
                if !attachments.insert(layout.target.clone()) {
                    return Err(format!(
                        "depth target {} прикреплён дважды",
                        layout.target.label()
                    ));
                }
                if let Some(t) = &d.target {
                    let (_, _, scale, samples) = self.resolve_target(uid, mat, t)?;
                    scales.push(scale);
                    sample_counts.push(samples);
                }
                Some(layout)
            }
        };
        if let Some(first) = scales.first() {
            if let Some(other) = scales.iter().find(|s| s.to_bits() != first.to_bits()) {
                return Err(format!(
                    "вложения пасса имеют разный scale ({first:.3} vs {other:.3}) — wgpu требует равные размеры"
                ));
            }
        }
        let mut reads = Vec::with_capacity(p.reads.len());
        for r in &p.reads {
            let (target, format, _, samples) = self.resolve_read_target(uid, mat, r)?;
            if samples != 1 {
                return Err(format!(
                    "read {}: multisampled targets require a typed Free Graph textureLoad",
                    r.name
                ));
            }
            self.check_frame_available(&target, p.phase)?;
            if attachments.contains(&target) {
                return Err(format!(
                    "read «{}»: target {} одновременно attachment и texture — feedback запрещён",
                    r.name,
                    target.label()
                ));
            }
            reads.push(PassReadLayout {
                name: r.name.clone(),
                target,
                ty: read_type_of(format),
                access: match r.access {
                    crate::graphon_material::MaterialPassReadAccess::Sample => {
                        PassReadAccess::Sample
                    }
                    crate::graphon_material::MaterialPassReadAccess::Load => PassReadAccess::Load,
                },
            });
        }
        let n = sample_counts.first().copied().unwrap_or(1);
        if sample_counts.iter().any(|&v| v != n) {
            return Err("attachments must use the same sample_count".into());
        }
        Ok(MaterialPassLayout {
            samples: graphon_render::material_pass::PassSampleCount::from_count(n)?,
            phase: phase_of(p.phase),
            execution: execution_of(p.execution),
            colors,
            depth,
            reads,
            cull: p.cull,
        })
    }

    fn depth_layout(
        &self,
        uid: u64,
        mat: &GraphonMaterial,
        phase: MaterialPassPhase,
        d: &MaterialPassDepth,
    ) -> Result<PassDepthLayout, String> {
        let Some(t) = &d.target else {
            return Err("depth-блок без target".into());
        };
        let (target, format, _, _) = self.resolve_target(uid, mat, t)?;
        self.check_frame_available(&target, phase)?;
        Ok(PassDepthLayout {
            target,
            format,
            compare: compare_of(d.compare),
            write: d.write,
            output: d.output,
            load: depth_load_of(d.load, d.clear),
            store: store_of(d.store),
            stencil: d.stencil.as_ref().map(stencil_state_of),
            reference: d.stencil.as_ref().map(|s| s.reference).unwrap_or(0),
        })
    }

    fn check_frame_available(
        &self,
        target: &PassTarget,
        phase: MaterialPassPhase,
    ) -> Result<(), String> {
        if let PassTarget::Frame(f) = target {
            if !f.available_at(phase_of(phase)) {
                return Err(format!(
                    "target {} недоступен в фазе {}",
                    f.label(),
                    phase.label()
                ));
            }
        }
        Ok(())
    }

    fn frame_target_format(&self, t: FrameTarget) -> TextureFormat {
        use graphon_render::passes::gbuffer::{gbuffer_formats, DEPTH_FORMAT, VELOCITY_FORMAT};
        match t {
            FrameTarget::Gbuffer0 => gbuffer_formats(self.normals_mode)[0],
            FrameTarget::Gbuffer1 => gbuffer_formats(self.normals_mode)[1],
            FrameTarget::Gbuffer2 => gbuffer_formats(self.normals_mode)[2],
            FrameTarget::LightBuffer | FrameTarget::GiApplied | FrameTarget::Fogged => {
                graphon_render::passes::gbuffer::light_buffer_format()
            }
            FrameTarget::Depth | FrameTarget::DepthFade | FrameTarget::DepthMerged => DEPTH_FORMAT,
            FrameTarget::Velocity => VELOCITY_FORMAT,
            FrameTarget::Mask => TextureFormat::R32Uint,
        }
    }
}

fn phase_rank(p: MaterialPassPhase) -> u8 {
    match p {
        MaterialPassPhase::PreLighting => 0,
        MaterialPassPhase::PostLighting => 1,
        MaterialPassPhase::PostFogging => 2,
    }
}

fn pass_writes_custom(pass: &crate::graphon_material::GraphonMaterialPass, custom: &str) -> bool {
    pass.color.iter().any(|color| {
        matches!(
            &color.target,
            MaterialPassTarget::Custom { custom: name } if name == custom
        )
    }) || pass
        .depth
        .as_ref()
        .and_then(|depth| depth.target.as_ref())
        .is_some_and(|target| {
            matches!(
                target,
                MaterialPassTarget::Custom { custom: name } if name == custom
            )
        })
}

fn phase_of(p: MaterialPassPhase) -> PassPhase {
    match p {
        MaterialPassPhase::PreLighting => PassPhase::PreLighting,
        MaterialPassPhase::PostLighting => PassPhase::PostLighting,
        MaterialPassPhase::PostFogging => PassPhase::PostFogging,
    }
}

fn execution_of(execution: MaterialPassExecution) -> PassExecution {
    match execution {
        MaterialPassExecution::Geometry => PassExecution::Geometry,
        MaterialPassExecution::Fullscreen => PassExecution::Fullscreen,
    }
}

fn frame_target_of(t: crate::graphon_material::MaterialFrameTarget) -> FrameTarget {
    use crate::graphon_material::MaterialFrameTarget as F;
    match t {
        F::Gbuffer0 => FrameTarget::Gbuffer0,
        F::Gbuffer1 => FrameTarget::Gbuffer1,
        F::Gbuffer2 => FrameTarget::Gbuffer2,
        F::LightBuffer => FrameTarget::LightBuffer,
        F::GiApplied => FrameTarget::GiApplied,
        F::Fogged => FrameTarget::Fogged,
        F::Depth => FrameTarget::Depth,
        F::DepthFade => FrameTarget::DepthFade,
        F::DepthMerged => FrameTarget::DepthMerged,
        F::Velocity => FrameTarget::Velocity,
        F::Mask => FrameTarget::Mask,
    }
}

fn format_of(f: MaterialPassFormat) -> TextureFormat {
    match f {
        MaterialPassFormat::Rgba16Float => TextureFormat::Rgba16Float,
        MaterialPassFormat::Rgba8Unorm => TextureFormat::Rgba8Unorm,
        MaterialPassFormat::Rgba32Float => TextureFormat::Rgba32Float,
        MaterialPassFormat::R32Float => TextureFormat::R32Float,
        MaterialPassFormat::R16Float => TextureFormat::R16Float,
        MaterialPassFormat::Rg8Unorm => TextureFormat::Rg8Unorm,
        MaterialPassFormat::R8Unorm => TextureFormat::R8Unorm,
        MaterialPassFormat::R32Uint => TextureFormat::R32Uint,
        MaterialPassFormat::Rgba8Uint => TextureFormat::Rgba8Uint,
        MaterialPassFormat::Depth32Float => TextureFormat::Depth32Float,
        MaterialPassFormat::Depth32FloatStencil8 => TextureFormat::Depth32FloatStencil8,
        MaterialPassFormat::Depth24PlusStencil8 => TextureFormat::Depth24PlusStencil8,
    }
}

fn color_load_of(load: MaterialPassLoad, clear: Option<[f32; 4]>) -> LoadOp<Color> {
    match load {
        MaterialPassLoad::Load => LoadOp::Load,
        MaterialPassLoad::Clear => {
            let c = clear.unwrap_or([0.0, 0.0, 0.0, 0.0]);
            LoadOp::Clear(Color {
                r: c[0] as f64,
                g: c[1] as f64,
                b: c[2] as f64,
                a: c[3] as f64,
            })
        }
    }
}

fn depth_load_of(load: MaterialPassLoad, clear: f32) -> LoadOp<f32> {
    match load {
        MaterialPassLoad::Load => LoadOp::Load,
        MaterialPassLoad::Clear => LoadOp::Clear(clear),
    }
}

fn store_of(store: MaterialPassStore) -> StoreOp {
    match store {
        MaterialPassStore::Store => StoreOp::Store,
        MaterialPassStore::Discard => StoreOp::Discard,
    }
}

fn writes_of(w: &MaterialPassColorWrite) -> ColorWrites {
    let mut out = ColorWrites::empty();
    if w.r {
        out |= ColorWrites::RED;
    }
    if w.g {
        out |= ColorWrites::GREEN;
    }
    if w.b {
        out |= ColorWrites::BLUE;
    }
    if w.a {
        out |= ColorWrites::ALPHA;
    }
    out
}

fn blend_factor_of(f: MaterialPassBlendFactor) -> BlendFactor {
    use MaterialPassBlendFactor as F;
    match f {
        F::Zero => BlendFactor::Zero,
        F::One => BlendFactor::One,
        F::SrcColor => BlendFactor::Src,
        F::OneMinusSrcColor => BlendFactor::OneMinusSrc,
        F::SrcAlpha => BlendFactor::SrcAlpha,
        F::OneMinusSrcAlpha => BlendFactor::OneMinusSrcAlpha,
        F::DstColor => BlendFactor::Dst,
        F::OneMinusDstColor => BlendFactor::OneMinusDst,
        F::DstAlpha => BlendFactor::DstAlpha,
        F::OneMinusDstAlpha => BlendFactor::OneMinusDstAlpha,
        F::SrcAlphaSaturated => BlendFactor::SrcAlphaSaturated,
    }
}

fn blend_op_of(op: MaterialPassBlendOp) -> BlendOperation {
    use MaterialPassBlendOp as O;
    match op {
        O::Add => BlendOperation::Add,
        O::Subtract => BlendOperation::Subtract,
        O::ReverseSubtract => BlendOperation::ReverseSubtract,
        O::Min => BlendOperation::Min,
        O::Max => BlendOperation::Max,
    }
}

fn blend_component_of(c: MaterialPassBlendComponent) -> BlendComponent {
    BlendComponent {
        src_factor: blend_factor_of(c.src),
        dst_factor: blend_factor_of(c.dst),
        operation: blend_op_of(c.op),
    }
}

fn blend_of(b: MaterialPassBlend) -> BlendState {
    let replace = BlendComponent::REPLACE;
    let alpha = BlendComponent {
        src_factor: BlendFactor::SrcAlpha,
        dst_factor: BlendFactor::OneMinusSrcAlpha,
        operation: BlendOperation::Add,
    };
    let premul = BlendComponent::OVER;
    let add = BlendComponent {
        src_factor: BlendFactor::One,
        dst_factor: BlendFactor::One,
        operation: BlendOperation::Add,
    };
    match b {
        MaterialPassBlend::Replace => BlendState {
            color: replace,
            alpha: replace,
        },
        MaterialPassBlend::Alpha => BlendState {
            color: alpha,
            alpha: replace,
        },
        MaterialPassBlend::Premultiplied => BlendState {
            color: premul,
            alpha: replace,
        },
        MaterialPassBlend::Additive => BlendState {
            color: add,
            alpha: add,
        },
        MaterialPassBlend::Multiply => BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::Dst,
                dst_factor: BlendFactor::Zero,
                operation: BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: BlendFactor::DstAlpha,
                dst_factor: BlendFactor::Zero,
                operation: BlendOperation::Add,
            },
        },
        MaterialPassBlend::Custom { color, alpha } => BlendState {
            color: blend_component_of(color),
            alpha: blend_component_of(alpha),
        },
    }
}

fn compare_of(c: MaterialPassCompare) -> CompareFunction {
    use MaterialPassCompare as C;
    match c {
        C::Never => CompareFunction::Never,
        C::Less => CompareFunction::Less,
        C::Equal => CompareFunction::Equal,
        C::LessEqual => CompareFunction::LessEqual,
        C::Greater => CompareFunction::Greater,
        C::NotEqual => CompareFunction::NotEqual,
        C::GreaterEqual => CompareFunction::GreaterEqual,
        C::Always => CompareFunction::Always,
    }
}

fn stencil_op_of(o: MaterialPassStencilOp) -> StencilOperation {
    use MaterialPassStencilOp as O;
    match o {
        O::Keep => StencilOperation::Keep,
        O::Zero => StencilOperation::Zero,
        O::Replace => StencilOperation::Replace,
        O::Invert => StencilOperation::Invert,
        O::IncrementClamp => StencilOperation::IncrementClamp,
        O::DecrementClamp => StencilOperation::DecrementClamp,
        O::IncrementWrap => StencilOperation::IncrementWrap,
        O::DecrementWrap => StencilOperation::DecrementWrap,
    }
}

fn stencil_face_of(f: MaterialPassStencilFace) -> StencilFaceState {
    StencilFaceState {
        compare: compare_of(f.compare),
        fail_op: stencil_op_of(f.fail),
        depth_fail_op: stencil_op_of(f.depth_fail),
        pass_op: stencil_op_of(f.pass),
    }
}

fn stencil_state_of(s: &MaterialPassStencil) -> StencilState {
    StencilState {
        front: stencil_face_of(s.front),
        back: stencil_face_of(s.back),
        read_mask: s.read_mask,
        write_mask: s.write_mask,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphon_material::{
        GraphonMaterial, GraphonMaterialPass, MaterialFrameTarget, MaterialPassColorTarget,
        MaterialPassDepth, MaterialPassLoad, MaterialPassPhase, MaterialPassStore,
        MaterialPassTarget,
    };

    #[test]
    fn extract_resolves_material_pass_chain() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let g = graphon_render::ShaderGraph::new_material_pass("pass", 1, false);
        let shader = 0xF21E_0000_0000_0200;
        world.shader_graphs.insert(shader, g);
        let mut pass = GraphonMaterialPass::new("overlay");
        pass.shader = Some(crate::scene::GesRef {
            uid: shader,
            path: "shader_graphs/pass.gsg".into(),
        });
        pass.phase = MaterialPassPhase::PostLighting;
        pass.execution = MaterialPassExecution::Fullscreen;
        pass.color.push(MaterialPassColorTarget {
            target: MaterialPassTarget::Frame(MaterialFrameTarget::GiApplied),
            load: MaterialPassLoad::Load,
            store: MaterialPassStore::Store,
            blend: crate::graphon_material::MaterialPassBlend::Alpha,
            write: Default::default(),
            clear: None,
        });
        pass.depth = Some(MaterialPassDepth {
            target: Some(MaterialPassTarget::Frame(MaterialFrameTarget::Depth)),
            compare: MaterialPassCompare::LessEqual,
            write: false,
            output: false,
            load: MaterialPassLoad::Load,
            store: MaterialPassStore::Store,
            clear: 1.0,
            stencil: None,
        });
        let mut mat = GraphonMaterial::new("multi");
        mat.passes.push(pass);
        let uid = 0xF21E_0000_0000_0201;
        world.materials.insert(uid, mat);
        for o in &mut world.instances {
            o.instance.material_asset = uid;
            for sm in o.instance.surface_mats.values_mut() {
                sm.material_asset = uid;
            }
        }
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        let chain = snap
            .material_pipelines
            .iter()
            .find(|m| m.uid == uid)
            .expect("pass-chain в снапшоте");
        assert_eq!(chain.passes.len(), 1);
        let p = &chain.passes[0];
        assert!(p.error.is_none(), "{:?}", p.error);
        assert_eq!(p.shader, shader);
        assert_eq!(p.layout.colors.len(), 1);
        assert_eq!(p.layout.phase, PassPhase::PostLighting);
        assert_eq!(p.layout.execution, PassExecution::Fullscreen);
        assert_eq!(p.layout.depth.as_ref().map(|d| d.write), Some(false));
        assert!(snap.surface_graphs.iter().any(|g| g.uid == shader));
    }
    #[test]
    fn material_target_sample_count_round_trip_and_mixed_attachments() {
        let w = World::from_scene(&crate::scene::SceneData::demo());
        let target = |n: &str| MaterialPassTarget::Custom { custom: n.into() };
        let mut mat = GraphonMaterial::new("multisample");
        for (name, count) in [("ms", 4), ("single", 1)] {
            mat.targets
                .push(crate::graphon_material::MaterialPassTargetSpec {
                    name: name.into(),
                    format: crate::graphon_material::MaterialPassFormat::Rgba8Unorm,
                    scale: 1.0,
                    sample_count: count,
                });
        }
        let text = mat.to_gmat_string().unwrap();
        assert_eq!(text.matches("sample_count:").count(), 1);
        assert_eq!(
            GraphonMaterial::from_gmat_str(&text).unwrap().targets,
            mat.targets
        );
        let mut pass = GraphonMaterialPass::new("producer");
        pass.phase = MaterialPassPhase::PreLighting;
        pass.color.push(MaterialPassColorTarget {
            target: target("ms"),
            load: MaterialPassLoad::Clear,
            store: MaterialPassStore::Store,
            blend: crate::graphon_material::MaterialPassBlend::Replace,
            write: Default::default(),
            clear: None,
        });
        let ms = w.material_pass_layout(7, &mat, &pass).unwrap();
        assert_eq!(ms.samples.count(), 4);
        let mut other = pass.color[0].clone();
        other.target = target("single");
        pass.color.push(other);
        assert!(w
            .material_pass_layout(7, &mat, &pass)
            .unwrap_err()
            .contains("sample_count"));
        pass.color.remove(0);
        let single = w.material_pass_layout(7, &mat, &pass).unwrap();
        assert_eq!(single.samples.count(), 1);
        assert_ne!(ms.hash(), single.hash());
        mat.targets[1].sample_count = 3;
        assert!(w.material_pass_layout(7, &mat, &pass).is_err());
    }

    #[test]
    fn duplicate_pass_names_are_rejected() {
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let mut mat = GraphonMaterial::new("duplicates");
        mat.passes.push(GraphonMaterialPass::new("same"));
        mat.passes.push(GraphonMaterialPass::new("same"));

        let (pipeline, _) = world.material_pipeline_of(77, &mat);
        assert_eq!(pipeline.passes.len(), 2);
        assert!(pipeline.passes.iter().all(|p| {
            p.error
                .as_deref()
                .is_some_and(|e| e.contains("имя повторяется"))
        }));
    }

    #[test]
    fn after_cannot_point_to_later_phase() {
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let mut early = GraphonMaterialPass::new("early");
        early.phase = MaterialPassPhase::PreLighting;
        early.after.push("late".into());
        let mut late = GraphonMaterialPass::new("late");
        late.phase = MaterialPassPhase::PostLighting;
        let mut mat = GraphonMaterial::new("phase");
        mat.passes.push(early);
        mat.passes.push(late);

        let err = world
            .validate_after(77, &mat, 0, &mat.passes[0])
            .expect("future dependency must be rejected");
        assert!(err.contains("более позднюю фазу"), "{err}");
    }

    #[test]
    fn material_pass_keywords_enable_static_bool() {
        use graphon_render::shader_graph::{SgParam, SgParamValue};

        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let shader = 0xF21E_0000_0000_0210;
        let mut graph = graphon_render::ShaderGraph::new_material_pass("kw", 1, false);
        graph.params.push(SgParam {
            name: "use_detail".into(),
            default: SgParamValue::Bool(false),
            is_static: true,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,
            count: None,
            array_defaults: Vec::new(),
        });
        world.shader_graphs.insert(shader, graph);

        let mut pass = GraphonMaterialPass::new("kw");
        pass.shader = Some(crate::scene::GesRef {
            uid: shader,
            path: "shader_graphs/kw.gsg".into(),
        });
        pass.keywords.insert("use_detail".into());
        pass.color.push(MaterialPassColorTarget {
            target: MaterialPassTarget::Frame(MaterialFrameTarget::Gbuffer0),
            load: MaterialPassLoad::Load,
            store: MaterialPassStore::Store,
            blend: crate::graphon_material::MaterialPassBlend::Replace,
            write: Default::default(),
            clear: None,
        });
        let mut mat = GraphonMaterial::new("kw");
        mat.passes.push(pass);

        let (pipeline, graphs) = world.material_pipeline_of(78, &mat);
        assert!(
            pipeline.passes[0].error.is_none(),
            "{:?}",
            pipeline.passes[0].error
        );
        let frame_graph = graphs
            .iter()
            .find(|g| g.uid == shader)
            .expect("frame graph");
        assert!(matches!(
            frame_graph.statics.get("use_detail"),
            Some(SgParamValue::Bool(true))
        ));
    }
}

fn read_type_of(format: TextureFormat) -> PassReadType {
    match format {
        TextureFormat::Depth32Float
        | TextureFormat::Depth32FloatStencil8
        | TextureFormat::Depth24Plus
        | TextureFormat::Depth24PlusStencil8 => PassReadType::Depth,
        TextureFormat::R32Uint | TextureFormat::Rgba8Uint | TextureFormat::Rgba32Uint => {
            PassReadType::Uint
        }
        TextureFormat::R32Float | TextureFormat::Rgba32Float => PassReadType::FloatUnfilterable,
        _ => PassReadType::FloatFilterable,
    }
}

#[cfg(test)]
#[path = "material_pass_gpu_test.rs"]
mod gpu_producer_tests;
