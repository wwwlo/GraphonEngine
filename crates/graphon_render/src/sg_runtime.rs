//! SG21a: рантайм свободных графов — BGL из ресурсной таблицы.
//!
//! Чистые записи [`bgl_entries`] (без Device, в духе bgl_specs) — единственный
//! источник формы лейаутов; [`SgBglCache`] строит и кэширует готовые
//! `BindGroupLayout` по хэшу таблицы: правка ресурсов графа = новый лейаут,
//! повторный запрос того же графа хэш не пересоздаёт.

use std::collections::{BTreeMap, HashMap};

use wgpu::{
    BindGroupLayout, BindGroupLayoutEntry, BindingType, BufferBindingType, BufferSize, Device,
    SamplerBindingType, ShaderStages, TextureSampleType, TextureViewDimension,
};

use crate::hash::fnv1a;
use crate::shader_graph::{SgResource, SgResourceClass};

/// Записи BGL по группам: `@group` → входы по возрастанию binding.
pub fn bgl_entries(
    resources: &[SgResource],
    stages: ShaderStages,
) -> BTreeMap<u32, Vec<BindGroupLayoutEntry>> {
    let mut groups: BTreeMap<u32, Vec<BindGroupLayoutEntry>> = BTreeMap::new();
    for r in resources {
        groups.entry(r.group).or_default().push(entry_of(r, stages));
    }
    for entries in groups.values_mut() {
        entries.sort_by_key(|e| e.binding);
    }
    groups
}

/// Готовые лейауты всех групп таблицы (каждая — с собственным кэш-ключом).
pub struct SgBglCache {
    map: HashMap<u64, BindGroupLayout>,
}

impl SgBglCache {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    /// Число закэшированных лейаутов (для смоков/диагностики).
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Ключ кэша: видимость + канонический текст таблицы (группа, биндинг,
    /// класс, тип, размер). Кэш живёт в рамках Device-сессии рендерера —
    /// устойчивость между версиями wgpu не требуется.
    pub fn key(resources: &[SgResource], stages: ShaderStages) -> u64 {
        let mut text = format!("{stages:?}\n");
        for r in resources {
            text.push_str(&format!(
                "{}|{}|{:?}|{}|{}\n",
                r.group, r.binding, r.class, r.ty, r.min_size
            ));
        }
        fnv1a(text.as_bytes())
    }

    /// Лейауты групп с кэшем: группа строится при первом запросе.
    pub fn bgl_map(
        &mut self,
        device: &Device,
        resources: &[SgResource],
        stages: ShaderStages,
    ) -> BTreeMap<u32, BindGroupLayout> {
        bgl_entries(resources, stages)
            .into_iter()
            .map(|(group, entries)| {
                let key = Self::key(
                    &resources
                        .iter()
                        .filter(|r| r.group == group)
                        .cloned()
                        .collect::<Vec<_>>(),
                    stages,
                );
                let bgl = self.map.entry(key).or_insert_with(|| {
                    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: Some(&format!("sg free graph group {group}")),
                        entries: &entries,
                    })
                });
                (group, bgl.clone())
            })
            .collect()
    }
}

impl Default for SgBglCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Запись одного ресурса.
fn entry_of(r: &SgResource, stages: ShaderStages) -> BindGroupLayoutEntry {
    let ty = match r.class {
        SgResourceClass::Uniform => BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: buffer_size(r.min_size),
        },
        SgResourceClass::StorageRead => BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: buffer_size(r.min_size),
        },
        SgResourceClass::StorageRw => BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: false },
            has_dynamic_offset: false,
            min_binding_size: buffer_size(r.min_size),
        },
        SgResourceClass::SampledTexture => BindingType::Texture {
            sample_type: texture_sample_ty(&r.ty),
            view_dimension: view_dimension(&r.ty),
            multisampled: r.ty.contains("multisampled"),
        },
        SgResourceClass::DepthTexture => BindingType::Texture {
            sample_type: TextureSampleType::Depth,
            view_dimension: view_dimension(&r.ty),
            multisampled: r.ty.contains("multisampled"),
        },
        SgResourceClass::Sampler => BindingType::Sampler(SamplerBindingType::Filtering),
        SgResourceClass::ComparisonSampler => {
            BindingType::Sampler(SamplerBindingType::Comparison)
        }
    };
    BindGroupLayoutEntry {
        binding: r.binding,
        visibility: stages,
        ty,
        count: None,
    }
}

/// Размер буферного биндинга: 0 (старый ассет без поля) → минимально
/// допустимый; несовпадение с требованием шейдера поймает создание
/// пайплайна громкой ошибкой.
fn buffer_size(min_size: u64) -> Option<BufferSize> {
    BufferSize::new(min_size.max(4))
}

/// Тип сэмплирования из WGSL-имени текстуры («texture_2d<f32>» →
/// f32-filterable, «texture_2d<u32>» → Uint). Неизвестный скаляр —
/// Float/filterable.
fn texture_sample_ty(ty: &str) -> TextureSampleType {
    let scalar = ty.rsplit('<').next().unwrap_or(ty).trim_end_matches('>');
    match scalar {
        "u32" => TextureSampleType::Uint,
        "i32" => TextureSampleType::Sint,
        _ => TextureSampleType::Float { filterable: true },
    }
}

/// Размерность view из WGSL-имени (texture_2d / texture_2d_array /
/// texture_cube[f]).
fn view_dimension(ty: &str) -> TextureViewDimension {
    if ty.contains("cube_array") {
        TextureViewDimension::CubeArray
    } else if ty.contains("cube") {
        TextureViewDimension::Cube
    } else if ty.contains("_array") {
        TextureViewDimension::D2Array
    } else {
        TextureViewDimension::D2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn res(name: &str, class: SgResourceClass, ty: &str, group: u32, binding: u32, min: u64) -> SgResource {
        SgResource {
            name: name.into(),
            class,
            ty: ty.into(),
            group,
            binding,
            min_size: min,
        }
    }

    #[test]
    fn entries_group_and_sort_by_binding() {
        let table = vec![
            res("b", SgResourceClass::SampledTexture, "texture_2d<f32>", 1, 2, 0),
            res("a", SgResourceClass::Uniform, "array<PointLight, 32>", 0, 1, 2048),
            res("c", SgResourceClass::Sampler, "sampler", 1, 0, 0),
        ];
        let map = bgl_entries(&table, ShaderStages::FRAGMENT);
        assert_eq!(map.len(), 2);
        let g0 = &map[&0];
        assert_eq!(g0.len(), 1);
        assert_eq!(
            g0[0].ty,
            BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(2048),
            }
        );
        // Порядок биндингов внутри группы — по возрастанию.
        let g1 = &map[&1];
        assert_eq!([g1[0].binding, g1[1].binding], [0, 2]);
        assert_eq!(g1[0].ty, BindingType::Sampler(SamplerBindingType::Filtering));
        assert_eq!(
            g1[1].ty,
            BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            }
        );
    }

    #[test]
    fn storage_read_maps_read_only_with_element_size() {
        let table = vec![res(
            "clusters",
            SgResourceClass::StorageRead,
            "array<u32>",
            0,
            2,
            4,
        )];
        let map = bgl_entries(&table, ShaderStages::FRAGMENT);
        assert_eq!(
            map[&0][0].ty,
            BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(4),
            }
        );
    }

    #[test]
    fn zero_min_size_clamps_to_minimum() {
        let table = vec![res("u", SgResourceClass::Uniform, "Frame", 0, 0, 0)];
        let map = bgl_entries(&table, ShaderStages::FRAGMENT);
        assert_eq!(
            map[&0][0].ty,
            BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(4),
            }
        );
    }

    #[test]
    fn texture_name_parsing() {
        assert_eq!(
            texture_sample_ty("texture_2d<u32>"),
            TextureSampleType::Uint
        );
        assert_eq!(
            view_dimension("texture_2d_array<f32>"),
            TextureViewDimension::D2Array
        );
        assert_eq!(
            view_dimension("texture_depth_cube"),
            TextureViewDimension::Cube
        );
        assert_eq!(
            view_dimension("texture_2d<f32>"),
            TextureViewDimension::D2
        );
    }

    #[test]
    fn cache_key_reflects_table_changes() {
        let base = vec![
            res("u", SgResourceClass::Uniform, "Frame", 0, 0, 1024),
            res("t", SgResourceClass::SampledTexture, "texture_2d<f32>", 1, 0, 0),
        ];
        let k = SgBglCache::key(&base, ShaderStages::FRAGMENT);
        // Идентичная таблица — тот же ключ.
        assert_eq!(SgBglCache::key(&base, ShaderStages::FRAGMENT), k);
        // Смена размера или класса — другой ключ.
        let mut bigger = base.clone();
        bigger[0].min_size = 2048;
        assert_ne!(SgBglCache::key(&bigger, ShaderStages::FRAGMENT), k);
        let mut other_class = base.clone();
        other_class[1].class = SgResourceClass::DepthTexture;
        assert_ne!(SgBglCache::key(&other_class, ShaderStages::FRAGMENT), k);
        // Видимость — часть ключа (compute-вариант в SG21d).
        assert_ne!(SgBglCache::key(&base, ShaderStages::COMPUTE), k);
    }
}
