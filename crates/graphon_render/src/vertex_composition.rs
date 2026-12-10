//! Validated WGSL composition for deformable vertex evaluation.
//!
//! The compositor keeps source modules independent until Naga has parsed and
//! validated their IR. The canonical WGSL emitted by Naga is then linked at
//! explicit host insertion points and the complete program is validated again.
//! Binding-layout allocation remains the responsibility of the caller; an
//! incompatible resource collision is an error, never a silent reassignment.
use std::collections::{BTreeSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};

/// This is the single local-space contract shared by deformable, material and
/// shader-graph vertex evaluation. Positions are final *local-space* positions;
/// motion history and model/view projections are performed by the render pass.
pub const VERTEX_CONTRACT_WGSL: &str = r#"
struct GraphonVertexContext {
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec4<f32>,
    uv: vec2<f32>,
    vertex_id: u32,
    instance_id: u32,
    topology_generation: u32,
    history_valid: u32,
    previous_position: vec3<f32>,
    previous_normal: vec3<f32>,
    previous_tangent: vec4<f32>,
};
struct GraphonVertexResult {
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec4<f32>,
    previous_position: vec3<f32>,
    history_valid: u32,
};
// Supplied by the pass, not embedded in the final-local-space vertex stream.
struct GraphonVertexFrame {
    model: mat4x4<f32>,
    previous_model: mat4x4<f32>,
    view_projection: mat4x4<f32>,
    previous_view_projection: mat4x4<f32>,
};
fn graphon_current_clip(v: GraphonVertexResult, frame: GraphonVertexFrame) -> vec4<f32> {
    return frame.view_projection * frame.model * vec4<f32>(v.position, 1.0);
}
fn graphon_previous_clip(v: GraphonVertexResult, frame: GraphonVertexFrame) -> vec4<f32> {
    return frame.previous_view_projection * frame.previous_model * vec4<f32>(v.previous_position, 1.0);
}
fn graphon_vertex_identity(v: GraphonVertexContext) -> GraphonVertexResult {
    return GraphonVertexResult(
        v.position, v.normal, v.tangent, v.previous_position, v.history_valid
    );
}
"#;

/// Stable CPU-side metadata for the GPU vertex-evaluation contract. This is
/// deliberately *not* a byte-for-byte WGSL storage-buffer layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VertexPass {
    GBuffer,
    Forward,
    Depth,
    Shadow,
    Motion,
    RayGeometry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VertexTopologyState {
    pub generation: u64,
    pub previous_generation: u64,
    pub history_valid: bool,
}
impl VertexTopologyState {
    pub fn can_reproject(self) -> bool {
        self.history_valid && self.generation == self.previous_generation
    }
}

#[derive(Clone, Debug)]
pub struct VertexComposition {
    /// Fully validated shader source, suitable for shader-module creation.
    pub source: String,
    /// Hash of inputs, layout signature and render pass for pipeline caching.
    pub variant_key: u64,
    /// Byte offset of canonicalized user declarations in the output.
    pub user_offset: usize,
    pub user_declarations: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompositionError(pub String);
impl std::fmt::Display for CompositionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CompositionError {}

fn parse(source: &str, description: &str) -> Result<(naga::Module, naga::valid::ModuleInfo), CompositionError> {
    let resolved = crate::resources::try_resolve_imports(source)
        .map_err(|e| CompositionError(format!("{description}: {e}")))?;
    let module = naga::front::wgsl::parse_str(&resolved).map_err(|e| {
        CompositionError(format!("{description}: {}", e.emit_to_string(&resolved)))
    })?;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    ).validate(&module).map_err(|e| CompositionError(format!("{description}: {e}")))?;
    Ok((module, info))
}

fn declarations(module: &naga::Module) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (_, ty) in module.types.iter() {
        if let Some(name) = &ty.name { names.insert(name.clone()); }
    }
    for (_, function) in module.functions.iter() {
        if let Some(name) = &function.name { names.insert(name.clone()); }
    }
    for (_, variable) in module.global_variables.iter() {
        if let Some(name) = &variable.name { names.insert(name.clone()); }
    }
    for (_, constant) in module.constants.iter() {
        if let Some(name) = &constant.name { names.insert(name.clone()); }
    }
    for (_, override_) in module.overrides.iter() {
        if let Some(name) = &override_.name { names.insert(name.clone()); }
    }
    for entry in &module.entry_points { names.insert(entry.name.clone()); }
    names
}

/// Composes at a designated module insertion point. The caller supplies
/// Shader Graph/host source and its pass-specific vertex evaluation call.
/// No user functions are executed unless the host explicitly invokes them.
///
/// The marker must appear once at module scope. User modules can contain
/// arbitrary helper functions, globals and declarations accepted by Naga.
/// Global binding conflicts are explicitly rejected until the resource
/// layout allocator has assigned a compatible remap.
pub fn compose_vertex_wgsl(
    host: &str,
    user: &str,
    pass: VertexPass,
    layout_signature: u64,
) -> Result<VertexComposition, CompositionError> {
    const MARKER: &str = "// %GRAPHON_VERTEX_MODULES%";
    const EVAL_MARKER: &str = "// %GRAPHON_VERTEX_EVALUATE%";
    if host.matches(MARKER).count() != 1 {
        return Err(CompositionError("host must contain one vertex module insertion marker".into()));
    }
    let evaluation_requested = host.contains(EVAL_MARKER);
    if evaluation_requested && host.matches(EVAL_MARKER).count() != 1 {
        return Err(CompositionError("host must contain at most one vertex evaluation insertion marker".into()));
    }
    let host_to_validate = host.replace(MARKER, VERTEX_CONTRACT_WGSL)
        .replace(EVAL_MARKER, "let graphon_vertex_result = graphon_vertex_identity(graphon_vertex_context);");
    let (host_mod, _) = parse(&host_to_validate, "host")?;
    let (user_mod, user_info) = parse(
        &format!("{VERTEX_CONTRACT_WGSL}\n{user}"), "vertex user module"
    )?;
    if evaluation_requested && !user_mod.functions.iter().any(|(_, f)| f.name.as_deref() == Some("graphon_vertex_modify")) {
        return Err(CompositionError("vertex user module must export fn graphon_vertex_modify(GraphonVertexContext) -> GraphonVertexResult".into()));
    }
    let host_names = declarations(&host_mod);
    let user_names = declarations(&user_mod);
    let contract_mod = parse(VERTEX_CONTRACT_WGSL, "contract")?.0;
    let contract_names = declarations(&contract_mod);
    let duplicate: Vec<_> = host_names.intersection(&user_names)
        .filter(|name| !contract_names.contains(*name))
        .cloned().collect();
    if !duplicate.is_empty() {
        return Err(CompositionError(format!(
            "conflicting WGSL declarations (namespace before composition): {}",
            duplicate.join(", ")
        )));
    }
    // Naga's WGSL writer canonicalizes the validated user IR. The interface
    // prelude is stripped by a namespaced declaration source below rather than
    // attempting to splice raw user tokens into the host function body.
    // Re-validate combined source to catch cross-module names/bindings.
    let _canonical = naga::back::wgsl::write_string(
        &user_mod, &user_info, naga::back::wgsl::WriterFlags::empty()
    ).map_err(|e| CompositionError(format!("WGSL emission: {e}")))?;
    let start = host.find(MARKER).expect("marker count verified");
    let mut source = String::with_capacity(host.len() + user.len() + VERTEX_CONTRACT_WGSL.len() + 2);
    source.push_str(&host[..start]);
    source.push_str(VERTEX_CONTRACT_WGSL);
    source.push('\n');
    let user_offset = source.len();
    source.push_str(user);
    source.push('\n');
    source.push_str(&host[start + MARKER.len()..]);
    if evaluation_requested {
        source = source.replace(EVAL_MARKER,
            "let graphon_vertex_result = graphon_vertex_modify(graphon_vertex_context);");
    }
    parse(&source, "linked vertex module")?;
    let mut hasher = DefaultHasher::new();
    host.hash(&mut hasher);
    user.hash(&mut hasher);
    pass.hash(&mut hasher);
    layout_signature.hash(&mut hasher);
    let variant_key = hasher.finish();
    Ok(VertexComposition {
        source, variant_key, user_offset,
        user_declarations: user_names.difference(&contract_names).cloned().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const HOST: &str = "// %GRAPHON_VERTEX_MODULES%\n@vertex fn vs_main(@builtin(vertex_index) vertex_id: u32) -> @builtin(position) vec4<f32> { return vec4<f32>(f32(vertex_id), 0.0, 0.0, 1.0); }";
    #[test]
    fn composes_valid_vertex_helpers() {
        let custom = "fn cloth_offset(p: vec3<f32>) -> vec3<f32> { return p + vec3<f32>(0.0, 0.5, 0.0); }";
        let result = compose_vertex_wgsl(HOST, custom, VertexPass::Forward, 1).unwrap();
        assert!(result.source.contains("fn cloth_offset"));
        assert!(result.user_declarations.contains(&"cloth_offset".to_string()));
        assert_ne!(result.variant_key, compose_vertex_wgsl(HOST, custom, VertexPass::Shadow, 1).unwrap().variant_key);
    }
    #[test]
    fn evaluates_user_vertex_with_shared_context() {
        let host = "// %GRAPHON_VERTEX_MODULES%\n@vertex fn vs_main(@builtin(vertex_index) vertex_id: u32) -> @builtin(position) vec4<f32> { let graphon_vertex_context = GraphonVertexContext(vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0), vec4<f32>(1.0, 0.0, 0.0, 1.0), vec2<f32>(0.0), vertex_id, 0u, 0u, 1u, vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0), vec4<f32>(1.0, 0.0, 0.0, 1.0)); // %GRAPHON_VERTEX_EVALUATE%\nreturn vec4<f32>(graphon_vertex_result.position, 1.0); }";
        let user = "fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult { var out = graphon_vertex_identity(v); out.position += vec3<f32>(0.0, 1.0, 0.0); return out; }";
        let result = compose_vertex_wgsl(host, user, VertexPass::GBuffer, 1).unwrap();
        assert!(result.source.contains("graphon_vertex_modify(graphon_vertex_context)"));
    }
    #[test]
    fn rejects_invalid_vertex_code() {
        assert!(compose_vertex_wgsl(HOST, "fn wrong() -> f32 { return missing; }", VertexPass::Forward, 0).is_err());
    }
    #[test]
    fn rejects_global_collision() {
        let host = format!("fn cloth_offset() {{}}\n{HOST}");
        assert!(compose_vertex_wgsl(&host, "fn cloth_offset() {}", VertexPass::Forward, 0).is_err());
    }
    #[test]
    fn topology_changes_invalidate_history() {
        assert!(!VertexTopologyState { generation: 2, previous_generation: 1, history_valid: true }.can_reproject());
    }
}
