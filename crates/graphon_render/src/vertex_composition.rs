//! Automatic WGSL vertex-module composition.
//!
//! User code is parsed and validated with Naga, names are namespaced in IR,
//! resource declarations are aliased to compatible host bindings, and the
//! completed host module is validated again before a pipeline can see it.
//! The same evaluation block is injected into every engine vertex host.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, OnceLock},
};

pub const VERTEX_MODULE_PREFIX: &str = "//%GRAPHON_VERTEX_MODULE%\n";
pub const MODULE_MARKER: &str = "// %GRAPHON_VERTEX_MODULES%";
pub const EVAL_MARKER: &str = "// %GRAPHON_VERTEX_EVALUATE%";

pub const VERTEX_CONTRACT_WGSL: &str = r#"
struct GraphonPreviousVertexContext {
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec4<f32>,
    topology_generation: u32,
    tear_side: u32,
    valid: u32,
};

struct GraphonVertexContext {
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec4<f32>,
    uv: vec2<f32>,
    vertex_id: u32,
    instance_id: u32,
    topology_generation: u32,
    tear_side: u32,
    previous: GraphonPreviousVertexContext,
    model: mat4x4<f32>,
    previous_model: mat4x4<f32>,
    view_projection: mat4x4<f32>,
    previous_view_projection: mat4x4<f32>,
    time: f32,
    frame_index: u32,
    material_params: vec4<f32>,
};

struct GraphonVertexResult {
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec4<f32>,
    previous_position: vec3<f32>,
    history_valid: u32,
};

fn graphon_vertex_identity(v: GraphonVertexContext) -> GraphonVertexResult {
    return GraphonVertexResult(
        v.position,
        v.normal,
        v.tangent,
        v.previous.position,
        v.previous.valid,
    );
}

fn graphon_current_clip(v: GraphonVertexResult, c: GraphonVertexContext) -> vec4<f32> {
    return c.view_projection * c.model * vec4<f32>(v.position, 1.0);
}

fn graphon_previous_clip(v: GraphonVertexResult, c: GraphonVertexContext) -> vec4<f32> {
    let previous = c.previous_view_projection * c.previous_model
        * vec4<f32>(v.previous_position, 1.0);
    // Topology discontinuities, teleports and history resets must never
    // project stale previous geometry, even if a modifier returns valid=1.
    return select(graphon_current_clip(v, c), previous,
        c.previous.valid != 0u && v.history_valid != 0u);
}
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VertexPass {
    GBuffer,
    Forward,
    Depth,
    Shadow,
    Motion,
    RayGeometry,
}

impl VertexPass {
    fn code(self) -> u8 {
        match self {
            Self::GBuffer => 0,
            Self::Forward => 1,
            Self::Depth => 2,
            Self::Shadow => 3,
            Self::Motion => 4,
            Self::RayGeometry => 5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VertexModuleMode {
    Modifier,
    EntryAdapter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviousVertexContext {
    pub topology_generation: u64,
    pub tear_side: u32,
    pub history_valid: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VertexTopologyState {
    pub generation: u64,
    pub previous_generation: u64,
    pub tear_side: u32,
    pub previous_tear_side: u32,
    pub history_valid: bool,
}

impl VertexTopologyState {
    pub fn previous(self) -> PreviousVertexContext {
        PreviousVertexContext {
            topology_generation: self.previous_generation,
            tear_side: self.previous_tear_side,
            history_valid: self.can_reproject(),
        }
    }

    pub fn can_reproject(self) -> bool {
        self.history_valid
            && self.generation == self.previous_generation
            && self.tear_side == self.previous_tear_side
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VertexSourceMapEntry {
    pub symbol: String,
    pub original_line: u32,
    pub generated_line: u32,
    pub generated_end_line: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VertexSourceMap {
    pub entries: Vec<VertexSourceMapEntry>,
    pub renamed: BTreeMap<String, String>,
    pub resource_aliases: BTreeMap<String, String>,
}

impl VertexSourceMap {
    pub fn original_line(&self, generated_line: u32) -> Option<(&str, u32)> {
        self.entries
            .iter()
            .filter(|entry| {
                entry.generated_line <= generated_line && generated_line <= entry.generated_end_line
            })
            .max_by_key(|entry| entry.generated_line)
            .map(|entry| {
                (
                    entry.symbol.as_str(),
                    entry.original_line + generated_line.saturating_sub(entry.generated_line),
                )
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VertexAdditionalResource {
    /// Original user declaration before binding relocation.
    pub original_group: u32,
    pub original_binding: u32,
    /// Binding in the dedicated post-solver compute resource group (group 1).
    pub compute_binding: u32,
}

#[derive(Clone, Debug)]
pub struct VertexComposition {
    pub extra_resources: Vec<VertexAdditionalResource>,
    pub source: String,
    pub declarations: String,
    pub evaluation: String,
    pub variant_key: u64,
    pub mode: VertexModuleMode,
    pub source_map: VertexSourceMap,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompositionError(pub String);

impl std::fmt::Display for CompositionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CompositionError {}

fn parse_resolved(
    source: &str,
    description: &str,
) -> Result<(String, naga::Module, naga::valid::ModuleInfo), CompositionError> {
    let resolved = crate::resources::try_resolve_imports(source)
        .map_err(|error| CompositionError(format!("{description}: {error}")))?;
    let module = naga::front::wgsl::parse_str(&resolved).map_err(|error| {
        let at = error
            .location(&resolved)
            .map(|location| format!(" line {}:{}", location.line_number, location.line_position))
            .unwrap_or_default();
        CompositionError(format!("{description}{at}: {error}"))
    })?;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map_err(|error| {
        let at = error
            .location(&resolved)
            .map(|location| format!(" line {}:{}", location.line_number, location.line_position))
            .unwrap_or_default();
        CompositionError(format!("{description}{at}: {error}"))
    })?;
    Ok((resolved, module, info))
}

fn parse_user(
    user: &str,
) -> Result<(String, naga::Module, naga::valid::ModuleInfo, u32), CompositionError> {
    let contract_lines = VERTEX_CONTRACT_WGSL.lines().count() as u32;
    let combined = format!("{VERTEX_CONTRACT_WGSL}{user}");
    let resolved = crate::resources::try_resolve_imports(&combined)
        .map_err(|error| CompositionError(format!("vertex user module: {error}")))?;
    let module = naga::front::wgsl::parse_str(&resolved).map_err(|error| {
        let at = error
            .location(&resolved)
            .map(|location| {
                let line = location.line_number.saturating_sub(contract_lines);
                format!(" line {}:{}", line.max(1), location.line_position)
            })
            .unwrap_or_default();
        CompositionError(format!("vertex user WGSL{at}: {error}"))
    })?;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map_err(|error| {
        let at = error
            .location(&resolved)
            .map(|location| {
                let line = location.line_number.saturating_sub(contract_lines);
                format!(" line {}:{}", line.max(1), location.line_position)
            })
            .unwrap_or_default();
        CompositionError(format!("vertex user WGSL{at}: {error}"))
    })?;
    Ok((resolved, module, info, contract_lines))
}

fn contract_names() -> BTreeSet<String> {
    let Ok((_, module, _)) = parse_resolved(VERTEX_CONTRACT_WGSL, "vertex contract") else {
        unreachable!("built-in vertex contract must validate")
    };
    declaration_names(&module)
}

fn declaration_names(module: &naga::Module) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (_, value) in module.types.iter() {
        if let Some(name) = &value.name {
            names.insert(name.clone());
        }
    }
    for (_, value) in module.functions.iter() {
        if let Some(name) = &value.name {
            names.insert(name.clone());
        }
    }
    for (_, value) in module.global_variables.iter() {
        if let Some(name) = &value.name {
            names.insert(name.clone());
        }
    }
    for (_, value) in module.constants.iter() {
        if let Some(name) = &value.name {
            names.insert(name.clone());
        }
    }
    for (_, value) in module.overrides.iter() {
        if let Some(name) = &value.name {
            names.insert(name.clone());
        }
    }
    for value in &module.entry_points {
        names.insert(value.name.clone());
    }
    names
}

fn resource_type_signature(module: &naga::Module, ty: naga::Handle<naga::Type>) -> String {
    use naga::TypeInner;
    match &module.types[ty].inner {
        TypeInner::Struct { members, span } => format!(
            "struct({span}):{}",
            members
                .iter()
                .map(|member| format!(
                    "{:?}@{}:{}",
                    member.name,
                    member.offset,
                    resource_type_signature(module, member.ty),
                ))
                .collect::<Vec<_>>()
                .join(";"),
        ),
        TypeInner::Array { base, size, stride } => format!(
            "array({size:?},{stride}):{}",
            resource_type_signature(module, *base)
        ),
        other => format!("{other:?}"),
    }
}

fn resource_signature(module: &naga::Module, global: &naga::GlobalVariable) -> String {
    use naga::{AddressSpace, TypeInner};
    match global.space {
        AddressSpace::Uniform => format!("uniform:{}", resource_type_signature(module, global.ty)),
        AddressSpace::Storage { access } => format!(
            "storage:{access:?}:{}",
            resource_type_signature(module, global.ty)
        ),
        AddressSpace::Handle => match &module.types[global.ty].inner {
            TypeInner::Sampler { comparison } => format!("sampler:{comparison}"),
            TypeInner::Image {
                dim,
                arrayed,
                class,
            } => format!("image:{dim:?}:{arrayed}:{class:?}"),
            other => format!("handle:{other:?}"),
        },
        other => format!("{other:?}"),
    }
}

fn original_lines(
    module: &naga::Module,
    source: &str,
    contract_lines: u32,
    contract: &BTreeSet<String>,
) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    for (handle, value) in module.types.iter() {
        if let Some(name) = &value.name {
            if !contract.contains(name) {
                out.insert(
                    name.clone(),
                    module
                        .types
                        .get_span(handle)
                        .location(source)
                        .line_number
                        .saturating_sub(contract_lines)
                        .max(1),
                );
            }
        }
    }
    for (handle, value) in module.functions.iter() {
        if let Some(name) = &value.name {
            if !contract.contains(name) {
                out.insert(
                    name.clone(),
                    module
                        .functions
                        .get_span(handle)
                        .location(source)
                        .line_number
                        .saturating_sub(contract_lines)
                        .max(1),
                );
            }
        }
    }
    for (handle, value) in module.global_variables.iter() {
        if let Some(name) = &value.name {
            if !contract.contains(name) {
                out.insert(
                    name.clone(),
                    module
                        .global_variables
                        .get_span(handle)
                        .location(source)
                        .line_number
                        .saturating_sub(contract_lines)
                        .max(1),
                );
            }
        }
    }
    for (handle, value) in module.constants.iter() {
        if let Some(name) = &value.name {
            if !contract.contains(name) {
                out.insert(
                    name.clone(),
                    module
                        .constants
                        .get_span(handle)
                        .location(source)
                        .line_number
                        .saturating_sub(contract_lines)
                        .max(1),
                );
            }
        }
    }
    for (handle, value) in module.overrides.iter() {
        if let Some(name) = &value.name {
            if !contract.contains(name) {
                out.insert(
                    name.clone(),
                    module
                        .overrides
                        .get_span(handle)
                        .location(source)
                        .line_number
                        .saturating_sub(contract_lines)
                        .max(1),
                );
            }
        }
    }
    out
}

fn namespace_module(
    module: &mut naga::Module,
    contract: &BTreeSet<String>,
    prefix: &str,
    renamed: &mut BTreeMap<String, String>,
) {
    let type_handles: Vec<_> = module
        .types
        .iter()
        .filter_map(|(handle, value)| {
            value
                .name
                .as_ref()
                .and_then(|name| (!contract.contains(name)).then_some((handle, name.clone())))
        })
        .collect();
    for (handle, old) in type_handles {
        let new = format!("{prefix}{old}");
        let mut value = module.types[handle].clone();
        value.name = Some(new.clone());
        module.types.replace(handle, value);
        renamed.insert(old, new);
    }

    for (_, value) in module.functions.iter_mut() {
        if let Some(old) = value.name.clone() {
            if !contract.contains(&old) && !old.starts_with(prefix) {
                let new = format!("{prefix}{old}");
                value.name = Some(new.clone());
                renamed.insert(old, new);
            }
        }
    }
    for (_, value) in module.global_variables.iter_mut() {
        if let Some(old) = value.name.clone() {
            if !contract.contains(&old) && !old.starts_with(prefix) {
                let new = format!("{prefix}{old}");
                value.name = Some(new.clone());
                renamed.insert(old, new);
            }
        }
    }
    for (_, value) in module.constants.iter_mut() {
        if let Some(old) = value.name.clone() {
            if !contract.contains(&old) && !old.starts_with(prefix) {
                let new = format!("{prefix}{old}");
                value.name = Some(new.clone());
                renamed.insert(old, new);
            }
        }
    }
    for (_, value) in module.overrides.iter_mut() {
        if let Some(old) = value.name.clone() {
            if !contract.contains(&old) && !old.starts_with(prefix) {
                let new = format!("{prefix}{old}");
                value.name = Some(new.clone());
                renamed.insert(old, new);
            }
        }
    }
}

fn type_is(module: &naga::Module, ty: naga::Handle<naga::Type>, label: &str) -> bool {
    use naga::{ScalarKind, TypeInner, VectorSize};
    match (label, &module.types[ty].inner) {
        ("u32", TypeInner::Scalar(s)) => s.kind == ScalarKind::Uint && s.width == 4,
        (
            "vec2f",
            TypeInner::Vector {
                size: VectorSize::Bi,
                scalar,
            },
        ) => scalar.kind == ScalarKind::Float && scalar.width == 4,
        (
            "vec3f",
            TypeInner::Vector {
                size: VectorSize::Tri,
                scalar,
            },
        ) => scalar.kind == ScalarKind::Float && scalar.width == 4,
        (
            "vec4f",
            TypeInner::Vector {
                size: VectorSize::Quad,
                scalar,
            },
        ) => scalar.kind == ScalarKind::Float && scalar.width == 4,
        _ => false,
    }
}

fn convert_entry_adapter(
    module: &mut naga::Module,
    prefix: &str,
) -> Result<String, CompositionError> {
    let Some(index) = module
        .entry_points
        .iter()
        .position(|entry| entry.stage == naga::ShaderStage::Vertex)
    else {
        return Err(CompositionError(
            "missing compatible @vertex entry point".into(),
        ));
    };
    if module.entry_points.len() != 1 {
        return Err(CompositionError(
            "vertex module may contain only one shader entry point".into(),
        ));
    }
    let entry = module.entry_points.remove(index);
    let expected = ["vec3f", "vec3f", "vec4f", "vec2f", "vec3f", "u32", "u32"];
    let expected_binding = |index: usize, binding: Option<&naga::Binding>| match (index, binding) {
        (0..=4, Some(naga::Binding::Location { location, .. })) => *location == index as u32,
        (5, Some(naga::Binding::BuiltIn(naga::BuiltIn::VertexIndex))) => true,
        (6, Some(naga::Binding::BuiltIn(naga::BuiltIn::InstanceIndex))) => true,
        _ => false,
    };
    if entry.function.arguments.len() != expected.len()
        || entry
            .function
            .arguments
            .iter()
            .zip(expected)
            .enumerate()
            .any(|(index, (argument, expected))| {
                !type_is(module, argument.ty, expected)
                    || !expected_binding(index, argument.binding.as_ref())
            })
        || entry.function.result.as_ref().is_none_or(|result| {
            !type_is(module, result.ty, "vec4f")
                || !matches!(
                    result.binding,
                    Some(naga::Binding::BuiltIn(naga::BuiltIn::Position { .. }))
                )
        })
    {
        return Err(CompositionError(
            "vertex entry point requires @location(0..4) position/normal/tangent/uv/previous_position, @builtin(vertex_index), @builtin(instance_index), and -> @builtin(position) vec4f, all with f32/u32 types".into(),
        ));
    }

    let mut function = entry.function;
    for argument in &mut function.arguments {
        argument.binding = None;
    }
    if let Some(result) = &mut function.result {
        result.binding = None;
    }
    let name = format!("{prefix}{}", entry.name);
    function.name = Some(name.clone());
    module.functions.append(function, naga::Span::UNDEFINED);
    Ok(name)
}

fn blank_preserve_lines(text: &mut String, ranges: &mut Vec<std::ops::Range<usize>>) {
    ranges.sort_by_key(|range| range.start);
    let bytes = unsafe { text.as_bytes_mut() };
    for range in ranges {
        for byte in &mut bytes[range.clone()] {
            if *byte != b'\n' && *byte != b'\r' {
                *byte = b' ';
            }
        }
    }
}

fn evaluation_block(mode: VertexModuleMode, hook: &str, previous_is_final: bool) -> String {
    match mode {
        VertexModuleMode::Modifier => {
            // The post-solver history buffer contains the vertex actually
            // rendered in the previous frame, AFTER this WGSL modifier.
            // Applying a user-supplied previous displacement again would
            // double-deform the historical vertex and create false velocity.
            let previous_output = if previous_is_final {
                "graphon_vertex_context.previous.position"
            } else {
                "graphon_vertex_result.previous_position"
            };
            format!(
                r#"let graphon_vertex_context = GraphonVertexContext(
    vs_pos,
    vs_nrm,
    vec4<f32>(vs_tan, graphon_tangent_sign),
    in.uv,
    vi,
    oi,
    graphon_topology_generation,
    graphon_tear_side,
    GraphonPreviousVertexContext(
        vs_prev_pos,
        vs_prev_nrm,
        vec4<f32>(vs_prev_tan, graphon_tangent_sign),
        graphon_previous_topology_generation,
        graphon_previous_tear_side,
        graphon_history_valid,
    ),
    object.model,
    object.prev_model,
    frame.view_proj,
    frame.prev_view_proj,
    frame.params.x,
    u32(max(frame.shadows.y, 0.0)),
    object.params,
);
let graphon_vertex_result = {hook}(graphon_vertex_context);
vs_pos = graphon_vertex_result.position;
vs_nrm = graphon_vertex_result.normal;
vs_tan = graphon_vertex_result.tangent.xyz;
vs_prev_pos = {previous_output};
graphon_history_valid = select(0u, 1u,
    graphon_history_valid != 0u && graphon_vertex_result.history_valid != 0u);
"#
            )
        }
        VertexModuleMode::EntryAdapter => {
            let previous_eval = if previous_is_final {
                String::new()
            } else {
                format!(
                    r#"let graphon_entry_previous = {hook}(
    vs_prev_pos,
    vs_prev_nrm,
    vec4<f32>(vs_prev_tan, graphon_tangent_sign),
    in.uv,
    vs_prev_pos,
    vi,
    oi,
);
vs_prev_pos = graphon_entry_previous.xyz;
"#
                )
            };
            format!(
                r#"let graphon_entry_now = {hook}(
    vs_pos,
    vs_nrm,
    vec4<f32>(vs_tan, graphon_tangent_sign),
    in.uv,
    vs_prev_pos,
    vi,
    oi,
);
vs_pos = graphon_entry_now.xyz;
{previous_eval}"#
            )
        }
    }
}

fn compose_uncached(
    host: &str,
    user: &str,
    pass: VertexPass,
    layout_signature: u64,
) -> Result<VertexComposition, CompositionError> {
    if host.matches(MODULE_MARKER).count() != 1 {
        return Err(CompositionError(
            "vertex host must contain exactly one module insertion marker".into(),
        ));
    }
    if host.matches(EVAL_MARKER).count() == 0 {
        return Err(CompositionError(
            "vertex host contains no evaluation insertion marker".into(),
        ));
    }

    let (_, host_module, _) = parse_resolved(
        &host.replace(MODULE_MARKER, "").replace(EVAL_MARKER, ""),
        "vertex host",
    )?;
    let contract = contract_names();
    let (user_resolved, mut user_module, _, contract_lines) = parse_user(user)?;
    let mut original = original_lines(&user_module, &user_resolved, contract_lines, &contract);
    // Naga stores entry-point functions separately from Module::functions.
    // Preserve the original entry declaration before converting it to a
    // regular callable function for the vertex adapter.
    let original_entry = user_module
        .entry_points
        .iter()
        .find(|entry| entry.stage == naga::ShaderStage::Vertex)
        .and_then(|entry| {
            let declaration = format!("fn {}", entry.name);
            user_resolved
                .lines()
                .enumerate()
                .find(|(_, line)| line.contains(&declaration))
                .map(|(index, _)| {
                    (
                        entry.name.clone(),
                        (index as u32 + 1).saturating_sub(contract_lines).max(1),
                    )
                })
        });

    let modifier = user_module
        .functions
        .iter()
        .find_map(|(_, function)| {
            (function.name.as_deref() == Some("graphon_vertex_modify")).then_some(())
        })
        .is_some();
    let entry = user_module
        .entry_points
        .iter()
        .any(|entry| entry.stage == naga::ShaderStage::Vertex);
    let mode = match (modifier, entry) {
        (true, false) => VertexModuleMode::Modifier,
        (false, true) => VertexModuleMode::EntryAdapter,
        (true, true) => {
            return Err(CompositionError(
                "vertex module must define either graphon_vertex_modify or graphon_vertex_entry, not both".into(),
            ))
        }
        (false, false) => {
            return Err(CompositionError(
                "vertex module must define fn graphon_vertex_modify(GraphonVertexContext) -> GraphonVertexResult or @vertex graphon_vertex_entry".into(),
            ))
        }
    };
    if mode == VertexModuleMode::Modifier && !user_module.entry_points.is_empty() {
        return Err(CompositionError(
            "modifier vertex modules may not declare additional shader entry points".into(),
        ));
    }

    let key_seed = format!(
        "{}|{}|{}|{}",
        crate::hash::fnv1a(user.as_bytes()),
        pass.code(),
        layout_signature,
        crate::hash::fnv1a(host.as_bytes())
    );
    let prefix = format!(
        "graphon_u_{:016x}_",
        crate::hash::fnv1a(key_seed.as_bytes())
    );
    let mut source_map = VertexSourceMap::default();

    let hook = if mode == VertexModuleMode::EntryAdapter {
        convert_entry_adapter(&mut user_module, &prefix)?
    } else {
        String::new()
    };

    namespace_module(
        &mut user_module,
        &contract,
        &prefix,
        &mut source_map.renamed,
    );
    let hook = if mode == VertexModuleMode::Modifier {
        source_map
            .renamed
            .get("graphon_vertex_modify")
            .cloned()
            .ok_or_else(|| CompositionError("graphon_vertex_modify was not emitted".into()))?
    } else {
        hook
    };

    let mut host_bindings = BTreeMap::new();
    for (_, global) in host_module.global_variables.iter() {
        if let (Some(binding), Some(name)) = (&global.binding, &global.name) {
            host_bindings.insert(
                (binding.group, binding.binding),
                (name.clone(), resource_signature(&host_module, global)),
            );
        }
    }

    // Independent resources are legal in the post-solver compute host: its
    // output is baked once and consumed by every raster/shadow/RT pass.
    // Other hosts cannot provide these resources and continue to reject them.
    let independent_compute = host.contains("//%GRAPHON_MODIFIER_COMPUTE_V1");
    let mut extra_slots = BTreeMap::<(u32, u32), u32>::new();
    let mut aliases = BTreeMap::new();
    for (_, global) in user_module.global_variables.iter() {
        let Some(binding) = &global.binding else {
            continue;
        };
        let Some(name) = &global.name else {
            continue;
        };
        let user_signature = resource_signature(&user_module, global);
        let original_name = source_map
            .renamed
            .iter()
            .find_map(|(original, renamed)| (renamed == name).then_some(original.as_str()))
            .unwrap_or(name);
        // Prefer an identical host symbol even if the user's binding number
        // differs. This is a safe @group/@binding remap because the engine
        // already owns that resource at its canonical layout slot.
        let compatible_by_name = host_bindings.values().find(|(host_name, signature)| {
            host_name == original_name && signature == &user_signature
        });
        let compatible_at_slot = (!independent_compute)
            .then(|| {
                host_bindings
                    .get(&(binding.group, binding.binding))
                    .filter(|(_, signature)| signature == &user_signature)
            })
            .flatten();
        let Some((host_name, _)) = compatible_by_name.or(compatible_at_slot) else {
            if independent_compute {
                let slot = (binding.group, binding.binding);
                // BTreeMap preserves deterministic relocation across reloads.
                extra_slots.entry(slot).or_insert(0);
                continue;
            }
            if let Some((host_name, host_signature)) =
                host_bindings.get(&(binding.group, binding.binding))
            {
                return Err(CompositionError(format!(
                    "vertex resource {name} conflicts with host {host_name} at @group({}) @binding({}): {user_signature} vs {host_signature}",
                    binding.group, binding.binding
                )));
            }
            return Err(CompositionError(format!(
                "vertex resource {name} uses @group({}) @binding({}), which is not available in the {:?} host layout",
                binding.group, binding.binding, pass
            )));
        };
        aliases.insert(name.clone(), host_name.clone());
    }
    let extra_resources: Vec<_> = extra_slots
        .keys()
        .enumerate()
        .map(|(index, &(group, binding))| VertexAdditionalResource {
            original_group: group,
            original_binding: binding,
            compute_binding: index as u32,
        })
        .collect();
    for extra in &extra_resources {
        extra_slots.insert(
            (extra.original_group, extra.original_binding),
            extra.compute_binding,
        );
    }
    source_map.resource_aliases = aliases.clone();
    // Rebind references in Naga IR, not in emitted WGSL text. Textual token
    // replacement also renames unrelated structure members, local variables
    // and comments which happen to spell the same as a resource.
    let mut rebound_resources = BTreeSet::new();
    for (_, global) in user_module.global_variables.iter_mut() {
        if let Some(binding) = global.binding.as_mut() {
            if let Some(&slot) = extra_slots.get(&(binding.group, binding.binding)) {
                binding.group = 1;
                binding.binding = slot;
            }
        }
        if let Some(host_name) = global
            .name
            .as_ref()
            .and_then(|name| aliases.get(name))
            .cloned()
        {
            if !rebound_resources.insert(host_name.clone()) {
                return Err(CompositionError(format!(
                    "multiple vertex resources alias the same host binding {host_name}"
                )));
            }
            global.name = Some(host_name);
        }
    }

    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&user_module)
    .map_err(|error| CompositionError(format!("transformed vertex module: {error}")))?;
    let mut declarations =
        naga::back::wgsl::write_string(&user_module, &info, naga::back::wgsl::WriterFlags::empty())
            .map_err(|error| CompositionError(format!("vertex WGSL emission: {error}")))?;

    if !aliases.is_empty() {
        let parsed = naga::front::wgsl::parse_str(&declarations).map_err(|error| {
            CompositionError(format!("internal vertex emission parse: {error}"))
        })?;
        let mut ranges = Vec::new();
        for (handle, global) in parsed.global_variables.iter() {
            if global
                .name
                .as_ref()
                .is_some_and(|name| rebound_resources.contains(name))
            {
                if let Some(mut range) = parsed.global_variables.get_span(handle).to_range() {
                    // Naga spans can begin at 'var', after @group/@binding.
                    // Removing only that span leaves orphan attributes, which
                    // the WGSL frontend rejects. Blank the complete declaration.
                    if !declarations[range.clone()].contains(';') {
                        if let Some(offset) = declarations[range.end..].find(';') {
                            range.end += offset + 1;
                        }
                    }
                    range.start = declarations[..range.start]
                        .rfind('\n')
                        .map_or(0, |offset| offset + 1);
                    while range.start > 0 {
                        let prev_end = range.start - 1;
                        let prev_start = declarations[..prev_end]
                            .rfind('\n')
                            .map_or(0, |offset| offset + 1);
                        let preceding = declarations[prev_start..prev_end].trim();
                        if preceding.starts_with("@group(") || preceding.starts_with("@binding(") {
                            range.start = prev_start;
                        } else {
                            break;
                        }
                    }
                    ranges.push(range);
                }
            }
        }
        blank_preserve_lines(&mut declarations, &mut ranges);
    }

    // The compute post-solver host supplies a true previous FINAL vertex from
    // persistent GPU history. Raster vertex hosts instead supply pre-user
    // vertices and may evaluate the previous stage independently.
    let previous_is_final = host.contains("//%GRAPHON_MODIFIER_COMPUTE_V1");
    let eval = evaluation_block(mode, &hook, previous_is_final);
    let module_at = host.find(MODULE_MARKER).expect("marker count verified");
    let generated_base_line = host[..module_at].matches('\n').count() as u32 + 1;

    let emitted_for_map =
        naga::back::wgsl::write_string(&user_module, &info, naga::back::wgsl::WriterFlags::empty())
            .map_err(|error| CompositionError(format!("vertex source-map emission: {error}")))?;
    if let Ok(emitted_module) = naga::front::wgsl::parse_str(&emitted_for_map) {
        let mut inverse: BTreeMap<_, _> = source_map
            .renamed
            .iter()
            .map(|(old, new)| (new.clone(), old.clone()))
            .collect();
        if let (VertexModuleMode::EntryAdapter, Some((name, line))) = (mode, original_entry) {
            inverse.insert(hook.clone(), name.clone());
            original.insert(name, line);
        }
        // Structure and constant diagnostics also need the original source
        // location, not only helper functions and resource declarations.
        for (handle, ty) in emitted_module.types.iter() {
            if let Some((old, original_line)) = ty
                .name
                .as_ref()
                .and_then(|name| inverse.get(name))
                .and_then(|old| original.get(old).map(|line| (old, line)))
            {
                let span = emitted_module.types.get_span(handle);
                source_map.entries.push(VertexSourceMapEntry {
                    symbol: old.clone(),
                    original_line: *original_line,
                    generated_line: generated_base_line
                        + span.location(&emitted_for_map).line_number
                        - 1,
                    generated_end_line: generated_base_line
                        + span
                            .to_range()
                            .map(|range| {
                                emitted_for_map[..range.end]
                                    .bytes()
                                    .filter(|&b| b == b'\n')
                                    .count() as u32
                            })
                            .unwrap_or(0),
                });
            }
        }
        for (handle, constant) in emitted_module.constants.iter() {
            if let Some((old, original_line)) = constant
                .name
                .as_ref()
                .and_then(|name| inverse.get(name))
                .and_then(|old| original.get(old).map(|line| (old, line)))
            {
                let span = emitted_module.constants.get_span(handle);
                source_map.entries.push(VertexSourceMapEntry {
                    symbol: old.clone(),
                    original_line: *original_line,
                    generated_line: generated_base_line
                        + span.location(&emitted_for_map).line_number
                        - 1,
                    generated_end_line: generated_base_line
                        + span
                            .to_range()
                            .map(|range| {
                                emitted_for_map[..range.end]
                                    .bytes()
                                    .filter(|&b| b == b'\n')
                                    .count() as u32
                            })
                            .unwrap_or(0),
                });
            }
        }
        for (handle, function) in emitted_module.functions.iter() {
            if let Some(name) = &function.name {
                if let Some(old) = inverse.get(name) {
                    if let Some(original_line) = original.get(old) {
                        source_map.entries.push(VertexSourceMapEntry {
                            symbol: old.clone(),
                            original_line: *original_line,
                            generated_line: generated_base_line
                                + emitted_module
                                    .functions
                                    .get_span(handle)
                                    .location(&emitted_for_map)
                                    .line_number
                                - 1,
                            generated_end_line: generated_base_line
                                + emitted_module
                                    .functions
                                    .get_span(handle)
                                    .to_range()
                                    .map(|range| {
                                        emitted_for_map[..range.end]
                                            .bytes()
                                            .filter(|&b| b == b'\n')
                                            .count() as u32
                                    })
                                    .unwrap_or(0),
                        });
                    }
                }
            }
        }
        for (handle, global) in emitted_module.global_variables.iter() {
            if let Some(name) = &global.name {
                if let Some(old) = inverse.get(name) {
                    if let Some(original_line) = original.get(old) {
                        source_map.entries.push(VertexSourceMapEntry {
                            symbol: old.clone(),
                            original_line: *original_line,
                            generated_line: generated_base_line
                                + emitted_module
                                    .global_variables
                                    .get_span(handle)
                                    .location(&emitted_for_map)
                                    .line_number
                                - 1,
                            generated_end_line: generated_base_line
                                + emitted_module
                                    .global_variables
                                    .get_span(handle)
                                    .to_range()
                                    .map(|range| {
                                        emitted_for_map[..range.end]
                                            .bytes()
                                            .filter(|&b| b == b'\n')
                                            .count() as u32
                                    })
                                    .unwrap_or(0),
                        });
                    }
                }
            }
        }
    }
    source_map.entries.sort_by_key(|entry| entry.generated_line);

    let source = host
        .replacen(MODULE_MARKER, &declarations, 1)
        .replace(EVAL_MARKER, &eval);
    let resolved = crate::resources::try_resolve_imports(&source)
        .map_err(|error| CompositionError(format!("linked vertex host imports: {error}")))?;
    let linked = naga::front::wgsl::parse_str(&resolved).map_err(|error| {
        let mapped = error
            .location(&resolved)
            .and_then(|location| {
                source_map
                    .original_line(location.line_number)
                    .map(|(symbol, line)| format!("; user {symbol} line {line}"))
            })
            .unwrap_or_default();
        CompositionError(format!(
            "linked vertex WGSL{mapped}: {}",
            error.emit_to_string(&resolved)
        ))
    })?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&linked)
    .map_err(|error| {
        let mapped = error
            .location(&resolved)
            .and_then(|location| {
                source_map
                    .original_line(location.line_number)
                    .map(|(symbol, line)| format!("; user {symbol} line {line}"))
            })
            .unwrap_or_default();
        CompositionError(format!("linked vertex WGSL{mapped}: {error}"))
    })?;

    let key_text = format!(
        "{}|{}|{}|{}",
        crate::hash::fnv1a(host.as_bytes()),
        crate::hash::fnv1a(user.as_bytes()),
        pass.code(),
        layout_signature
    );
    Ok(VertexComposition {
        extra_resources,
        source,
        declarations,
        evaluation: eval,
        variant_key: crate::hash::fnv1a(key_text.as_bytes()),
        mode,
        source_map,
    })
}

type CacheKey = (u64, u64, u8, u64);
static COMPOSITION_CACHE: OnceLock<Mutex<HashMap<CacheKey, Arc<VertexComposition>>>> =
    OnceLock::new();

pub fn compose_vertex_wgsl_cached(
    host: &str,
    user: &str,
    pass: VertexPass,
    layout_signature: u64,
) -> Result<Arc<VertexComposition>, CompositionError> {
    let key = (
        crate::hash::fnv1a(host.as_bytes()),
        crate::hash::fnv1a(user.as_bytes()),
        pass.code(),
        layout_signature,
    );
    let cache = COMPOSITION_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(value) = cache
        .lock()
        .expect("vertex composition cache")
        .get(&key)
        .cloned()
    {
        return Ok(value);
    }
    let value = Arc::new(compose_uncached(host, user, pass, layout_signature)?);
    cache
        .lock()
        .expect("vertex composition cache")
        .insert(key, value.clone());
    Ok(value)
}

pub fn compose_vertex_wgsl(
    host: &str,
    user: &str,
    pass: VertexPass,
    layout_signature: u64,
) -> Result<VertexComposition, CompositionError> {
    compose_uncached(host, user, pass, layout_signature)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = r#"
struct HostFrame { value: vec4f, view_proj: mat4x4f, prev_view_proj: mat4x4f, params: vec4f, shadows: vec4f }
@group(0) @binding(0) var<uniform> frame: HostFrame;
// %GRAPHON_VERTEX_MODULES%
@vertex
fn vs_main(
    @location(0) position: vec3f,
    @location(1) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @builtin(vertex_index) vi: u32,
    @builtin(instance_index) oi: u32,
) -> @builtin(position) vec4f {
    var vs_pos = position;
    var vs_nrm = normal;
    var vs_tan = tangent.xyz;
    var vs_prev_pos = position;
    var vs_prev_nrm = normal;
    var vs_prev_tan = tangent.xyz;
    let graphon_tangent_sign = tangent.w;
    var graphon_history_valid = 1u;
    let graphon_topology_generation = 0u;
    let graphon_previous_topology_generation = 0u;
    let graphon_tear_side = 0u;
    let graphon_previous_tear_side = 0u;
    var in = GraphonTestInput(position, normal, tangent, uv);
    let object = GraphonTestObject(
        mat4x4f(), mat4x4f(), vec4f(0.0), vec4f(0.0)
    );
    // %GRAPHON_VERTEX_EVALUATE%
    return vec4f(vs_pos, 1.0);
}
struct GraphonTestInput { pos: vec3f, normal: vec3f, tangent: vec4f, uv: vec2f }
struct GraphonTestObject {
    model: mat4x4f,
    prev_model: mat4x4f,
    params: vec4f,
    padding: vec4f,
}
"#;

    #[test]
    fn post_solver_uses_actual_previous_final_vertex() {
        let post_host = include_str!("../shaders/deformable_vertex_modifier.wgsl");
        let entry = r#"
@vertex fn moving(
    @location(0) position: vec3f,
    @location(1) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) previous: vec3f,
    @builtin(vertex_index) vertex_id: u32,
    @builtin(instance_index) instance_id: u32,
) -> @builtin(position) vec4f {
    return vec4f(position + vec3f(0.0, uv.y, 0.0), 1.0);
}
"#;
        let result = compose_vertex_wgsl(post_host, entry, VertexPass::RayGeometry, 17)
            .expect("post-solver vertex entry");
        assert!(result.evaluation.contains("graphon_entry_now"));
        assert!(
            !result.evaluation.contains("graphon_entry_previous"),
            "previous FINAL geometry must not be modified a second time"
        );

        let modifier = r#"
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    var out = graphon_vertex_identity(v);
    out.position.x += 1.0;
    out.previous_position.x += 100.0;
    return out;
}
"#;
        let result = compose_vertex_wgsl(post_host, modifier, VertexPass::RayGeometry, 17)
            .expect("post-solver modifier");
        assert!(result
            .evaluation
            .contains("vs_prev_pos = graphon_vertex_context.previous.position;"));
        assert!(!result
            .evaluation
            .contains("vs_prev_pos = graphon_vertex_result.previous_position;"));
    }

    #[test]
    fn modifier_is_namespaced_and_cached() {
        let user = r#"
fn helper(position: vec3f) -> vec3f { return position + vec3f(0.0, 1.0, 0.0); }
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    var out = graphon_vertex_identity(v);
    out.position = helper(v.position);
    return out;
}
"#;
        let result = compose_vertex_wgsl(HOST, user, VertexPass::GBuffer, 17).unwrap();
        assert!(result.source.contains("graphon_u_"));
        assert!(!result.source.contains(EVAL_MARKER));
        assert_eq!(result.mode, VertexModuleMode::Modifier);
        assert!(result.source_map.renamed.contains_key("helper"));
        let last_user_line = result
            .source_map
            .entries
            .iter()
            .map(|entry| entry.generated_end_line)
            .max()
            .expect("mapped user functions");
        assert!(
            result
                .source_map
                .original_line(last_user_line + 1)
                .is_none(),
            "host WGSL must not be reported as user code"
        );
        let a = compose_vertex_wgsl_cached(HOST, user, VertexPass::GBuffer, 17).unwrap();
        let b = compose_vertex_wgsl_cached(HOST, user, VertexPass::GBuffer, 17).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn existing_resource_binding_is_aliased() {
        let user = r#"
struct UserFrame { value: vec4f, view_proj: mat4x4f, prev_view_proj: mat4x4f, params: vec4f, shadows: vec4f }
@group(0) @binding(0) var<uniform> user_frame: UserFrame;
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    var out = graphon_vertex_identity(v);
    out.position.x += user_frame.value.x;
    return out;
}
"#;
        let result = compose_vertex_wgsl(HOST, user, VertexPass::Forward, 2).unwrap();
        assert!(result
            .source_map
            .resource_aliases
            .values()
            .any(|name| name == "frame"));
        assert!(!result.source.contains("var<uniform> graphon_u_"));
    }

    #[test]
    fn aliased_resource_does_not_rename_unrelated_struct_members() {
        let user = r#"
struct UserFrame { value: vec4f, view_proj: mat4x4f, prev_view_proj: mat4x4f, params: vec4f, shadows: vec4f }
struct UserLocal { user_frame: vec4f }
@group(0) @binding(0) var<uniform> user_frame: UserFrame;
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    let local = UserLocal(vec4f(2.0));
    var result = graphon_vertex_identity(v);
    result.position.x += user_frame.value.x + local.user_frame.x;
    return result;
}
"#;
        let result = compose_vertex_wgsl(HOST, user, VertexPass::Forward, 2).unwrap();
        assert!(result.source.contains(".user_frame.x"), "{}", result.source);
        assert!(result.source.contains("frame.value.x"), "{}", result.source);
    }

    #[test]
    fn vertex_entry_location_mismatch_is_diagnostic_not_reordered() {
        let user = r#"
@vertex fn wrong(
    @location(1) position: vec3f,
    @location(0) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) previous: vec3f,
    @builtin(vertex_index) vertex_id: u32,
    @builtin(instance_index) instance_id: u32,
) -> @builtin(position) vec4f {
    return vec4f(position, 1.0);
}
"#;
        let error = compose_vertex_wgsl(HOST, user, VertexPass::GBuffer, 3).unwrap_err();
        assert!(error.0.contains("@location(0..4)"), "{}", error.0);
    }

    #[test]
    fn cache_invalidation_keys_include_source_layout_and_pass() {
        let user = "fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult { return graphon_vertex_identity(v); }";
        let a = compose_vertex_wgsl_cached(HOST, user, VertexPass::GBuffer, 17).unwrap();
        let same = compose_vertex_wgsl_cached(HOST, user, VertexPass::GBuffer, 17).unwrap();
        let changed_source = format!("{}\n// revision", user);
        let source =
            compose_vertex_wgsl_cached(HOST, &changed_source, VertexPass::GBuffer, 17).unwrap();
        let layout = compose_vertex_wgsl_cached(HOST, user, VertexPass::GBuffer, 18).unwrap();
        let pass = compose_vertex_wgsl_cached(HOST, user, VertexPass::Shadow, 17).unwrap();
        assert!(Arc::ptr_eq(&a, &same));
        for other in [&source, &layout, &pass] {
            assert_ne!(a.variant_key, other.variant_key);
            assert!(!Arc::ptr_eq(&a, other));
        }
    }

    #[test]
    fn compatible_resource_is_remapped_between_binding_groups() {
        let user = r#"
struct RenamedFrame { value: vec4f, view_proj: mat4x4f, prev_view_proj: mat4x4f, params: vec4f, shadows: vec4f }
@group(3) @binding(2) var<uniform> frame: RenamedFrame;
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    var out = graphon_vertex_identity(v);
    out.position.x += frame.value.x;
    return out;
}
"#;
        let result = compose_vertex_wgsl(HOST, user, VertexPass::Forward, 2).unwrap();
        assert!(result
            .source_map
            .resource_aliases
            .values()
            .any(|name| name == "frame"));
        assert!(!result.source.contains("@group(3) @binding(2)"));
    }

    #[test]
    fn incompatible_resource_layout_is_rejected() {
        let user = r#"
struct BadFrame { value: vec4f }
@group(0) @binding(0) var<uniform> user_frame: BadFrame;
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    return graphon_vertex_identity(v);
}
"#;
        let error = compose_vertex_wgsl(HOST, user, VertexPass::Forward, 2).unwrap_err();
        assert!(error.0.contains("conflicts"), "{}", error.0);
    }

    #[test]
    fn differently_named_vertex_entry_is_adapted() {
        let user = r#"
@vertex fn custom_cloth_entry(
    @location(0) p: vec3f,
    @location(1) n: vec3f,
    @location(2) t: vec4f,
    @location(3) uv: vec2f,
    @location(4) previous: vec3f,
    @builtin(vertex_index) vertex_id: u32,
    @builtin(instance_index) instance_id: u32,
) -> @builtin(position) vec4f {
    return vec4f(p + vec3f(0.0, uv.y, 0.0), 1.0);
}
"#;
        let result = compose_vertex_wgsl(HOST, user, VertexPass::GBuffer, 3).unwrap();
        assert_eq!(result.mode, VertexModuleMode::EntryAdapter);
        assert!(result.source.contains("graphon_entry_now"));
        assert!(!result.source.contains("@vertex fn custom_cloth_entry"));
    }

    #[test]
    fn unavailable_resource_binding_is_rejected() {
        let user = r#"
@group(7) @binding(4) var user_tex: texture_2d<f32>;
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    return graphon_vertex_identity(v);
}
"#;
        let error = compose_vertex_wgsl(HOST, user, VertexPass::Shadow, 0).unwrap_err();
        assert!(error.0.contains("not available"));
    }

    #[test]
    fn entry_point_is_adapted_to_local_vertex_function() {
        let user = r#"
@vertex
fn graphon_vertex_entry(
    @location(0) position: vec3f,
    @location(1) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) previous_position: vec3f,
    @builtin(vertex_index) vertex_id: u32,
    @builtin(instance_index) instance_id: u32,
) -> @builtin(position) vec4f {
    return vec4f(position + vec3f(0.0, uv.x, 0.0), 1.0);
}
"#;
        let result = compose_vertex_wgsl(HOST, user, VertexPass::GBuffer, 0).unwrap();
        assert_eq!(result.mode, VertexModuleMode::EntryAdapter);
        assert!(result.source.contains("graphon_entry_now"));
        assert!(!result.source.contains("@vertex fn graphon_vertex_entry"));
        assert!(
            result
                .source_map
                .entries
                .iter()
                .any(|entry| entry.symbol == "graphon_vertex_entry"),
            "adapted vertex entry must retain original source location"
        );
    }

    #[test]
    fn invalid_user_error_uses_user_line_numbers() {
        let user = "fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {\n    return missing;\n}";
        let error = compose_vertex_wgsl(HOST, user, VertexPass::GBuffer, 0).unwrap_err();
        assert!(error.0.contains("line 2"), "{}", error.0);
    }

    #[test]
    fn modifier_cannot_revalidate_invalid_engine_history() {
        let user = r#"
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    var result = graphon_vertex_identity(v);
    result.history_valid = 1u;
    return result;
}
"#;
        let result = compose_vertex_wgsl(HOST, user, VertexPass::GBuffer, 17)
            .expect("vertex modifier with history override");
        assert!(
            result.evaluation.contains(
                "graphon_history_valid != 0u && graphon_vertex_result.history_valid != 0u"
            ),
            "engine history must be ANDed with the user response, never replaced"
        );
        assert!(
            VERTEX_CONTRACT_WGSL.contains("c.previous.valid != 0u && v.history_valid != 0u"),
            "the clip helper must select current clip on invalid history"
        );
    }

    #[test]
    fn same_vertex_evaluation_contract_for_all_pass_variants() {
        let user = r#"
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    var result = graphon_vertex_identity(v);
    result.position.y += 0.125;
    return result;
}
"#;
        let passes = [
            VertexPass::GBuffer,
            VertexPass::Forward,
            VertexPass::Depth,
            VertexPass::Shadow,
            VertexPass::Motion,
            VertexPass::RayGeometry,
        ];
        let evaluations: Vec<_> = passes
            .iter()
            .map(|&pass| compose_vertex_wgsl(HOST, user, pass, 23).unwrap())
            .collect();
        // Pass-specific namespacing is intentional; compare actual
        // evaluation semantics after normalizing the generated symbol.
        let normalize = |variant: &VertexComposition| {
            variant.evaluation.replace(
                variant
                    .source_map
                    .renamed
                    .get("graphon_vertex_modify")
                    .expect("namespaced modifier"),
                "USER_VERTEX_MODIFIER",
            )
        };
        for variant in &evaluations[1..] {
            assert_eq!(normalize(&evaluations[0]), normalize(variant));
        }
        let unique_keys: std::collections::BTreeSet<_> = evaluations
            .iter()
            .map(|variant| variant.variant_key)
            .collect();
        assert_eq!(unique_keys.len(), passes.len());
    }

    #[test]
    fn topology_change_invalidates_history() {
        let state = VertexTopologyState {
            generation: 2,
            previous_generation: 1,
            tear_side: 1,
            previous_tear_side: 1,
            history_valid: true,
        };
        assert!(!state.can_reproject());
    }
}
