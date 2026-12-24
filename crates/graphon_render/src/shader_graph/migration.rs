//! Lossless graph-editor migration of a parameter read/sample into separate nodes.
use super::{
    SgEdge, SgKind, SgNode, SgNodeKind, SgNormalSpace, SgParamValue, SgTexType, ShaderGraph,
};
use std::collections::BTreeSet;

impl ShaderGraph {
    /// Edit only Surface/MaterialPass. The caller owns undo and saving.
    pub fn migrate_legacy_texture_properties(&mut self) -> usize {
        if !matches!(self.kind, SgKind::Surface | SgKind::MaterialPass) {
            return 0;
        }
        let mut texture_names = BTreeSet::new();
        let mut repeated_names = BTreeSet::new();
        let mut declared = BTreeSet::new();
        for p in &self.params {
            if !declared.insert(p.name.as_str()) {
                repeated_names.insert(p.name.as_str());
            }
            if !p.is_static && p.count.is_none() && matches!(p.default, SgParamValue::Texture(_)) {
                texture_names.insert(p.name.as_str());
            }
        }
        texture_names.retain(|name| !repeated_names.contains(name));
        let can_migrate = |n: &SgNode| matches!(&n.kind, SgNodeKind::ParamTexture { name, .. } if texture_names.contains(name.as_str()));
        let count = self
            .nodes
            .iter()
            .chain(self.subgraphs.iter().flat_map(|group| &group.nodes))
            .filter(|node| can_migrate(node))
            .count();
        let mut last_id = super::max_node_id(self);
        if count == 0 || last_id.checked_add(count as u64).is_none() {
            return 0;
        }

        // Stable direction and allocation order, with IDs global across subgraphs.
        migrate_texture_scope(
            &mut self.nodes,
            &mut self.edges,
            &texture_names,
            &mut last_id,
        );
        for group in &mut self.subgraphs {
            migrate_texture_scope(
                &mut group.nodes,
                &mut group.edges,
                &texture_names,
                &mut last_id,
            );
        }
        count
    }
}

fn migrate_texture_scope(
    nodes: &mut Vec<SgNode>,
    edges: &mut Vec<SgEdge>,
    names: &BTreeSet<&str>,
    last_id: &mut u64,
) {
    let mut sources = Vec::new();
    for node in nodes.iter_mut() {
        let SgNodeKind::ParamTexture { name, clamp, mip } = &node.kind else {
            continue;
        };
        if !names.contains(name.as_str()) {
            continue;
        }
        let texture_port = node.kind.inputs().len() as u32;
        // An old out-of-range wire must never become the new Texture2D input.
        edges.retain(|edge| edge.to_node != node.id || edge.to_port != texture_port);
        *last_id += 1;
        sources.push(SgNode::new(
            *last_id,
            [node.pos[0] - 200.0, node.pos[1]],
            SgNodeKind::TextureAssetParameter {
                name: name.clone(),
                legacy_clamp: Some(*clamp),
            },
        ));
        edges.push(SgEdge {
            from_node: *last_id,
            from_port: 0,
            to_node: node.id,
            to_port: texture_port,
        });
        node.kind = SgNodeKind::SampleTexture {
            mip: *mip,
            ty: SgTexType::Default,
            space: SgNormalSpace::Tangent,
        };
    }
    nodes.extend(sources);
}

#[derive(Clone, Debug, Default)]
pub struct MigrationReport {
    pub converted: usize,
    pub added: usize,
    pub skipped: Vec<String>,
}
impl MigrationReport {
    pub fn changed(&self) -> bool {
        self.converted != 0
    }
}

#[derive(Clone, Debug)]
pub struct MigrationError(pub String);
impl std::fmt::Display for MigrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for MigrationError {}

// P1: preserve the historical implicit-material binding and the explicit logical
// layer/slice nodes. A literal producer means an independently identified 2D
// resource, not a physical slot. Do not infer this from an ambiguous container.
fn literal_2d(path: &str) -> bool {
    if path == "procedural:soft" {
        return true;
    }
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "tga" | "bmp" | "gif" | "webp" | "tiff" | "tif" | "ggrass"
    )
}

/// Cheap editor predicate. A Triplanar with an already connected texture will
/// be inspected in its actual scope before deciding whether conversion is needed.
fn raw_sampling_mip(name: &str) -> Option<super::SgMipMode> {
    use super::SgMipMode as M;
    Some(match name {
        "textureSample" => M::Standard,
        "textureSampleLevel" => M::Lod,
        "textureSampleBias" => M::Bias,
        "textureSampleGrad" => M::Gradient,
        _ => return None,
    })
}

pub fn is_legacy_texture_candidate(kind: &SgNodeKind) -> bool {
    match kind {
        SgNodeKind::ParamTexture { .. } | SgNodeKind::SampleNormal { .. } => true,
        SgNodeKind::FreeCall { name, .. } => raw_sampling_mip(name).is_some(),
        SgNodeKind::ConstantTexture { path, .. } | SgNodeKind::TriplanarTexture { path, .. } => {
            literal_2d(path)
        }
        _ => false,
    }
}

pub fn has_legacy_texture_nodes(graph: &ShaderGraph) -> bool {
    graph.nodes.iter().chain(graph.subgraphs.iter().flat_map(|group| &group.nodes))
        .any(|node| match graph.kind {
            SgKind::Surface | SgKind::MaterialPass => is_legacy_texture_candidate(&node.kind) && !matches!(node.kind,SgNodeKind::FreeCall{..}),
            SgKind::Free | SgKind::Function => matches!(&node.kind,SgNodeKind::FreeCall{name,..} if raw_sampling_mip(name).is_some()),
            _=>false,
        })
}

fn migration_error(id: u64, detail: &str) -> MigrationError {
    MigrationError(format!("texture migration, node {id}: {detail}"))
}

fn validate_edited_ports(
    node: &SgNode,
    edges: &[SgEdge],
    ports: &std::collections::BTreeMap<u64, (usize, usize)>,
) -> Result<(), MigrationError> {
    let mut inbound = BTreeSet::new();
    for e in edges {
        if e.to_node == node.id {
            if ports
                .get(&e.from_node)
                .is_none_or(|&(_, count)| e.from_port as usize >= count)
                || e.to_port as usize >= node.kind.inputs().len()
                || !inbound.insert(e.to_port)
            {
                return Err(migration_error(
                    node.id,
                    "stale, duplicate or dangling input; no changes made",
                ));
            }
        }
        if e.from_node == node.id
            && (ports
                .get(&e.to_node)
                .is_none_or(|&(count, _)| e.to_port as usize >= count)
                || e.from_port as usize >= node.kind.outputs().len())
        {
            return Err(migration_error(
                node.id,
                "stale or dangling output; no changes made",
            ));
        }
    }
    // A formerly unrecognized default on a newly-added resource pin would
    // become active after conversion. Never silently reinterpret it.
    if node.kind.texture_asset_input().is_none() && node.defaults.contains_key("texture") {
        return Err(migration_error(
            node.id,
            "stale texture default; no changes made",
        ));
    }
    Ok(())
}

fn append_producer(
    created: &mut Vec<SgNode>,
    occupied: &mut Vec<[f32; 2]>,
    last_id: &mut u64,
    node: &SgNode,
    kind: SgNodeKind,
) -> Result<u64, MigrationError> {
    *last_id = last_id
        .checked_add(1)
        .ok_or_else(|| migration_error(node.id, "node ID exhausted"))?;
    let x = node.pos[0] - 260.0;
    let base_y = node.pos[1];
    // Keep every authored node in place. Reserve space for the new editor nodes.
    let y = (0..=occupied.len())
        .map(|i| base_y + 180.0 * i as f32)
        .find(|&y| {
            occupied
                .iter()
                .all(|p| (p[0] - x).abs() >= 230.0 || (p[1] - y).abs() >= 170.0)
        })
        .ok_or_else(|| migration_error(node.id, "no finite placement for added node"))?;
    if !x.is_finite() || !y.is_finite() {
        return Err(migration_error(node.id, "nonfinite layout"));
    }
    occupied.push([x, y]);
    created.push(SgNode::new(*last_id, [x, y], kind));
    Ok(*last_id)
}

/// A FreeCall has scalar placeholder pins. Convert only calls where a
/// real independently-bound texture and sampler are proven by the source
/// nodes and exact WGSL declaration type. Raw array calls intentionally keep
/// WGSL's clamping behavior instead of acquiring the new checked Index policy.
fn migrate_native_calls(
    nodes: &mut [SgNode],
    edges: &[SgEdge],
    report: &mut MigrationReport,
) -> Result<(), MigrationError> {
    use super::{SgSampleView as V, SgType};
    use SgNodeKind as K;
    let ports = nodes
        .iter()
        .map(|n| (n.id, (n.kind.inputs().len(), n.kind.outputs().len())))
        .collect();
    let resources = nodes
        .iter()
        .filter_map(|n| match &n.kind {
            K::FreeGlobal { ty, .. } | K::FunctionInput { ty, .. } => {
                Some((n.id, super::sg_type_of_wgsl_public(ty)))
            }
            _ => None,
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    for node in nodes.iter_mut() {
        let K::FreeCall { name, args } = &node.kind else {
            continue;
        };
        let Some(mip) = raw_sampling_mip(name) else {
            continue;
        };
        validate_edited_ports(node, edges, &ports)?;
        let resource = |port| {
            edges
                .iter()
                .find(|e| e.to_node == node.id && e.to_port == port)
                .filter(|e| e.from_port == 0)
                .and_then(|e| resources.get(&e.from_node).copied())
        };
        let Some(view) = [V::D2, V::D3, V::Cube]
            .into_iter()
            .find(|v| Some(v.resource_type()) == resource(0))
        else {
            report.skipped.push(format!(
                "node {}: native array/unknown view retains the original raw sampling semantics",
                node.id
            ));
            continue;
        };
        if resource(1) != Some(SgType::SamplerState) {
            report
                .skipped
                .push(format!("node {}: native sampler type not proved", node.id));
            continue;
        }
        let target = K::SampleImage { view, mip };
        let old_ports = node.kind.inputs();
        let new_ports = target.inputs();
        if *args as usize != new_ports.len() {
            report.skipped.push(format!(
                "node {}: native sample with offsets or overload",
                node.id
            ));
            continue;
        }
        if node
            .defaults
            .keys()
            .any(|key| !old_ports.iter().any(|p| &p.name == key))
        {
            return Err(migration_error(
                node.id,
                "stale NativeCall argument defaults",
            ));
        }
        let mut defaults = std::collections::BTreeMap::new();
        for (i, (old, new)) in old_ports.iter().zip(new_ports.iter()).enumerate() {
            if let Some(value) = node.defaults.get(&old.name) {
                defaults.insert(new.name.clone(), value.clone());
            } else if !edges
                .iter()
                .any(|e| e.to_node == node.id && e.to_port == i as u32)
            {
                // In the generic call all unconnected arguments were scalar
                // zero. Never silently change that to a typed vector default.
                defaults.insert(new.name.clone(), old.default.clone());
            }
        }
        node.kind = target;
        node.defaults = defaults;
        report.converted += 1;
    }
    Ok(())
}

fn migrate_scope(
    nodes: &mut Vec<SgNode>,
    edges: &mut Vec<SgEdge>,
    texture_names: &BTreeSet<String>,
    material: bool,
    last_id: &mut u64,
    report: &mut MigrationReport,
) -> Result<(), MigrationError> {
    use super::{SgSamplerHint, SgTextureObj};
    use SgNodeKind as K;
    let mut created = Vec::new();
    let ports = nodes
        .iter()
        .map(|n| (n.id, (n.kind.inputs().len(), n.kind.outputs().len())))
        .collect();
    let mut occupied: Vec<_> = nodes.iter().map(|n| n.pos).collect();
    for node in nodes.iter_mut() {
        let old = node.kind.clone();
        let skipped = |reason: &str| format!("node {}: {reason}", node.id);
        if matches!(old, K::SampleTextureLayer { .. }) {
            report.skipped.push(skipped(
                "explicit logical material ID / optional physical slice is not Texture2DArray",
            ));
            continue;
        }
        if !matches!(
            old,
            K::ParamTexture { .. }
                | K::ConstantTexture { .. }
                | K::TriplanarTexture { .. }
                | K::SampleNormal { .. }
        ) {
            continue;
        }
        if matches!(&old, K::TriplanarTexture{path,..} if path.is_empty()) {
            // Empty path and no wire is the implicit material view. Existing
            // typed wires also stay untouched.
            continue;
        }
        if !material {
            report.skipped.push(skipped(
                "host has no equivalent checked material Texture2D binding",
            ));
            continue;
        }
        let (replacement, producer, literal_sampler) = match &old {
            K::ParamTexture { name, clamp, mip } => {
                if !texture_names.contains(name) {
                    return Err(migration_error(
                        node.id,
                        "missing/ambiguous/non-dynamic texture property",
                    ));
                }
                // The old ray material interpreter historically ignores a
                // connected Sampler on ParamTexture. A new arbitrary sampler
                // would disable that interpreter path. Preserve the old node
                // rather than changing ray transport as a side effect.
                if !*clamp && edges.iter().any(|e| e.to_node == node.id && e.to_port == 1) {
                    report.skipped.push(skipped(
                        "legacy explicit parameter sampler has no equivalent ray-material behavior",
                    ));
                    continue;
                }
                (
                    K::SampleTexture {
                        mip: *mip,
                        ty: SgTexType::Default,
                        space: SgNormalSpace::Tangent,
                    },
                    Some(K::TextureAssetParameter {
                        name: name.clone(),
                        legacy_clamp: Some(*clamp),
                    }),
                    None,
                )
            }
            K::ConstantTexture {
                path,
                clamp,
                mip,
                sampler,
                ty,
                space,
            } => {
                if !literal_2d(path) {
                    report.skipped.push(skipped(
                        "empty path or texture dimension cannot be proven from its file type",
                    ));
                    continue;
                }
                if !*clamp
                    && sampler.is_none()
                    && node.defaults.get("sampler").is_some_and(|s| !s.is_empty())
                {
                    report.skipped.push(skipped(
                        "authored sampler expression has no equivalent ray-material behavior",
                    ));
                    continue;
                }
                (
                    K::SampleTexture {
                        mip: *mip,
                        ty: *ty,
                        space: *space,
                    },
                    Some(K::TextureAsset2D {
                        path: path.clone(),
                        role: if *ty == SgTexType::Normal {
                            SgTextureObj::MaterialData
                        } else {
                            SgTextureObj::MaterialColor
                        },
                    }),
                    Some((*sampler, *clamp)),
                )
            }
            K::TriplanarTexture {
                path,
                clamp,
                mip,
                sampler,
            } => {
                let pin = old.texture_asset_input().expect("Triplanar texture pin");
                if edges
                    .iter()
                    .any(|e| e.to_node == node.id && e.to_port == pin as u32)
                {
                    report.skipped.push(skipped(
                        "already connected; retain original disconnected fallback",
                    ));
                    continue;
                }
                if !literal_2d(path) {
                    report.skipped.push(skipped(
                        "texture dimension cannot be proven from its file type",
                    ));
                    continue;
                }
                (
                    K::TriplanarTexture {
                        path: String::new(),
                        clamp: *clamp,
                        mip: *mip,
                        sampler: *sampler,
                    },
                    Some(K::TextureAsset2D {
                        path: path.clone(),
                        role: SgTextureObj::MaterialColor,
                    }),
                    Some((*sampler, *clamp)),
                )
            }
            K::SampleNormal { mip } => (
                K::SampleTexture {
                    mip: *mip,
                    ty: SgTexType::Normal,
                    space: SgNormalSpace::Tangent,
                },
                None,
                None,
            ),
            _ => unreachable!(),
        };
        validate_edited_ports(node, edges, &ports)?;
        let old_inputs = old.inputs();
        let new_inputs = replacement.inputs();
        if old_inputs
            .iter()
            .zip(new_inputs.iter())
            .any(|(a, b)| a.name != b.name || a.ty != b.ty)
            || old_inputs.len() > new_inputs.len()
            || old
                .outputs()
                .iter()
                .zip(replacement.outputs())
                .any(|(a, b)| *a != b)
            || old.outputs().len() > replacement.outputs().len()
        {
            return Err(migration_error(
                node.id,
                "port signature has no exact compatible prefix",
            ));
        }
        if let Some((hint, clamp)) = literal_sampler {
            let sampler_index = old_inputs
                .iter()
                .position(|p| p.name == "sampler")
                .expect("sampler port");
            let occupied_sampler = edges
                .iter()
                .any(|e| e.to_node == node.id && e.to_port == sampler_index as u32)
                || node.defaults.get("sampler").is_some_and(|s| !s.is_empty());
            if let Some(
                hint @ SgSamplerHint {
                    filter,
                    wrap,
                    aniso,
                },
            ) = hint
            {
                if hint.preset_name().is_none() {
                    return Err(migration_error(node.id, "invalid sampler preset"));
                }
                if !occupied_sampler {
                    let source = append_producer(
                        &mut created,
                        &mut occupied,
                        last_id,
                        node,
                        K::SamplerState {
                            filter,
                            wrap,
                            aniso,
                        },
                    )?;
                    edges.push(SgEdge {
                        from_node: source,
                        from_port: 0,
                        to_node: node.id,
                        to_port: sampler_index as u32,
                    });
                }
            } else if clamp && !occupied_sampler && matches!(old, K::ConstantTexture { .. }) {
                // There is no separate per-node clamp flag on a Sample.
                // Preserve the existing shared trilinear clamp sampler exactly,
                // rather than picking a different preset with a similar name.
                node.defaults
                    .insert("sampler".into(), "material_sampler_clamp".into());
            }
        }
        if let Some(kind) = producer {
            let source = append_producer(&mut created, &mut occupied, last_id, node, kind)?;
            let pin = replacement
                .texture_asset_input()
                .expect("typed texture port");
            edges.push(SgEdge {
                from_node: source,
                from_port: 0,
                to_node: node.id,
                to_port: pin as u32,
            });
        }
        node.kind = replacement;
        report.converted += 1;
    }
    report.added += created.len();
    nodes.extend(created);
    Ok(())
}

/// Lossless in-memory transaction. The filesystem layer separately validates
/// dependencies, source format and resolved asset paths before committing.
pub fn migrate_legacy_textures(graph: &mut ShaderGraph) -> Result<MigrationReport, MigrationError> {
    let material = matches!(graph.kind, SgKind::Surface | SgKind::MaterialPass);
    let mut next = graph.clone();
    let mut names = BTreeSet::new();
    let mut duplicated = BTreeSet::new();
    let mut declared = BTreeSet::new();
    for p in &next.params {
        if !declared.insert(p.name.clone()) {
            duplicated.insert(p.name.clone());
        }
        if !p.is_static && p.count.is_none() && matches!(p.default, SgParamValue::Texture(_)) {
            names.insert(p.name.clone());
        }
    }
    names.retain(|name| !duplicated.contains(name));
    let mut global = BTreeSet::new();
    for node in next
        .nodes
        .iter()
        .chain(next.subgraphs.iter().flat_map(|group| &group.nodes))
    {
        if !global.insert(node.id) {
            return Err(migration_error(node.id, "duplicate global node ID"));
        }
    }
    let mut last_id = super::max_node_id(&next);
    let mut report = MigrationReport::default();
    if matches!(next.kind, SgKind::Free | SgKind::Function) {
        migrate_native_calls(&mut next.nodes, &next.edges, &mut report)?;
        for group in &mut next.subgraphs {
            migrate_native_calls(&mut group.nodes, &group.edges, &mut report)?;
        }
    }
    migrate_scope(
        &mut next.nodes,
        &mut next.edges,
        &names,
        material,
        &mut last_id,
        &mut report,
    )?;
    for group in &mut next.subgraphs {
        migrate_scope(
            &mut group.nodes,
            &mut group.edges,
            &names,
            material,
            &mut last_id,
            &mut report,
        )?;
    }
    if report.changed() {
        *graph = next;
    }
    Ok(report)
}

#[cfg(test)]
mod tests;
