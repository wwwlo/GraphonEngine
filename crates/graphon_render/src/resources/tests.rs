//! Тесты resources (этап R2: механический вынос из resources.rs без изменения логики).
use super::*;

/// Раскладка shadow_cull-буфера: (объём, слот) уникальны и в границах
/// буфера при любом total_slots — регрессия Sponza (104 слота > 40
/// объёмов: шаг MAX_SHADOW_VOLUMES накладывал слоты соседних каскадов).
#[test]
fn shadow_cull_layout_slots_are_unique() {
    let mesh_count = 3u64;
    let total_slots = 104u64; // Sponza: 103 секции + whole
    let size_words = shadow_cull_buffer_size(mesh_count) / 4;
    let mut seen = std::collections::HashSet::new();
    for v in 0..4u64 {
        for slot in 0..total_slots {
            let args = shadow_args_slot(v, slot, mesh_count, total_slots);
            let list = shadow_list_slot(v, slot, mesh_count, total_slots);
            // Аргументы в пределах args-региона (до базы списков).
            assert!(args + CULL_ARGS_STRIDE <= shadow_list_base(mesh_count, total_slots));
            // Списки в границах буфера и 256Б-выровнены (динамические offset'ы).
            assert!(list + SHADOW_LIST_CAP <= size_words);
            assert_eq!(list * 4 % 256, 0, "выравнивание списка");
            // Уникальность: аргументы не пересекаются со списками и между парами.
            assert!(seen.insert(("args", args)), "дубль args v{v} slot{slot}");
            assert!(seen.insert(("list", list)), "дубль list v{v} slot{slot}");
        }
    }
}

#[cfg(test)]
mod sg_user_texture_tests {
    use super::*;
    use crate::shader_graph::SgResourceClass;

    fn user_tex(name: &str, texture: &str) -> crate::shader_graph::SgResource {
        crate::shader_graph::SgResource {
            name: name.into(),
            class: SgResourceClass::SampledTexture,
            ty: "texture_2d<f32>".into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: Vec::new(),
            texture: texture.into(),
            imported: false,
        }
    }

    /// Сбор назначений: только у SampledTexture с непустым `texture`,
    /// без дублей, из light и compute-стека вместе.
    #[test]
    fn user_texture_names_collect_unique() {
        let mut light = crate::shader_graph::ShaderGraph::new_surface("light");
        light.resources = vec![
            user_tex("noise", "assets/tex/noise.png"),
            user_tex("mask", "assets/tex/mask.png"),
            // Дубль назначения — второй раз не собирается.
            user_tex("noise2", "assets/tex/noise.png"),
            // Пустое назначение и движковый ресурс не собираются.
            user_tex("stub", ""),
        ];
        let mut compute = crate::shader_graph::ShaderGraph::new_surface("compute");
        compute.resources = vec![user_tex("mask", "assets/tex/mask.png")];
        let graphs = [&light, &compute];
        assert_eq!(
            FrameResources::user_texture_names(&graphs),
            vec![
                "assets/tex/noise.png".to_string(),
                "assets/tex/mask.png".to_string(),
            ]
        );
        assert!(FrameResources::user_texture_names(&[]).is_empty());
    }
}

/// Теневой SG-шаблон (sg_shadow.wgsl): каждый объявленный биндинг есть в
/// соответствующем лейауте (обратное не требуется — пресеты сэмплеров
/// декларирует кодоген). Ловит рассинхрон нумерации после правок лейаута.
#[test]
fn sg_shadow_template_bindings_match_layouts() {
    let src = crate::shader_graph::SG_SHADOW_WGSL;
    // Парсинг без regex-зависимости: строки вида `@group(g) @binding(b)`.
    let mut declared: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
    for line in src.lines() {
        let Some(gpos) = line.find("@group(") else { continue };
        let Some(bpos) = line.find("@binding(") else { continue };
        let g: u32 = line[gpos + 7..]
            .split(')')
            .next()
            .unwrap()
            .parse()
            .expect("номер группы");
        let b: u32 = line[bpos + 9..]
            .split(')')
            .next()
            .unwrap()
            .parse()
            .expect("номер биндинга");
        declared.insert((g, b));
    }
    let g0: std::collections::HashSet<u32> =
        super::bgl_specs::bgl_shadow_sg_vp_entries().iter().map(|e| e.binding).collect();
    let g1: std::collections::HashSet<u32> =
        super::bgl_specs::bgl_shadow_sg_geom_entries().iter().map(|e| e.binding).collect();
    for (group, binding) in &declared {
        let layout = match group {
            0 => &g0,
            1 => &g1,
            g => panic!("sg_shadow.wgsl объявляет неизвестную группу {g}"),
        };
        assert!(
            layout.contains(binding),
            "sg_shadow.wgsl: g{group} b{binding} нет в лейауте",
        );
    }
    // Обязательный минимум, без которого шаблон мёртв. g0b0 (frame) и
    // g0b5 (post) шаблон не объявляет — их даёт common.wgsl.
    for b in [1, 4, 6, 7] {
        assert!(declared.contains(&(0, b)), "sg_shadow.wgsl не объявляет g0b{b}");
    }
    // g1b3 (sg_params) чистый шаблон не объявляет — декларацию добавляет
    // кодоген; g1b0/b1/b2 — база geometry_sg.
    for b in [0, 1, 2] {
        assert!(declared.contains(&(1, b)), "sg_shadow.wgsl не объявляет g1b{b}");
    }
}

/// Регион теневых граф-списков: слоты лежат в буфере за граф-регионом,
/// 256Б-выровнены (динамические offset'ы биндинга cull) и не пересекаются
/// с граф-слотами; страницы параметров теней — за compute-стеком.
#[test]
fn shadow_graph_region_layout() {
    let mesh_count = 7u64;
    let base = cull_shadow_graph_words_base(mesh_count);
    let size_words = cull_buffer_size(mesh_count) / 4;
    for slot in 0..MAX_SHADOW_GRAPH_DRAWS as u64 {
        let off = cull_shadow_graph_slot_bytes(mesh_count, slot as usize) as u64 / 4;
        assert!(off >= base, "теневой слот {slot} до базы региона");
        assert!(
            off + GRAPH_SLOT_ENTRIES <= size_words,
            "теневой слот {slot} за границей буфера"
        );
        assert_eq!(off * 4 % 256, 0, "выравнивание слота {slot}");
    }
    // Граф-регион не залезает в теневой.
    assert!(
        cull_graph_words_base(mesh_count) + MAX_GRAPH_DRAWS as u64 * GRAPH_SLOT_ENTRIES <= base,
        "граф-слоты пересекают теневой регион"
    );
    assert_eq!(
        SG_SHADOW_PARAM_BASE + MAX_SHADOW_GRAPH_DRAWS,
        SG_PARAMS_PAGES,
        "страницы теней должны умещаться в буфере параметров"
    );
}

/// Страж от случайного удаления отсечения SG из теневого траверса: без
/// него SG-инстансы рисовались бы И indirect-списками, И CPU-бакетами.
/// Флаг — params5.w (строго SG), НЕ params2.z: тот взводится и у
/// секционированных не-SG (41c), которые в тенях кастуют списками — отсев
/// по params2.z лишал бы их теней (бакеты собирает только is_sg).
#[test]
fn cs_shadow_cull_excludes_sg_instances() {
    let src = include_str!("../../../../shaders/shadow_cull.wgsl");
    assert!(
        src.contains("inst.params5.w > 0.5"),
        "cs_shadow_cull должен отсекать SG-инстансы (params5.w) от двойного дро"
    );
    assert!(
        !src.contains("inst.params2.z > 0.5"),
        "отсев по params2.z лишает теней секционированные не-SG меши (41c)"
    );
}

/// Э3: альфа среза в обоих теневых фрагментах сэмплится НЕЯВНЫМ LOD (мип
/// по футпринту UV, McGuire/Green) — страж против регресса к фиксированному
/// LOD 0 (пиксельная пыль дальней листвы в тенях).
#[test]
fn shadow_alpha_sampling_is_mipmapped() {
    for (path, src) in [
        ("shadow.wgsl", include_str!("../../../../shaders/shadow.wgsl")),
        ("sg_shadow.wgsl", crate::shader_graph::SG_SHADOW_WGSL),
    ] {
        assert!(
            src.contains("textureSample(material_tex, material_sampler, in.uv"),
            "{path}: альфа среза должна сэмплиться неявным LOD (Э3)"
        );
        assert!(
            !src.contains("textureSampleLevel(material_tex, material_sampler, in.uv, layer, 0.0)"),
            "{path}: регресс к фиксированному LOD 0 у альфы среза"
        );
    }
}
