//! Входные точки импорта WGSL->граф: ошибки, LineMap, wgsl_to_free_graph*, харвест констант/структур, lower_user_fn (этап R3: механический вынос из shader_graph_universal.rs без изменения логики).
use super::emit::{free_vertex_block, inject_sg_blocks};
use super::*;

#[derive(Clone, Debug, PartialEq)]
pub enum FreeImportError {
    /// Исходник не парсится naga (синтаксис/типы) — строка и сообщение.
    Parse { line: usize, message: String },
    /// В файле нет ровно одной @fragment-функции.
    NoFragmentEntry(String),
    /// Конструкция вне словаря нод — номер строки ИСХОДНИКА и текст.
    UnsupportedConstruct { line: usize, text: String },
    /// Импорт прошёл, но регенерация не валидна (баг импортёра).
    Inconsistent { reason: String },
}

impl std::fmt::Display for FreeImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FreeImportError::Parse { line, message } => {
                write!(f, "строка {line}: не парсится: {message}")
            }
            FreeImportError::NoFragmentEntry(s) => {
                write!(f, "в файле нет ровно одной @fragment-функции: {s}")
            }
            FreeImportError::UnsupportedConstruct { line, text } => write!(
                f,
                "строка {line}: конструкция не выражается нодами графа: {text}"
            ),
            FreeImportError::Inconsistent { reason } => {
                write!(f, "импорт не сошёлся с кодогеном: {reason}")
            }
        }
    }
}

impl std::error::Error for FreeImportError {}

// ─── Раскрытие импортов с картой строк ───────────────────────────────────

/// Карта «строка разрешённого текста → строка ИСХОДНИКА»: раскрытие
/// `#import` подставляет текст модуля, и номера строк съезжают. `None` —
/// строка из вставленного модуля (ошибки в ней показываются позицией в
/// разрешённом тексте).
struct LineMap {
    resolved: String,
    origins: Vec<Option<usize>>,
}

impl LineMap {
    /// Спан из СТРОК ИСХОДНИКА (не из вставленных модулей)?
    fn is_user_span(&self, span: naga::Span) -> bool {
        let Some(r) = span.to_range() else {
            return false;
        };
        let bytes = self.resolved.as_bytes();
        let off = (r.start as usize).min(bytes.len());
        let l = self.resolved[..off].bytes().filter(|&b| b == b'\n').count();
        self.origins.get(l).copied().flatten().is_some()
    }

    /// Строка спана: naga начинает спан стейтмента с конца предыдущего
    /// токена («; <newline> if …») — строку даёт первый непробельный символ
    /// после первого переноса внутри спана; однострочные спаны — первый
    /// непробельный от начала.
    fn span_line(&self, span: naga::Span) -> usize {
        let Some(r) = span.to_range() else { return 0 };
        let bytes = self.resolved.as_bytes();
        let s0 = (r.start as usize).min(bytes.len());
        let e0 = (r.end as usize).min(bytes.len());
        let seg = &bytes[s0..e0];
        let after_nl = match seg.iter().position(|&b| b == b'\n') {
            Some(i) => {
                let mut off = s0 + i + 1;
                while off < e0 && bytes[off].is_ascii_whitespace() {
                    off += 1;
                }
                off.min(e0.saturating_sub(1))
            }
            None => {
                let mut off = s0;
                while off < e0 && bytes[off].is_ascii_whitespace() {
                    off += 1;
                }
                off.min(e0.saturating_sub(1))
            }
        };
        self.line(after_nl as u32)
    }

    /// Строка (с единицы) для смещения в разрешённом тексте.
    fn line(&self, offset: u32) -> usize {
        let l = self.resolved[..(offset as usize).min(self.resolved.len())]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        self.origins
            .get(l)
            .copied()
            .flatten()
            .map_or(l + 1, |src| src + 1)
    }
}

fn expand_imports_with_lines(
    src: &str,
    is_user: bool,
    out: &mut String,
    origins: &mut Vec<Option<usize>>,
    seen: &mut Vec<&'static str>,
) -> Result<(), String> {
    for (i, line) in src.lines().enumerate() {
        let Some(name) = line.trim_start().strip_prefix("#import ") else {
            out.push_str(line);
            out.push('\n');
            origins.push(if is_user { Some(i) } else { None });
            continue;
        };
        let name = name.trim().trim_matches('"');
        let Some((module_name, module_src)) = crate::resources::SHADER_MODULES
            .iter()
            .find(|(n, _)| *n == name)
        else {
            return Err(format!(
                "неизвестный модуль {name:?} (доступны common/objects/proxies)"
            ));
        };
        // Директива заменяется текстом модуля: ни текста, ни строки карты —
        // модуль вносит свои строки сам.
        if !seen.contains(module_name) {
            seen.push(module_name);
            expand_imports_with_lines(module_src, false, out, origins, seen)?;
        }
    }
    Ok(())
}

// ─── WGSL-имена типов ────────────────────────────────────────────────────

// ─── Импорт ──────────────────────────────────────────────────────────────

/// Импорт произвольного .wgsl в свободный граф (SG20a): разбор + lowering
/// + самопроверка (регенерация валидна naga).
pub fn wgsl_to_free_graph(
    src: &str,
    name: &str,
) -> Result<(ShaderGraph, Vec<ShaderGraph>), FreeImportError> {
    let (graph, fns) = wgsl_to_free_graph_impl(src, name)?;
    let has_vertex = graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::FreeVertexOutput));
    // Standalone-выражения у вершины нет (принципиально: нужны атрибуты
    // меша). Самопроверка вершины — сборкой %SG_VS% в шаблоне поверхности
    // (SG-блок — стаб контракта: тело вершины валидно naga в vs-контексте).
    let regenerated = if has_vertex {
        let reason_of = |reason: String| FreeImportError::Inconsistent { reason };
        let vblock = free_vertex_block(&graph).map_err(reason_of)?;
        let (template, _) =
            crate::shader_graph::template_for(SgKind::Surface).map_err(reason_of)?;
        let stub = "    let sg_albedo = vec3f(0.2, 0.4, 0.8);\n    \
             let sg_rough = 0.5;\n    let sg_metal = 0.0;\n    \
             let sg_emissive = vec3f(0.0);\n    \
             let sg_normal = vec3f(0.0, 0.0, 1.0);\n    \
             let n_view = (frame.view * vec4f(sg_normal, 0.0)).xyz;\n    \
             let sg_shading_model = 0.0;\n    \
             let sg_alpha = 1.0;\n    \
             let sg_translucency = 0.0;\n    \
             let sg_subsurface_weight = sg_translucency;\n    \
             let sg_subsurface_color = vec3f(1.0);\n    \
             let sg_subsurface_radius = 0.035;\n    \
             let sg_thickness = 0.0;\n    \
             let sg_custom_diffuse = vec3f(0.0);\n";
        let probe = inject_sg_blocks(template, stub, &vblock, "").map_err(reason_of)?;
        crate::shader_graph::validate_wgsl(&probe).map_err(|reason| {
            eprintln!(
                "VALIDATE-FAIL (vertex):
{reason}
---SOURCE---
{probe}"
            );
            FreeImportError::Inconsistent { reason }
        })?;
        probe
    } else {
        free_source(&graph, &fns).map_err(|reason| {
            eprintln!("SELFCHECK-FAIL:\n{reason}");
            FreeImportError::Inconsistent { reason }
        })?
    };
    crate::shader_graph::validate_wgsl(&regenerated).map_err(|reason| {
        eprintln!(
            "VALIDATE-FAIL:
{reason}
---SOURCE---
{regenerated}"
        );
        FreeImportError::Inconsistent { reason }
    })?;
    let graph = crate::shader_graph::expand_repeat_cores(&graph);
    let fns: Vec<ShaderGraph> = fns
        .iter()
        .map(crate::shader_graph::expand_repeat_cores)
        .collect();
    Ok((graph, fns))
}

/// То же без самопроверки (отладка кодогена: дамп графа с развалившейся
/// регенерацией).
pub fn wgsl_to_free_graph_impl(
    src: &str,
    name: &str,
) -> Result<(ShaderGraph, Vec<ShaderGraph>), FreeImportError> {
    // 1. Раскрытие импортов с картой строк.
    let mut resolved = String::new();
    let mut origins = Vec::new();
    expand_imports_with_lines(src, true, &mut resolved, &mut origins, &mut Vec::new())
        .map_err(|message| FreeImportError::Parse { line: 0, message })?;
    let lm = LineMap { resolved, origins };
    // Спаны стейтментов/выражений включают предшествующий перенос и
    // хвостовые пробелы — строку определяем по первому непробельному
    // символу внутри спана.
    let map_err_line = |span: naga::Span| lm.span_line(span);

    // 2. Парс naga.
    let module = naga::front::wgsl::parse_str(&lm.resolved).map_err(|e| {
        let (line, message) = e
            .labels()
            .next()
            .map(|(span, _)| (lm.span_line(span), e.message().to_string()))
            .unwrap_or((0, e.message().to_string()));
        FreeImportError::Parse { line, message }
    })?;

    // 3. Entry: ровно одна entry-функция ИСХОДНИКА — @fragment (SG20a) или
    //    @compute (SG21d). vs_fullscreen из common.wgsl — vertex, не
    //    считается (проверка по тексту исходника).
    let mut entries: Vec<&naga::EntryPoint> = module
        .entry_points
        .iter()
        .filter(|e| {
            matches!(
                e.stage,
                naga::ShaderStage::Fragment | naga::ShaderStage::Compute
            ) && src.contains(&format!("fn {}", e.name))
        })
        .collect();
    if entries.len() != 1 {
        return Err(FreeImportError::NoFragmentEntry(format!(
            "найдено fragment/compute-entry исходника: {}",
            entries.len()
        )));
    }
    let entry = entries.remove(0);
    let compute = entry.stage == naga::ShaderStage::Compute;
    let mode = if compute {
        FnMode::EntryCompute
    } else {
        FnMode::Entry
    };

    // 4. Сигнатура: фрагмент — один структурный аргумент и один
    //    @location(0)-результат; compute — только builtin-параметры
    //    (@builtin(global_invocation_id) и т.п.), результата нет.
    let mut entry_args: Vec<crate::shader_graph::SgEntryArg> = Vec::new();
    let mut param_ty = String::new();
    let mut result_ty = String::new();
    // П.3d: пины MRT-выхода (@location-поля структурного return), пусто —
    // одиночный выход.
    let mut mrt_pins: Vec<SgFnPin> = Vec::new();
    if compute {
        for a in &entry.function.arguments {
            let Some(name) = &a.name else {
                return Err(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: "builtin-параметр compute-entry без имени".into(),
                });
            };
            let attr = match &a.binding {
                Some(naga::Binding::BuiltIn(naga::BuiltIn::GlobalInvocationId)) => {
                    "@builtin(global_invocation_id)".to_string()
                }
                Some(naga::Binding::BuiltIn(naga::BuiltIn::LocalInvocationId)) => {
                    "@builtin(local_invocation_id)".to_string()
                }
                Some(naga::Binding::BuiltIn(naga::BuiltIn::WorkGroupId)) => {
                    "@builtin(workgroup_id)".to_string()
                }
                Some(naga::Binding::BuiltIn(naga::BuiltIn::NumWorkGroups)) => {
                    "@builtin(num_workgroups)".to_string()
                }
                _ => {
                    return Err(FreeImportError::UnsupportedConstruct {
                        line: 0,
                        text: "параметр compute-entry — не @builtin".into(),
                    })
                }
            };
            entry_args.push(crate::shader_graph::SgEntryArg {
                attr,
                name: name.clone(),
                ty: wgsl_type(&module, a.ty).unwrap_or_default(),
            });
        }
        if entry.function.result.is_some() {
            return Err(FreeImportError::UnsupportedConstruct {
                line: 0,
                text: "compute-entry с возвращаемым значением".into(),
            });
        }
    } else {
        if entry.function.arguments.len() != 1 {
            return Err(FreeImportError::UnsupportedConstruct {
                line: 0,
                text: "entry обязан иметь ровно один аргумент-структуру".into(),
            });
        }
        let arg_ty = entry.function.arguments[0].ty;
        if !matches!(module.types[arg_ty].inner, TypeInner::Struct { .. }) {
            return Err(FreeImportError::UnsupportedConstruct {
                line: 0,
                text: "аргумент entry — не структура".into(),
            });
        }
        let Some(result) = &entry.function.result else {
            return Err(FreeImportError::UnsupportedConstruct {
                line: 0,
                text: "entry без возвращаемого значения".into(),
            });
        };
        // П.3d: результат — либо @location(0)-значение (одна цель), либо
        // структура с полями @location(0..N-1) (MRT — пины FreeOutput).
        match &result.binding {
            Some(naga::Binding::Location { location, .. }) if *location == 0 => {}
            Some(naga::Binding::Location { location, .. }) => {
                return Err(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: format!(
                        "@location({location}): одиночный выход пишется в @location(0); \
                         несколько целей — структурный return с полями @location(0..N-1)"
                    ),
                });
            }
            _ => {
                let TypeInner::Struct { members, .. } = &module.types[result.ty].inner else {
                    return Err(FreeImportError::UnsupportedConstruct {
                        line: 0,
                        text: "результат entry — без @location".into(),
                    });
                };
                for (i, m) in members.iter().enumerate() {
                    let want = i as u32;
                    match &m.binding {
                        Some(naga::Binding::Location { location, .. }) if *location == want => {}
                        Some(naga::Binding::Location { location, .. }) => {
                            return Err(FreeImportError::UnsupportedConstruct {
                                line: 0,
                                text: format!(
                                    "поле №{} результата — @location({location}): \
                                     выходы идут по порядку @location(0..{})",
                                    i + 1,
                                    members.len() - 1
                                ),
                            });
                        }
                        Some(naga::Binding::BuiltIn(_)) => {
                            return Err(FreeImportError::UnsupportedConstruct {
                                line: 0,
                                text: "результат entry: поле @builtin (напр. frag_depth) \
                                       не выражается пинами свободного графа"
                                    .into(),
                            });
                        }
                        None => {
                            return Err(FreeImportError::UnsupportedConstruct {
                                line: 0,
                                text: format!("поле №{} результата — без @location", i + 1),
                            });
                        }
                    }
                    let Some(name) = &m.name else {
                        return Err(FreeImportError::UnsupportedConstruct {
                            line: 0,
                            text: "поле результата без имени".into(),
                        });
                    };
                    let ty = wgsl_type(&module, m.ty).ok_or(FreeImportError::Inconsistent {
                        reason: format!("имя типа поля результата «{name}»"),
                    })?;
                    mrt_pins.push(SgFnPin {
                        name: name.clone(),
                        ty,
                        default: String::new(),
                    });
                }
            }
        }
        param_ty = wgsl_type(&module, arg_ty).ok_or(FreeImportError::Inconsistent {
            reason: "имя типа параметра entry".into(),
        })?;
        result_ty = wgsl_type(&module, result.ty).ok_or(FreeImportError::Inconsistent {
            reason: "имя типа результата entry".into(),
        })?;
    }

    // 5. Пользовательские fn (SG20e): функции, объявленные в СТРОКАХ
    //    исходника (функции common/objects/proxies — движковые, их спаны
    //    вне исходника).
    let mut user_fns: BTreeMap<naga::Handle<naga::Function>, UserFn> = BTreeMap::new();
    for (fh, fdef) in module.functions.iter() {
        let span = module.functions.get_span(fh);
        if !lm.is_user_span(span) {
            continue; // не из исходника (модуль)
        }
        let name = match &fdef.name {
            // Реимпорт экспорта: снимаем префикс эмиссии (sg_fn_sample_shadow
            // → sample_shadow), имена своих fn не задеты.
            Some(n) => n.strip_prefix("sg_fn_").unwrap_or(n).to_string(),
            None => continue,
        };
        let args = fdef
            .arguments
            .iter()
            .enumerate()
            .map(|(ai, a)| {
                let is_ptr = matches!(
                    &module.types[a.ty].inner,
                    TypeInner::Pointer {
                        space: AddressSpace::Function,
                        ..
                    }
                );
                let ty = wgsl_type(&module, a.ty).unwrap_or_default();
                (
                    a.name.clone().unwrap_or_else(|| format!("a{ai}")),
                    ty,
                    is_ptr,
                )
            })
            .collect();
        let ret = fdef.result.as_ref().and_then(|r| wgsl_type(&module, r.ty));
        user_fns.insert(
            fh,
            UserFn {
                handle: fh,
                name,
                args,
                ret,
            },
        );
    }

    // 5-6. Обход тела: var-state + лестницы if/return → цепочки select
    //      (SG20b); вызовы собираются в Emit-prepass (SG20e).
    // Константы исходника (SG22e) — до лоузера: использования именованных
    // дают узлы NamedConst.
    let user_consts = harvest_consts(&lm);
    let user_consts_map: BTreeMap<String, SgConst> = user_consts
        .iter()
        .map(|c| (c.name.clone(), c.clone()))
        .collect();
    let mut lower = FreeLower {
        module: &module,
        func: &entry.function,
        mode,
        user_fns: &user_fns,
        nodes: Vec::new(),
        edges: Vec::new(),
        defaults: BTreeMap::new(),
        next_id: 1,
        memo: BTreeMap::new(),
        state: BTreeMap::new(),
        ptr_state: BTreeMap::new(),
        arg_nodes: BTreeMap::new(),
        call_tys: BTreeMap::new(),
        sfn_ret: None,
        vertex_entry: false,
        entry_mrt: !mrt_pins.is_empty(),
        consts: &user_consts_map,
        const_nodes: BTreeMap::new(),
    };
    // Compute-entry (SG21d): builtin-параметры — готовые WGSL-имена
    // (param в сигнатуре экспорта), лоузер только ссылается.
    if compute {
        // Хэндлы аргументов — выражения FunctionArgument(i) в арене; имена —
        // из сигнатуры (builtin-параметр = готовое WGSL-имя).
        for (eh, expr) in entry.function.expressions.iter() {
            if let Expression::FunctionArgument(i) = expr {
                if let Some(name) = entry
                    .function
                    .arguments
                    .get(*i as usize)
                    .and_then(|a| a.name.clone())
                {
                    lower.memo.insert(eh, Val::Expr(name));
                }
            }
        }
    }
    // Значения var на входе в тело: init-выражения (в порядке арены —
    // WGSL запрещает ссылку на ещё не объявленный var). Без этого var,
    // впервые прочитанный ПОСЛЕ if, не попал бы в base-состояние веток.
    for (lv, local) in entry.function.local_variables.iter() {
        // Без инициализатора — локалы short-circuit-линing'а naga (&&/||):
        // они СНАЧАЛА записываются, потом читаются. Не вставляем в state —
        // чтение до записи даст честную ошибку.
        let Some(init) = local.init else {
            continue;
        };
        let v = lower
            .lower(init)
            .map_err(|u| FreeImportError::UnsupportedConstruct {
                line: map_err_line(u.span),
                text: u.text,
            })?;
        lower.state.insert(lv, v);
    }
    let pends = lower.lower_block(&entry.function.body).map_err(|u| {
        FreeImportError::UnsupportedConstruct {
            line: map_err_line(u.span),
            text: u.text,
        }
    })?;
    // Compute (SG21d): корни кан-эмиссии — сами записи; выхода-ноды нет.
    if !compute {
        if pends.is_empty() {
            return Err(FreeImportError::UnsupportedConstruct {
                line: 0,
                text: "entry без return".into(),
            });
        }
        // П.3d: MRT — ровно один безусловный return-компоуз структуры
        // (контракт как у вершинной стадии SG24f); ветвление return'ами
        // с разными значениями целей не выражается цепочкой select.
        let vals: Vec<Val> = if !mrt_pins.is_empty() {
            if pends.len() != 1 || pends[0].cond.is_some() {
                return Err(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: "MRT-фрагмент: ровно один безусловный return-компоуз структуры".into(),
                });
            }
            let vals = lower
                .sfn_ret
                .take()
                .ok_or(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: "MRT-фрагмент: return — не прямой compose структуры \
                       (var-обход и вложенные структуры не выражаются)"
                        .into(),
                })?;
            if vals.len() != mrt_pins.len() {
                return Err(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: format!(
                        "MRT-фрагмент: compose дал {} значений, у структуры {} полей",
                        vals.len(),
                        mrt_pins.len()
                    ),
                });
            }
            // Вложенный compose структуры оставил в компонентах служебный
            // «__sfn__» — такой return не выражается плоскими пинами.
            if vals
                .iter()
                .any(|v| matches!(v, Val::Expr(s) if s == "__sfn__"))
            {
                return Err(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: "MRT-фрагмент: вложенный compose структуры в return не выражается".into(),
                });
            }
            vals
        } else {
            vec![lower
                .combine_pends(pends)
                .map_err(|u| FreeImportError::UnsupportedConstruct {
                    line: map_err_line(u.span),
                    text: u.text,
                })?]
        };
        let outputs = if !mrt_pins.is_empty() {
            mrt_pins
        } else {
            vec![SgFnPin {
                name: "color".into(),
                ty: result_ty.clone(),
                default: String::new(),
            }]
        };
        lower.push_node(SgNodeKind::FreeOutput { outputs }, &vals);
    } else if pends.iter().any(|p| p.cond.is_none()) {
        return Err(FreeImportError::UnsupportedConstruct {
            line: 0,
            text: "compute-entry вернул значение".into(),
        });
    }

    // 6b. Хвост SG24f: @vertex-функция исходника → регион FreeVertexOutput.
    // Контракт лоузера: ровно один аргумент (атрибуты меша — FreeIn),
    // результат — структура ИЗ ТРЁХ vec3-полей position/normal/tangent
    // (СМЕЩЕНИЯ объектного пространства — пины ноды «Вершина (свободный)»,
    // тот же контракт, что у %SG_VS% mesh.wgsl); return — прямой compose.
    // Полный vs (поле с @builtin(position), builtin-параметры) смещениями
    // не выражается — честный отказ.
    let vs_entry = module
        .entry_points
        .iter()
        .find(|e| e.stage == naga::ShaderStage::Vertex && src.contains(&format!("fn {}", e.name)));
    let mut vertex_nodes: Vec<SgNode> = Vec::new();
    let mut vertex_edges: Vec<SgEdge> = Vec::new();
    if let Some(vs) = vs_entry {
        let vs_err = |text: String| FreeImportError::UnsupportedConstruct { line: 0, text };
        if vs.function.arguments.len() != 1 {
            return Err(vs_err(format!(
                "@vertex {}: ровно один аргумент-структура (builtin-параметры не выражены)",
                vs.name
            )));
        }
        if !matches!(
            module.types[vs.function.arguments[0].ty].inner,
            TypeInner::Struct { .. }
        ) {
            return Err(vs_err(
                "@vertex: аргумент — не структура атрибутов меша".into(),
            ));
        }
        let Some(res) = &vs.function.result else {
            return Err(vs_err("@vertex: нет результата".into()));
        };
        let TypeInner::Struct { members, .. } = &module.types[res.ty].inner else {
            return Err(vs_err(
                "@vertex: результат — не структура смещений position/normal/tangent".into(),
            ));
        };
        if members.len() != 3 {
            return Err(vs_err(format!(
                "@vertex: результат — {} полей, контракт смещений — ровно 3 (position/normal/tangent, vec3f)",
                members.len()
            )));
        }
        const WANT: [&str; 3] = ["position", "normal", "tangent"];
        for (i, m) in members.iter().enumerate() {
            let Some(name) = &m.name else {
                return Err(vs_err("@vertex: поле результата без имени".into()));
            };
            if name.as_str() != WANT[i] {
                return Err(vs_err(format!(
                    "@vertex: поле №{} — «{name}», контракт смещений требует порядок {WANT:?}                      (compose отображается по порядку полей)",
                    i + 1
                )));
            }
            if !matches!(
                &module.types[m.ty].inner,
                TypeInner::Vector {
                    size: naga::VectorSize::Tri,
                    scalar: naga::Scalar {
                        kind: naga::ScalarKind::Float,
                        width: 4,
                    },
                }
            ) {
                return Err(vs_err(format!("@vertex: поле «{name}» — не vec3<f32>")));
            }
        }
        // Тело: свежий лоузер (id продолжаются после фрагмента — общие
        // подвыражения стадий дублируются узлами: пересечение стадий —
        // ошибка кодогена, а не импорта).
        let mut vlower = FreeLower {
            module: &module,
            func: &vs.function,
            mode: FnMode::Entry,
            user_fns: &user_fns,
            nodes: Vec::new(),
            edges: Vec::new(),
            defaults: BTreeMap::new(),
            next_id: lower.next_id,
            memo: BTreeMap::new(),
            state: BTreeMap::new(),
            ptr_state: BTreeMap::new(),
            arg_nodes: BTreeMap::new(),
            call_tys: BTreeMap::new(),
            sfn_ret: None,
            vertex_entry: true,
            entry_mrt: false,
            consts: &user_consts_map,
            const_nodes: BTreeMap::new(),
        };
        for (lv, local) in vs.function.local_variables.iter() {
            let Some(init) = local.init else { continue };
            let v = vlower
                .lower(init)
                .map_err(|u| FreeImportError::UnsupportedConstruct {
                    line: map_err_line(u.span),
                    text: u.text,
                })?;
            vlower.state.insert(lv, v);
        }
        let vpends = vlower.lower_block(&vs.function.body).map_err(|u| {
            FreeImportError::UnsupportedConstruct {
                line: map_err_line(u.span),
                text: u.text,
            }
        })?;
        if vpends.len() != 1 || vpends[0].cond.is_some() {
            return Err(vs_err(
                "@vertex: ровно один безусловный return compose-структурой".into(),
            ));
        }
        vlower
            .combine_pends(vpends)
            .map_err(|u| FreeImportError::UnsupportedConstruct {
                line: map_err_line(u.span),
                text: u.text,
            })?;
        let vals = vlower.sfn_ret.clone().ok_or_else(|| {
            vs_err("@vertex: return — не compose смещений (напр. VsOffsets(a, b, c))".into())
        })?;
        if vals.len() != 3 {
            return Err(vs_err("@vertex: compose не дал три смещения".into()));
        }
        vlower.push_node(SgNodeKind::FreeVertexOutput, &vals);
        vertex_nodes = vlower.nodes;
        vertex_edges = vlower.edges;
    }

    // 7. Ресурсы и импорты.
    let resources = collect_resources(&module, &|off| {
        lm.origins
            .get(
                lm.resolved[..(off as usize).min(lm.resolved.len())]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count(),
            )
            .copied()
            .flatten()
            .is_some()
    })
    .map_err(|text| FreeImportError::UnsupportedConstruct { line: 0, text })?;
    // Конфликты слотов: собственный ресурс и/или два модуля на одном
    // @group/@binding — импорт отклоняется с точной причиной (раньше
    // всплывало на создании пайплайна «binding missing»).
    {
        let mut seen: BTreeMap<(u32, u32), &SgResource> = BTreeMap::new();
        for r in &resources {
            if let Some(prev) = seen.insert((r.group, r.binding), r) {
                let origin = |r: &SgResource| {
                    if r.imported {
                        "#import-модуль"
                    } else {
                        "исходник"
                    }
                };
                return Err(FreeImportError::Inconsistent {
                    reason: format!(
                        "конфликт @group({}) @binding({}): «{}» ({}) против «{}» ({})",
                        r.group,
                        r.binding,
                        prev.name,
                        origin(prev),
                        r.name,
                        origin(r)
                    ),
                });
            }
        }
    }
    let mut imports = Vec::new();
    for line in src.lines() {
        let Some(n) = line.trim_start().strip_prefix("#import ") else {
            continue;
        };
        imports.push(n.trim().trim_matches('"').to_string());
    }

    // Пользовательские структуры (SG21d): дословные блоки исходника —
    // типы собственных ресурсов экспорта (модули #import приносит сам).
    let mut user_structs = harvest_structs(&lm);
    // Переменные рабочих групп (П.3c): module-scope в WGSL — дословные
    // объявления в тот же сырой список (free_source выводит их целиком).
    for (gv, var) in module.global_variables.iter() {
        if var.space != AddressSpace::WorkGroup
            || !lm.is_user_span(module.global_variables.get_span(gv))
        {
            continue;
        }
        let Some(name) = &var.name else { continue };
        let Some(ty) = wgsl_type(&module, var.ty) else {
            return Err(FreeImportError::UnsupportedConstruct {
                line: 0,
                text: format!("var<workgroup> {name}: неименованный тип"),
            });
        };
        user_structs.push(format!("var<workgroup> {name}: {ty};"));
    }

    let mut graph = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Free,
        name: name.to_string(),
        params: Vec::new(),
        consts: user_consts,
        nodes: lower.nodes,
        edges: lower.edges,
        resources,
        entry: entry.name.clone(),
        entry_param_ty: param_ty,
        entry_result_ty: result_ty,
        imports,
        entry_workgroup: if compute {
            entry.workgroup_size
        } else {
            [0; 3]
        },
        entry_args,
        structs: user_structs,
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    graph.nodes.extend(vertex_nodes);
    graph.edges.extend(vertex_edges);
    for (id, d) in lower.defaults {
        if let Some(n) = graph.nodes.iter_mut().find(|n| n.id == id) {
            n.defaults = d;
        }
    }
    shader_graph_layout(&mut graph);
    graph.canonicalize();

    // 9. Тела пользовательских fn → графы .gsf (SG20e).
    let mut fns = Vec::new();
    for ufn in user_fns.values() {
        let g = lower_user_fn(&module, &user_fns, ufn, &lm).map_err(|u| {
            FreeImportError::UnsupportedConstruct {
                line: lm.span_line(u.span),
                text: format!("fn {}: {}", ufn.name, u.text),
            }
        })?;
        fns.push(g);
    }

    let graph = crate::shader_graph::expand_repeat_cores(&graph);
    let fns: Vec<ShaderGraph> = fns
        .iter()
        .map(crate::shader_graph::expand_repeat_cores)
        .collect();
    Ok((graph, fns))
}

/// Константы исходника (SG22e): `const ИМЯ = литерал;` из строк
/// ПОЛЬЗОВАТЕЛЯ (константы #import-модулей в таблицу не попадают — их
/// лоузер инлайнит литералами как раньше). Нераспознанная форма остаётся
/// вне таблицы — старое поведение (фолдинг/ошибка лоузера на использовании).
/// Голый целый литерал (`const N = 4;`) не харвестится: AbstractInt в WGSL
/// конвертируется к типу операнда — фиксация в i32/f32 может сломать
/// валидный исходник.
fn harvest_consts(lm: &LineMap) -> Vec<SgConst> {
    let mut out = Vec::new();
    for (i, line) in lm.resolved.lines().enumerate() {
        if lm.origins.get(i).copied().flatten().is_none() {
            continue;
        }
        let t = line.trim();
        let Some(rest) = t.strip_prefix("const ").and_then(|r| r.strip_suffix(';')) else {
            continue;
        };
        if let Some(sc) = parse_const_decl(rest) {
            out.push(sc);
        }
    }
    out
}

/// `ИМЯ = литерал` / `ИМЯ: ty = литерал` → константа (None — не литерал
/// или тип вне модели значений).
fn parse_const_decl(rest: &str) -> Option<SgConst> {
    let (head, rhs) = rest.split_once('=')?;
    let (name, annot) = match head.split_once(':') {
        Some((n, ty)) => (n.trim(), Some(ty.trim())),
        None => (head.trim(), None),
    };
    let ident_ok = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !ident_ok {
        return None;
    }
    let rhs = rhs.trim();
    // Векторные конструкторы: только краткие формы vecNf(…); компоненты —
    // float-литералы (целые строки парсятся как f32,AbstractFloat-семантика
    // сохраняется типом конструктора).
    for (prefix, mk) in [("vec2f", 2usize), ("vec3f", 3), ("vec4f", 4)] {
        let Some(inner) = rhs
            .strip_prefix(prefix)
            .and_then(|r| r.strip_prefix('('))
            .and_then(|r| r.strip_suffix(')'))
        else {
            continue;
        };
        let mut comps = Vec::with_capacity(mk);
        for c in inner.split(',') {
            match c.trim().parse::<f32>() {
                Ok(v) if v.is_finite() => comps.push(v),
                _ => return None,
            }
        }
        if comps.len() != mk {
            return None;
        }
        let value = match mk {
            2 => SgParamValue::Vec2([comps[0], comps[1]]),
            3 => SgParamValue::Vec3([comps[0], comps[1], comps[2]]),
            _ => SgParamValue::Color([comps[0], comps[1], comps[2], comps[3]]),
        };
        return Some(SgConst {
            name: name.into(),
            ty: value.ty(),
            value,
        });
    }
    if rhs == "true" || rhs == "false" {
        return Some(SgConst {
            name: name.into(),
            ty: crate::shader_graph::SgParamType::Bool,
            value: SgParamValue::Bool(rhs == "true"),
        });
    }
    match annot {
        Some("f32") => {
            let v = rhs.parse::<f32>().ok().filter(|v| v.is_finite())?;
            Some(SgConst {
                name: name.into(),
                ty: crate::shader_graph::SgParamType::Scalar,
                value: SgParamValue::Scalar(v),
            })
        }
        Some("i32") => {
            let v = rhs.strip_suffix('i').unwrap_or(rhs).parse::<i32>().ok()?;
            Some(SgConst {
                name: name.into(),
                ty: crate::shader_graph::SgParamType::Int,
                value: SgParamValue::Int(SgInt(v)),
            })
        }
        // vec-аннотации уже покрыты конструкторным путём выше; прочие типы
        // (u32/f16/array/…) — вне модели значений.
        Some(_) => None,
        // Без аннотации: float-литерал (с точкой/экспонентой) → скаляр;
        // целый с суффиксом i — целое; голый целый — мимо (см. док
        // harvest_consts: AbstractInt конвертируется к типу операнда).
        None => {
            if let Ok(v) = rhs.parse::<f32>() {
                if v.is_finite() && rhs.contains(['.', 'e']) {
                    return Some(SgConst {
                        name: name.into(),
                        ty: crate::shader_graph::SgParamType::Scalar,
                        value: SgParamValue::Scalar(v),
                    });
                }
                return None;
            }
            if let Some(v) = rhs.strip_suffix('i') {
                let v = v.parse::<i32>().ok()?;
                return Some(SgConst {
                    name: name.into(),
                    ty: crate::shader_graph::SgParamType::Int,
                    value: SgParamValue::Int(SgInt(v)),
                });
            }
            None
        }
    }
}

/// Блоки `struct Имя { … };` из строк ИСХОДНИКА (SG21d) — дословно, для
/// экспорта типов собственных ресурсов; структуры #import-модулей не
/// дублируются (их приносит сам импорт).
fn harvest_structs(lm: &LineMap) -> Vec<String> {
    let lines: Vec<&str> = lm.resolved.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let user = lm.origins.get(i).copied().flatten().is_some();
        // SgFnOut_* — структуры кодогена fn (SG20e): переэммитит fn-эмиссия,
        // харвест их не переносит (иначе задвоение на реимпорте).
        let is_fn_out = lines[i]
            .trim_start()
            .strip_prefix("struct ")
            .and_then(|r| r.split_whitespace().next())
            .is_some_and(|n| n.starts_with("SgFnOut_"));
        if user && !is_fn_out && lines[i].trim_start().starts_with("struct ") {
            // Блок — до балансировки скобок (WGSL-структура НЕ заканчивается
            // «;»: `struct S { … }`).
            let start = i;
            let mut depth = 0i32;
            loop {
                depth += lines[i].matches('{').count() as i32;
                depth -= lines[i].matches('}').count() as i32;
                if depth <= 0 || i + 1 >= lines.len() {
                    break;
                }
                i += 1;
            }
            if depth <= 0 {
                out.push(lines[start..=i].join("\n"));
            }
        }
        i += 1;
    }
    out
}

/// Путь из сегментов flatten_access: «[HOLE]» → «[{k}]», члены через точку.
pub(crate) fn path_from_segments(segs: &[String]) -> String {
    let mut path = String::new();
    let mut hole = 0usize;
    for (i, seg) in segs.iter().enumerate() {
        if seg == "[HOLE]" {
            path.push_str(&format!("[{{{hole}}}]"));
            hole += 1;
        } else if seg.starts_with('.') || seg.starts_with('[') && !seg.starts_with("[HOLE]") {
            path.push_str(seg);
        } else {
            // корень; после дырки имя поля — через точку не нужно
            // (поле уже в следующем сегменте «.name»)
            if i > 0 && !path.is_empty() {
                path.push('.');
            }
            path.push_str(seg);
        }
    }
    path
}

/// Пины возврата пользовательской fn по сигнатуре: возврат-структура
/// SgFnOut_* (реимпорт экспорта, SG20e) разворачивается в поля, прочий
/// возврат — одиночный пин out.
pub(crate) fn fn_ret_pins(
    module: &naga::Module,
    ret_wgsl: Option<&str>,
    result: Option<&naga::FunctionResult>,
) -> Result<Vec<SgFnPin>, String> {
    let Some(ret_wgsl) = ret_wgsl else {
        return Ok(Vec::new());
    };
    if !ret_wgsl.starts_with("SgFnOut_") {
        return Ok(vec![SgFnPin {
            name: "out".into(),
            ty: ret_wgsl.to_string(),
            default: String::new(),
        }]);
    }
    let Some(res) = result else {
        return Err("fn без результата".into());
    };
    let TypeInner::Struct { members, .. } = &module.types[res.ty].inner else {
        return Err("SgFnOut — не структура".into());
    };
    Ok(members
        .iter()
        .map(|m| SgFnPin {
            name: m.name.clone().unwrap_or_else(|| "pin".into()),
            ty: wgsl_type(module, m.ty).unwrap_or_default(),
            default: String::new(),
        })
        .collect())
}

/// Тело пользовательской fn → граф .gsf (SG20e): value-аргументы —
/// FunctionInput, ptr-параметры — дополнительные выходные пины.
fn lower_user_fn<'a>(
    module: &'a Module,
    user_fns: &'a BTreeMap<naga::Handle<naga::Function>, UserFn>,
    ufn: &UserFn,
    _lm: &LineMap,
) -> Result<ShaderGraph, Unsupported> {
    let fdef = &module.functions[ufn.handle];
    let mut lower = FreeLower {
        module,
        func: fdef,
        mode: FnMode::Function,
        user_fns,
        vertex_entry: false,
        nodes: Vec::new(),
        edges: Vec::new(),
        defaults: BTreeMap::new(),
        next_id: 1,
        memo: BTreeMap::new(),
        state: BTreeMap::new(),
        ptr_state: BTreeMap::new(),
        arg_nodes: BTreeMap::new(),
        call_tys: BTreeMap::new(),
        sfn_ret: None,
        entry_mrt: false,
        // У fn-графов таблицы констант нет: использования фолдятся.
        consts: &BTreeMap::new(),
        const_nodes: BTreeMap::new(),
    };
    // var-инициализация.
    for (lv, local) in fdef.local_variables.iter() {
        let Some(init) = local.init else {
            return Err(lower.err(
                naga::Span::UNDEFINED,
                format!(
                    "var {:?} без инициализатора",
                    local.name.as_deref().unwrap_or("?")
                ),
            ));
        };
        let v = lower.lower(init)?;
        lower.state.insert(lv, v);
    }
    // Все FunctionInput — ЗАРАНЕЕ в порядке сигнатуры (ids 1..=N): ленивое
    // создание по первому использованию дало бы порядок тела, а пины вызова
    // идут в порядке исходника.
    for i in 0..fdef.arguments.len() as u32 {
        // ptr-параметры — выходные пины, не входы.
        let is_ptr = matches!(
            &module.types[fdef.arguments[i as usize].ty].inner,
            TypeInner::Pointer { .. }
        );
        if !is_ptr {
            lower.arg_input(i, naga::Span::UNDEFINED)?;
        }
    }
    let pends = lower.lower_block(&fdef.body)?;
    if pends.is_empty() {
        return Err(lower.err(naga::Span::UNDEFINED, "fn без return"));
    }
    let ret_val = lower.combine_pends(pends)?;
    // Пины выхода: [out] + ptr по порядку параметров. Реимпорт экспорта
    // (SG20e): возврат — структура SgFnOut_* → пины = её поля.
    let mut pins = fn_ret_pins(module, ufn.ret.as_deref(), fdef.result.as_ref())
        .map_err(|reason| lower.err(naga::Span::UNDEFINED, reason))?;
    for (ai, (name, _, is_ptr)) in ufn.args.iter().enumerate() {
        if !*is_ptr {
            continue;
        }
        let pointee = fdef
            .arguments
            .get(ai)
            .and_then(|a| match &module.types[a.ty].inner {
                TypeInner::Pointer { base, .. } => wgsl_type(module, *base),
                _ => None,
            })
            .unwrap_or_default();
        pins.push(SgFnPin {
            name: name.clone(),
            ty: pointee,
            default: String::new(),
        });
    }
    let out_args: Vec<Val> = if let Some(sfn) = lower.sfn_ret.take() {
        // Реимпорт экспорта: возврат-структура несёт все пины.
        sfn
    } else {
        std::iter::once(ret_val)
            .chain((0..ufn.args.len()).filter_map(|ai| {
                ufn.args.get(ai).and_then(|(_, _, is_ptr)| {
                    is_ptr
                        .then_some(ai as u32)
                        .and_then(|i| lower.ptr_state.get(&i).cloned())
                })
            }))
            .collect()
    };
    lower.push_node(SgNodeKind::FunctionOutput { outputs: pins }, &out_args);
    let mut graph = ShaderGraph {
        version: crate::shader_graph::SG_VERSION,
        kind: crate::shader_graph::SgKind::Function,
        name: ufn.name.clone(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: lower.nodes,
        edges: lower.edges,
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    for (id, d) in lower.defaults {
        if let Some(n) = graph.nodes.iter_mut().find(|n| n.id == id) {
            n.defaults = d;
        }
    }
    shader_graph_layout(&mut graph);
    graph.canonicalize();
    Ok(graph)
}
