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

/// Э1 (v2 forward_lit): силуэт тени hashed-материала обязан совпадать с
/// силуэтом вида — оба теневых фрагмента при params6.y > 0.5 режут альфу
/// той же функцией hashed_alpha_keep от мировой позиции (main-view —
/// mesh.wgsl (deferred) и mesh_forward.wgsl/mesh_forward_fill.wgsl
/// (forward)). Иначе силуэты расходятся (тень «не совпадает» с вырезанным
/// контуром листвы).
#[test]
fn shadow_alpha_cut_matches_view_hashed() {
    for (path, src) in [
        ("shadow.wgsl", include_str!("../../../../shaders/shadow.wgsl")),
        ("sg_shadow.wgsl", crate::shader_graph::SG_SHADOW_WGSL),
    ] {
        assert!(
            src.contains("hashed_alpha_keep("),
            "{path}: hashed-режим обязан резать альфу hashed_alpha_keep (паритет с main-view)"
        );
        assert!(
            src.contains("params6.y > 0.5"),
            "{path}: гейт hashed-режима среза по params6.y (alpha_mode)"
        );
    }
}

/// Deferred-путь (mesh.wgsl): hashed-режим альфа-среза действует и в GBuffer
/// (режим материала живёт на обоих рендер-путях — раньше deferred резал
/// только жёстким порогом, силуэт вида расходился с уже hashed-тенями).
/// Дисциплина dpdx/TBN: срез сидит ПОСЛЕ %SG_END% (все производные выше).
#[test]
fn mesh_gbuffer_alpha_cut_is_hashed() {
    let src = crate::shader_graph::MESH_WGSL;
    assert!(
        src.contains("hashed_alpha_keep("),
        "mesh.wgsl: deferred-фрагмент обязан резать альфу hashed_alpha_keep (паритет с forward/тенями)"
    );
    assert!(
        src.contains("params6.y > 0.5"),
        "mesh.wgsl: гейт hashed-режима среза по params6.y (alpha_mode)"
    );
    let cut = src.find("hashed_alpha_keep(").expect("срез есть");
    let end = src.find("%SG_END%").expect("маркер эпилога есть");
    assert!(
        cut > end,
        "mesh.wgsl: срез альфы обязан идти после %SG_END% (dpdx/TBN эпилога — до discard, uniform control flow)"
    );
}

/// Vertex paint (П4) в теневом срезе альфы: fs_shadow мультиплицирует
/// альфу в in.color.a — паритет main-view (mesh.wgsl: alpha = tex.a *
/// in.color.a). Регресс-ловушка: shortcut «только текстурная альфа»
/// расходил силуэты тени и вида у вершинно-закрашенной листвы.
#[test]
fn shadow_alpha_cut_uses_vertex_paint() {
    let src = include_str!("../../../../shaders/shadow.wgsl");
    assert!(
        src.contains("* in.color.a"),
        "shadow.wgsl: альфа среза обязана мультиплицироваться в vertex paint (паритет main-view)"
    );
    assert!(
        src.contains("@location(6) color: vec4f"),
        "shadow.wgsl: теневой VS обязан провозить color (vertex paint, loc6 общего vertex_layout)"
    );
}

/// Ядро hashed alpha (alpha_hash.wgsl) — scaled two-octave вариант статьи:
/// пороги на двух соседних октавных масштабах сетки (exp2(floor/ceil(log2)))
/// + параболический CDF для равномерности. Регресс-ловушки: базовый вариант
/// (фиксированная сетка 1/32 м + mip-компенсация альфы ×4^mip) и mip-сеед.
#[test]
fn hashed_alpha_core_is_scaled() {
    let src = include_str!("../../../../shaders/alpha_hash.wgsl");
    assert!(
        src.contains("exp2(floor(log_scale))") && src.contains("exp2(ceil(log_scale))"),
        "alpha_hash.wgsl: scaled-вариант — пороги на двух октавных масштабах сетки"
    );
    assert!(
        src.contains("para") && src.contains("cases"),
        "alpha_hash.wgsl: CDF (параболические ветки) обязателен — лерп двух порогов без него неравномерен"
    );
    assert!(
        !src.contains("exp2(2.0 * mip)"),
        "alpha_hash.wgsl: регресс к mip-компенсации альфы (базовый вариант)"
    );
    assert!(
        !src.contains("u32(mip * 8.0"),
        "alpha_hash.wgsl: mip-сеед ушёл (декорреляцию уровней даёт октавный масштаб сетки)"
    );
}

/// Ввод pcg3d-хэша — bitcast бит float'а, а не конверсия u32(): координаты
/// мировой сетки отрицательны в половине мира, а u32(negative float) по
/// спецификации WGSL indeterminate (DX12: saturate → 0) — хэш схлопывался
/// в константу по регионам/полосам мира (фиксированный порог: листва
/// целиком исчезала либо резалась сплошной; вид и тени глохли синхронно,
/// поэтому паритетные стражи этого не ловили). Баг 11-12.
#[test]
fn hashed_alpha_hash_input_is_bitcast() {
    let src = include_str!("../../../../shaders/alpha_hash.wgsl");
    assert!(
        src.contains("bitcast<u32>(p.x)") && src.contains("bitcast<u32>(p.z)"),
        "alpha_hash.wgsl: ввод хэша обязан быть bitcast<u32> (u32(negative float) indeterminate — DX12 даёт 0)"
    );
    assert!(
        !src.contains("u32(p."),
        "alpha_hash.wgsl: конверсия u32(p.xyz) от мировых координат — регресс к схлопыванию хэша"
    );
}

/// Э2 (v2 forward_lit): masked-заливка forward-региона пишет gbuffer1
/// (oct-нормаль view + roughness) — иначе GTAO/normal-offset марша теней/
/// TAA-валидация читают на forward-пикселях ФОНОВУЮ нормаль (глубина верная
/// с v1). gbuffer0/2 остаются фоновыми (перекрываются forward_lit), velocity
/// и mask — с v1.
#[test]
fn forward_fill_writes_gbuffer1_normals() {
    let src = crate::shader_graph::MESH_FORWARD_FILL_WGSL;
    assert!(
        src.contains("@location(2) gbuffer1"),
        "fs_forward_fill обязан выводить gbuffer1 (нормаль листвы для экранных эффектов)"
    );
    assert!(
        src.contains("oct_encode(normalize(n_view))"),
        "gbuffer1: oct-нормаль view, бит-в-бит формат mesh.wgsl fs_gbuffer"
    );
    assert!(
        src.contains("hash12(in.pos.xy)"),
        "gbuffer1: дизер ±½ LSB до квантования (спекулярные ступеньки, паритет fs_gbuffer)"
    );
    // Таргет-стейт: gbuffer1 (индекс 2) writable, gbuffer0/2 (1/3) пустые.
    let targets = super::gbuffer_fill_target_states_normals();
    assert!(
        targets[2].as_ref().unwrap().write_mask == ColorWrites::ALL,
        "gbuffer1 fill-таргет обязан быть writable"
    );
    for i in [0usize, 1, 3] {
        assert!(
            targets[i].as_ref().unwrap().write_mask == ColorWrites::empty(),
            "gbuffer target {i}: fill не должен писать (фон перекрывается forward_lit)"
        );
    }
}

/// Э3 (v2 forward_lit): диагностика «forward mask» — маркер forward-пикселей
/// (бит 31 mask) ставит masked-заливка forward-региона, композит подсвечивает
/// по чекбоксу ленты «Вид» (frame.sky.z). Бит вне id (биты 1..30) — TAA
/// (>> 1u) не ломается.
#[test]
fn forward_mask_debug_bit_plumbed() {
    let common = include_str!("../../../../shaders/common.wgsl");
    assert!(
        common.contains("const MASK_BIT_FORWARD"),
        "константа бита маркера — в common.wgsl"
    );
    let fill = crate::shader_graph::MESH_FORWARD_FILL_WGSL;
    assert!(
        fill.contains("MASK_BIT_FORWARD"),
        "заливка forward-региона обязана ставить бит маркера в mask"
    );
    let comp = include_str!("../../../../shaders/composite.wgsl");
    assert!(
        comp.contains("MASK_BIT_FORWARD"),
        "композит обязан читать бит маркера"
    );
    assert!(
        comp.contains("frame.sky.z"),
        "композит: гейт подсветки по чекбоксу (frame.sky.z)"
    );
}
