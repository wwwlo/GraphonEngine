//! Specialize WGSL helpers by their Naga call-site image roles. Only signatures
//! that callers actually supply are instantiated; ordinary callers keep the
//! original helper (including ordinary texture parameters in mixed calls).
use super::{engine_helper, skip_wgsl_trivia, MaterialTextureBindings, NagaSourceEdit};
use naga::{Block, Expression, Function, Handle, Module, Statement};
use std::collections::{BTreeMap, HashMap};

type Roles = Vec<Option<u32>>;
type Signature = (Handle<Function>, Roles);
pub(super) type RoleMap = HashMap<String, Roles>;

pub(super) fn image_role(
    module: &Module,
    function: &Function,
    image: Handle<Expression>,
    bindings: &MaterialTextureBindings,
    roles: &[Option<u32>],
) -> Option<u32> {
    match function.expressions[image] {
        Expression::GlobalVariable(h) => bindings.role(module.global_variables[h].name.as_deref()?),
        Expression::FunctionArgument(i) => roles.get(i as usize).copied().flatten(),
        _ => None,
    }
}

struct Planner<'a> {
    source: &'a str,
    module: &'a Module,
    bindings: &'a MaterialTextureBindings,
    prefix: String,
    variants: BTreeMap<Signature, String>,
    queue: Vec<Signature>,
}

// Prevent pathological call-graph combinations. Fail explicitly rather than
// routing an overflowed variant to the wrong physical material pool.
const MAX_VARIANTS: usize = 256;
const MAX_EXTRA_BYTES: usize = 2 * 1024 * 1024;

impl Planner<'_> {
    fn variant(&mut self, key: Signature) -> Result<String, String> {
        if let Some(name) = self.variants.get(&key) {
            return Ok(name.clone());
        }
        if self.queue.len() >= MAX_VARIANTS {
            return Err(format!(
                "more than {MAX_VARIANTS} material-helper role variants"
            ));
        }
        let name = format!("{}{}", self.prefix, self.queue.len());
        self.queue.push(key.clone());
        self.variants.insert(key, name.clone());
        Ok(name)
    }

    fn calls(
        &mut self,
        caller: &Function,
        block: &Block,
        roles: &[Option<u32>],
        edits: &mut Vec<NagaSourceEdit>,
    ) -> Result<(), String> {
        for (stmt, span) in block.span_iter() {
            match stmt {
                Statement::Call {
                    function: target,
                    arguments,
                    ..
                } => {
                    let Some(name) = self.module.functions[*target].name.as_deref() else {
                        continue;
                    };
                    if engine_helper(name).is_some() {
                        continue;
                    }
                    let signature: Roles = arguments
                        .iter()
                        .map(|&expr| image_role(self.module, caller, expr, self.bindings, roles))
                        .collect();
                    if !signature.iter().any(Option::is_some) {
                        continue;
                    }
                    let range = span.to_range().ok_or("missing WGSL call span")?;
                    let mut start = skip_wgsl_trivia(self.source, range.start)
                        .ok_or("invalid WGSL call trivia")?;
                    while self.source.as_bytes().get(start) == Some(&b'(') {
                        start = skip_wgsl_trivia(self.source, start + 1)
                            .ok_or("invalid parenthesized call")?;
                    }
                    if self.source.get(start..start + name.len()) != Some(name)
                        || start + name.len() > range.end
                    {
                        return Err(format!(
                            "cannot locate typed call to {name} at byte {}",
                            range.start
                        ));
                    }
                    let replacement = self.variant((*target, signature))?;
                    edits.push(NagaSourceEdit {
                        range: start..start + name.len(),
                        replacement,
                    });
                }
                Statement::Block(child) => self.calls(caller, child, roles, edits)?,
                Statement::If { accept, reject, .. } => {
                    self.calls(caller, accept, roles, edits)?;
                    self.calls(caller, reject, roles, edits)?;
                }
                Statement::Loop {
                    body, continuing, ..
                } => {
                    self.calls(caller, body, roles, edits)?;
                    self.calls(caller, continuing, roles, edits)?;
                }
                Statement::Switch { cases, .. } => {
                    for case in cases {
                        self.calls(caller, &case.body, roles, edits)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn apply(slice: &str, origin: usize, mut edits: Vec<NagaSourceEdit>) -> String {
    edits.sort_unstable_by_key(|edit| std::cmp::Reverse(edit.range.start));
    let mut result = slice.to_owned();
    for edit in edits {
        result.replace_range(
            edit.range.start - origin..edit.range.end - origin,
            &edit.replacement,
        );
    }
    result
}

/// Naga function spans begin at `fn`, excluding leading @diagnostic and
/// @must_use. Copy these attributes without mistaking punctuation in comments
/// for the preceding declaration terminator.
fn boundary_offsets(source: &str) -> Vec<usize> {
    let mut out = vec![0];
    let mut i = 0;
    while let Some(at) = skip_wgsl_trivia(source, i) {
        let Some(&c) = source.as_bytes().get(at) else {
            break;
        };
        if c == b';' || c == b'}' {
            out.push(at + 1);
        }
        i = at + 1;
    }
    out
}

pub(super) fn expand(
    source: &str,
    module: &Module,
    bindings: &MaterialTextureBindings,
) -> Result<Option<(String, RoleMap)>, String> {
    let mut prefix = "graphon_helper_role_".to_owned();
    while source.contains(&prefix) {
        prefix.push('x');
    }
    let mut plan = Planner {
        source,
        module,
        bindings,
        prefix,
        variants: BTreeMap::new(),
        queue: Vec::new(),
    };
    let mut original_edits = Vec::new();
    for function in module
        .functions
        .iter()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter().map(|ep| &ep.function))
    {
        plan.calls(function, &function.body, &[], &mut original_edits)?;
    }
    if plan.queue.is_empty() {
        return Ok(None);
    }
    let boundaries = boundary_offsets(source);
    let mut output = apply(source, 0, original_edits);
    let original_len = output.len();
    let mut contexts = RoleMap::new();
    let mut next = 0;
    while next < plan.queue.len() {
        let key = plan.queue[next].clone();
        next += 1;
        let generated = plan.variants[&key].clone();
        let (handle, roles) = key;
        let f = &module.functions[handle];
        let name = f.name.as_deref().ok_or("unnamed WGSL helper")?;
        let span = module
            .functions
            .get_span(handle)
            .to_range()
            .ok_or("missing WGSL function span")?;
        let keyword = skip_wgsl_trivia(source, span.start).ok_or("invalid function trivia")?;
        if source.get(keyword..keyword + 2) != Some("fn") {
            return Err(format!("cannot locate declaration of {name}"));
        }
        let ident = skip_wgsl_trivia(source, keyword + 2).ok_or("missing WGSL helper name")?;
        if source.get(ident..ident + name.len()) != Some(name) {
            return Err(format!("mismatched declaration of {name}"));
        }
        let begin = boundaries[boundaries.partition_point(|&b| b <= keyword) - 1];
        let mut edits = vec![NagaSourceEdit {
            range: ident..ident + name.len(),
            replacement: generated.clone(),
        }];
        plan.calls(f, &f.body, &roles, &mut edits)?;
        if output.len() - original_len + span.end - begin > MAX_EXTRA_BYTES {
            return Err(format!(
                "material-helper expansions exceed {MAX_EXTRA_BYTES} bytes"
            ));
        }
        output.push('\n');
        output.push_str(&apply(&source[begin..span.end], begin, edits));
        contexts.insert(generated, roles);
    }
    Ok(Some((output, contexts)))
}
