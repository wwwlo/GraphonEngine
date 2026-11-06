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
