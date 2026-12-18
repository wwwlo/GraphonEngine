//! Маппинг типов naga->WGSL: скаляры, вектора, форматы, ресурсы, размер буферов (этап R3: механический вынос из shader_graph_universal.rs без изменения логики).

use super::*;
pub(crate) fn scalar_wgsl(s: naga::Scalar) -> Option<&'static str> {
    Some(match (s.kind, s.width) {
        (ScalarKind::Float, 4) => "f32",
        (ScalarKind::Float, 2) => "f16",
        (ScalarKind::Float, 8) => "f64",
        (ScalarKind::Sint, 4) => "i32",
        (ScalarKind::Sint, 8) => "i64",
        (ScalarKind::Uint, 4) => "u32",
        (ScalarKind::Uint, 8) => "u64",
        (ScalarKind::Bool, _) => "bool",
        _ => return None,
    })
}

/// Имя scalar-типа по ScalarKind (у Image хранится только kind; ширина
/// текстур — всегда 4 байта на компонент).
pub(crate) fn scalar_kind_wgsl(kind: ScalarKind) -> Option<&'static str> {
    scalar_wgsl(naga::Scalar { kind, width: 4 })
}

/// Короткий суффикс векторного шортхэнда (vecNf/vecNi/vecNu/vecNh).
pub(crate) fn vector_suffix(kind: ScalarKind) -> Option<&'static str> {
    Some(match kind {
        ScalarKind::Float => "f",
        ScalarKind::Sint => "i",
        ScalarKind::Uint => "u",
        _ => return None,
    })
}

pub(crate) fn size_wgsl(size: VectorSize) -> &'static str {
    match size {
        VectorSize::Bi => "2",
        VectorSize::Tri => "3",
        VectorSize::Quad => "4",
    }
}

pub(crate) fn size_len(size: VectorSize) -> usize {
    match size {
        VectorSize::Bi => 2,
        VectorSize::Tri => 3,
        VectorSize::Quad => 4,
    }
}

/// WGSL-имя типа целиком («vec3f», «array<PointLight, 32>», «VsOut»).
pub(crate) fn wgsl_type(module: &Module, ty: naga::Handle<naga::Type>) -> Option<String> {
    Some(match &module.types[ty].inner {
        TypeInner::Scalar(s) => scalar_wgsl(*s)?.to_string(),
        // Атомики (П.3c): atomic<u32>/atomic<i32> — хранимые типы
        // свободных compute-графов (storage-RW).
        TypeInner::Atomic(s) => match s.kind {
            ScalarKind::Uint => "atomic<u32>".to_string(),
            ScalarKind::Sint => "atomic<i32>".to_string(),
            _ => return None,
        },
        TypeInner::Vector { size, scalar } => {
            if scalar.kind == ScalarKind::Bool {
                format!("vec{}<bool>", size_wgsl(*size))
            } else {
                format!("vec{}{}", size_wgsl(*size), vector_suffix(scalar.kind)?)
            }
        }
        TypeInner::Matrix { columns, rows, .. } => {
            format!("mat{}x{}<f32>", size_wgsl(*columns), size_wgsl(*rows))
        }
        TypeInner::Array { base, size, .. } => {
            let base = wgsl_type(module, *base)?;
            match size {
                naga::ArraySize::Constant(n) => format!("array<{base}, {n}>"),
                _ => format!("array<{base}>"),
            }
        }
        TypeInner::Struct { .. } => module.types[ty].name.clone()?,
        TypeInner::Image {
            dim,
            arrayed,
            class,
        } => {
            let dim = match dim {
                ImageDimension::D1 => "1d",
                ImageDimension::D2 => "2d",
                ImageDimension::D3 => "3d",
                ImageDimension::Cube => "cube",
            };
            let arr = if *arrayed { "_array" } else { "" };
            match class {
                ImageClass::Sampled { kind, multi } => {
                    let scalar = scalar_kind_wgsl(*kind)?;
                    if *multi {
                        format!("texture_multisampled_{dim}{arr}<{scalar}>")
                    } else {
                        format!("texture_{dim}{arr}<{scalar}>")
                    }
                }
                ImageClass::Depth { multi } => {
                    if *multi {
                        // WGSL multisampled depth textures have no array form.
                        if *arrayed || !matches!(dim, "2d") {
                            return None;
                        }
                        format!("texture_depth_multisampled_{dim}")
                    } else {
                        // Preserve depth array and cube array dimensions.
                        format!("texture_depth_{dim}{arr}")
                    }
                }
                ImageClass::Storage { format, access } => {
                    let fmt = storage_format_wgsl(*format)?;
                    let acc = match (
                        access.contains(naga::StorageAccess::LOAD),
                        access.contains(naga::StorageAccess::STORE),
                    ) {
                        (true, true) => "read_write",
                        (true, false) => "read",
                        (false, true) => "write",
                        (false, false) => return None,
                    };
                    format!("texture_storage_{dim}{arr}<{fmt}, {acc}>")
                }
                ImageClass::External => return None,
            }
        }
        TypeInner::Sampler { comparison } => {
            if *comparison {
                "sampler_comparison".to_string()
            } else {
                "sampler".to_string()
            }
        }
        _ => return None,
    })
}

/// WGSL-имя формата storage-текстуры (SG21d); экзотика — не поддержана.
pub(crate) fn storage_format_wgsl(f: naga::StorageFormat) -> Option<&'static str> {
    use naga::StorageFormat as F;
    Some(match f {
        F::R8Unorm => "r8unorm",
        F::R8Snorm => "r8snorm",
        F::R8Uint => "r8uint",
        F::R8Sint => "r8sint",
        F::R16Uint => "r16uint",
        F::R16Sint => "r16sint",
        F::R16Float => "r16float",
        F::Rg8Unorm => "rg8unorm",
        F::Rg8Snorm => "rg8snorm",
        F::Rg8Uint => "rg8uint",
        F::Rg8Sint => "rg8sint",
        F::R32Uint => "r32uint",
        F::R32Sint => "r32sint",
        F::R32Float => "r32float",
        F::Rg16Uint => "rg16uint",
        F::Rg16Sint => "rg16sint",
        F::Rg16Float => "rg16float",
        F::Rgba8Unorm => "rgba8unorm",
        F::Rgba8Snorm => "rgba8snorm",
        F::Rgba8Uint => "rgba8uint",
        F::Rgba8Sint => "rgba8sint",
        F::Rgba16Uint => "rgba16uint",
        F::Rgba16Sint => "rgba16sint",
        F::Rgba16Float => "rgba16float",
        F::Rg32Uint => "rg32uint",
        F::Rg32Sint => "rg32sint",
        F::Rg32Float => "rg32float",
        F::Rgba32Uint => "rgba32uint",
        F::Rgba32Sint => "rgba32sint",
        F::Rgba32Float => "rgba32float",
        _ => return None,
    })
}

/// Класс ресурса по адресу и типу глобала.
pub(crate) fn resource_class_and_ty(
    module: &Module,
    space: AddressSpace,
    ty: naga::Handle<naga::Type>,
) -> Option<(SgResourceClass, String)> {
    let inner = &module.types[ty].inner;
    Some(match space {
        AddressSpace::Uniform => (SgResourceClass::Uniform, wgsl_type(module, ty)?),
        AddressSpace::Storage { access } => (
            if access.contains(naga::StorageAccess::STORE) {
                SgResourceClass::StorageRw
            } else {
                SgResourceClass::StorageRead
            },
            wgsl_type(module, ty)?,
        ),
        AddressSpace::Handle => match inner {
            TypeInner::Image { class, .. } => {
                let ty_name = wgsl_type(module, ty)?;
                let class = match class {
                    ImageClass::Depth { .. } => SgResourceClass::DepthTexture,
                    ImageClass::Sampled { .. } => SgResourceClass::SampledTexture,
                    ImageClass::Storage { .. } => SgResourceClass::StorageTexture,
                    ImageClass::External { .. } => return None,
                };
                (class, ty_name)
            }
            TypeInner::Sampler { comparison } => (
                if *comparison {
                    SgResourceClass::ComparisonSampler
                } else {
                    SgResourceClass::Sampler
                },
                wgsl_type(module, ty)?,
            ),
            _ => return None,
        },
        _ => return None,
    })
}

/// Ресурсная таблица модуля: все `@group/@binding`-глобали разрешённого
/// модуля — и исходника, и вставленных `#import`-модулей. Импортированные
/// помечаются `imported` (декларацию free_source не эмитят — её приносит
/// сам импорт), но в таблице лежат: BGL и бинд-группа обязаны покрывать
/// всё, что декларирует скомпилированный шейдер.
pub(crate) fn collect_resources(
    module: &Module,
    is_user_line: &dyn Fn(u32) -> bool,
) -> Result<Vec<SgResource>, String> {
    let mut out = Vec::new();
    for (gv_handle, gv) in module.global_variables.iter() {
        let Some(binding) = &gv.binding else { continue };
        let span = module.global_variables.get_span(gv_handle);
        let imported = !is_user_line(span.to_range().map(|r| r.start as u32).unwrap_or(0));
        let (class, ty) = resource_class_and_ty(module, gv.space, gv.ty).ok_or_else(|| {
            format!(
                "ресурс {:?}: тип не поддерживается свободным графом",
                gv.name.as_deref().unwrap_or("?")
            )
        })?;
        // SG21a: размер биндинга буфера для min_binding_size BGL.
        let min_size = match class {
            SgResourceClass::Uniform
            | SgResourceClass::StorageRead
            | SgResourceClass::StorageRw => buffer_min_size(module, gv.ty),
            _ => 0,
        };
        out.push(SgResource {
            name: gv.name.clone().unwrap_or_default(),
            class,
            ty,
            group: binding.group,
            binding: binding.binding,
            min_size,
            values: Vec::new(),
            texture: String::new(),
            imported,
        });
    }
    Ok(out)
}

/// Аддитивный ноль типа — нейтраль условного накопления в цикле (SG20c).
/// Числовое вне — «0.0»: не-числовой аккумулятор отвергнет naga при экспорте.
pub(crate) fn additive_zero(inner: &TypeInner) -> String {
    let scalar = |s: naga::Scalar| match s.kind {
        ScalarKind::Sint => "0i".to_string(),
        ScalarKind::Uint => "0u".to_string(),
        ScalarKind::Bool => "false".to_string(),
        _ => "0.0".to_string(),
    };
    match inner {
        TypeInner::Scalar(s) => scalar(*s),
        TypeInner::Vector { size, scalar: s } => {
            let z = scalar(*s);
            let (ctor, suffix, args) = match size {
                VectorSize::Bi => ("vec2", "", format!("{z}, {z}")),
                VectorSize::Tri => ("vec3", "", format!("{z}, {z}, {z}")),
                VectorSize::Quad => ("vec4", "", format!("{z}, {z}, {z}, {z}")),
            };
            let typed = match s.kind {
                ScalarKind::Sint => "<i32>",
                ScalarKind::Uint => "<u32>",
                ScalarKind::Bool => "<bool>",
                _ => suffix,
            };
            format!("{ctor}{typed}({args})")
        }
        _ => "0.0".into(),
    }
}

/// Размер биндинга буфера (SG21a): sizeof типа; у runtime-sized массива —
/// размер элемента (биндинг обязан вмещать хотя бы один). naga считает
/// storage-раскладку: у uniform-буферов со strict-выравниванием (vec3 в
/// структурах) размер может занизиться — такое словит создание пайплайна.
pub(crate) fn buffer_min_size(module: &Module, ty: naga::Handle<naga::Type>) -> u64 {
    let mut ty = ty;
    loop {
        match &module.types[ty].inner {
            TypeInner::Pointer { base, .. } => ty = *base,
            TypeInner::Array {
                base,
                size: naga::ArraySize::Dynamic,
                ..
            } => return module.types[*base].inner.size(module.to_ctx()) as u64,
            _ => return module.types[ty].inner.size(module.to_ctx()) as u64,
        }
    }
}
