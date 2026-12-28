//! Project files offered by Shader Graph, separate from runtime residency.
//! Discovery/filtering reads paths and KTX2 headers; only a confirmed selection
//! requests the existing lazy loader.
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use graphon_render::graph_texture::{GraphImageBinding, GraphTexture};
use graphon_render::textures::TextureAsset;
use wgpu::{TextureFormat, TextureViewDimension};

use crate::content_browser::{self, AssetKind};
use crate::editor::inspector::PickChange;
use crate::texture_picker::{self, Options};
use crate::world::World;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Target {
    Parameter,
    Asset2d { data: bool },
    Asset2dArray { data: bool },
    Color,
    Normal,
    Environment,
    Free(GraphImageBinding),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Image2d,
    Equirect,
    Grass,
    Scalar(TextureFormat, TextureViewDimension),
    Typed(TextureFormat, TextureViewDimension),
}

impl Target {
    fn accepts(self, source: Source) -> bool {
        use Source::*;
        use TextureViewDimension::*;
        match self {
            Self::Environment => source == Equirect,
            Self::Asset2d { .. } => matches!(source, Image2d | Equirect | Grass | Scalar(_, D2)),
            Self::Asset2dArray { .. } => matches!(
                source,
                Scalar(TextureFormat::R8Unorm | TextureFormat::R16Unorm, D2Array)
            ),
            Self::Color | Self::Normal | Self::Parameter => match source {
                Image2d | Equirect | Grass | Scalar(_, D2) => true,
                Scalar(_, D2Array) => self == Self::Parameter,
                _ => false,
            },
            Self::Free(binding) if !binding.needs_attachment() => {
                match source {
                    // The picker checks the image contract. Device capabilities
                    // are checked again with the actual features before binding.
                    Typed(format, view) | Scalar(format, view) => binding
                        .check(format, view, 1, format.required_features())
                        .is_ok(),
                    Image2d | Equirect => binding.dimension == D2 && !binding.needs_typed_asset(),
                    _ => false,
                }
            }
            Self::Free(_) => false,
        }
    }
}

pub(crate) fn is_environment_asset(path: impl AsRef<Path>) -> bool {
    path.as_ref()
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("hdr") || ext.eq_ignore_ascii_case("exr"))
}

fn file_kind(path: &Path) -> Option<Source> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "ktx2" => {
            let mut header = [0; 80];
            std::fs::File::open(path)
                .ok()?
                .read_exact(&mut header)
                .ok()?;
            let (format, view) = GraphTexture::ktx2_shape(&header).ok()?;
            if GraphTexture::uses_typed_provider(&header) {
                Some(Source::Typed(format, view))
            } else {
                Some(Source::Scalar(format, view))
            }
        }
        _ if is_environment_asset(path) => Some(Source::Equirect),
        "ggrass" => Some(Source::Grass),
        ext if crate::texture_import::SOURCE_EXTS.contains(&ext) => Some(Source::Image2d),
        _ => None,
    }
}

fn registered_kind(asset: &TextureAsset) -> Option<Source> {
    if let Some(tex) = &asset.graph_texture {
        Some(Source::Typed(tex.format, tex.dimension))
    } else if let Some(tex) = &asset.scalar {
        let view = if tex.array {
            TextureViewDimension::D2Array
        } else {
            TextureViewDimension::D2
        };
        Some(Source::Scalar(tex.format, view))
    } else if asset.is_grass_plane() {
        asset.grass_mode().map(|_| Source::Grass)
    } else {
        Some(Source::Image2d)
    }
}

fn is_texture_path(key: &str) -> bool {
    content_browser::classify(key.rsplit(['/', '\\']).next().unwrap_or(key))
        == Some(AssetKind::Texture)
}

fn source(world: &World, key: &str, target: Target) -> Option<Source> {
    if is_texture_path(key) {
        let path = crate::gltf::resolve_asset_path(key);
        if path.is_file() {
            // The on-disk KTX2 header wins over an older registered shape.
            return file_kind(&path);
        }
        let indexed = crate::asset_mounts::normalize_rel(key)
            .is_some_and(|rel| world.asset_db.by_rel.contains_key(&rel));
        if indexed || target == Target::Environment {
            return None;
        }
    }

    // Some generated or embedded assets have file-like names but no backing
    // file. Existing runtime-only keys remain valid without trying to import.
    [(&world.textures, false), (&world.textures_data, true)]
        .into_iter()
        .filter(|(_, data)| match target {
            Target::Color => !*data,
            Target::Normal => *data,
            Target::Asset2d { data: wanted } | Target::Asset2dArray { data: wanted } => {
                *data == wanted
            }
            _ => true,
        })
        .find_map(|(library, _)| {
            library
                .graph_asset(key)
                .and_then(|(asset, _)| registered_kind(asset))
        })
}

fn base_assets() -> PathBuf {
    if let Some(mounts) = crate::asset_mounts::active() {
        return mounts.base().to_path_buf();
    }
    let root = PathBuf::from(content_browser::ROOT);
    #[cfg(test)]
    if !root.is_dir() {
        return Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join(root);
    }
    root
}

fn catalog(world: &World, target: Target) -> Vec<String> {
    if matches!(target, Target::Free(binding) if binding.needs_attachment()) {
        return Vec::new();
    }
    // Catalogue of the mounted project plus browser discovery for Refresh:
    // AssetDatabase::scan would backfill sidecars, so never call it here.
    let mut keys = BTreeMap::new();
    for rel in world
        .asset_db
        .by_rel
        .keys()
        .filter(|rel| is_texture_path(rel))
    {
        keys.insert(rel.clone(), format!("{}/{rel}", content_browser::ROOT));
    }
    let mut disk = Vec::new();
    content_browser::walk_files(&base_assets(), "", &mut disk);
    if let Some(mounts) = crate::asset_mounts::active() {
        for mounted in mounts.mods() {
            content_browser::walk_files(&mounted.root, "", &mut disk);
        }
    }
    for entry in disk
        .into_iter()
        .filter(|entry| entry.kind == AssetKind::Texture)
    {
        keys.entry(entry.rel.clone())
            .or_insert_with(|| format!("{}/{}", content_browser::ROOT, entry.rel));
    }

    let names = match target {
        Target::Environment => world.env_names(),
        _ => world.texture_names(),
    };
    for key in names {
        if key == "engine:missing" || key.is_empty() {
            continue;
        }
        if let Some(rel) =
            crate::asset_mounts::normalize_rel(&key).filter(|_| is_texture_path(&key))
        {
            // Keep the exact key already stored by the graph/material library.
            keys.insert(rel, key);
        } else {
            keys.insert(key.clone(), key);
        }
    }
    keys.into_values()
        .filter(|key| {
            !matches!(target, Target::Asset2d { .. } | Target::Asset2dArray { .. })
                || is_texture_path(key)
        })
        .filter(|key| source(world, key, target).is_some_and(|shape| target.accepts(shape)))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Load {
    key: String,
    target: Target,
}

#[derive(Clone, Debug, Default)]
struct Pending {
    loads: Vec<Load>,
    errors: Vec<String>,
}

fn pending_id() -> egui::Id {
    egui::Id::new("sg_texture_picker_loads")
}

pub(crate) fn loading(ctx: &egui::Context, key: &str) -> bool {
    ctx.data(|data| data.get_temp::<Pending>(pending_id()))
        .is_some_and(|p| p.loads.iter().any(|load| load.key == key))
}

fn queue(ctx: &egui::Context, update: impl FnOnce(&mut Pending)) {
    ctx.data_mut(|data| update(data.get_temp_mut_or_default(pending_id())));
}

fn queue_load(ctx: &egui::Context, key: String, target: Target) {
    queue(ctx, |pending| {
        let request = Load { key, target };
        if !pending.loads.contains(&request) {
            pending.loads.push(request);
        }
    })
}

/// A material texture drop has a concrete asset (unlike a Blackboard property that may have
/// no default). Select the logical resource shape from the file or resident asset.
pub(crate) fn request_material_drop(
    ctx: &egui::Context,
    world: &World,
    key: &str,
) -> Option<graphon_render::shader_graph::SgNodeKind> {
    use graphon_render::shader_graph::{SgNodeKind, SgTextureObj};
    let data = crate::texture_import::is_data_map(key);
    let single = Target::Asset2d { data };
    let array = Target::Asset2dArray { data };
    let shape = source(world, key, single);
    let role = if data {
        SgTextureObj::MaterialData
    } else {
        SgTextureObj::MaterialColor
    };
    let (target, kind) = match shape {
        Some(shape) if single.accepts(shape) => (
            single,
            SgNodeKind::TextureAsset2D {
                path: key.into(),
                role,
            },
        ),
        Some(shape) if array.accepts(shape) => (
            array,
            SgNodeKind::TextureArrayAsset {
                path: key.into(),
                role,
            },
        ),
        _ => {
            queue(ctx, |pending| {
                pending.errors.push(format!(
                    "{key}: ожидается Texture 2D или массив R8/R16 UNORM KTX2"
                ))
            });
            return None;
        }
    };
    queue_load(ctx, key.into(), target);
    Some(kind)
}

pub(crate) fn request_material_asset(
    ctx: &egui::Context,
    world: &World,
    key: &str,
    target: Target,
) -> bool {
    let shape = match target {
        Target::Asset2d { .. } => "одиночная Texture 2D",
        Target::Asset2dArray { .. } => "Texture 2D Array (R8/R16 UNORM KTX2)",
        _ => return false,
    };
    if !source(world, key, target).is_some_and(|kind| target.accepts(kind)) {
        queue(ctx, |pending| {
            pending.errors.push(format!("{key}: ожидается {shape}"))
        });
        return false;
    }
    queue_load(ctx, key.into(), target);
    true
}

/// Keep the same lazy-loader contract when a legacy texture node changes role.
pub(crate) fn request_literal_texture(ctx: &egui::Context, world: &World, key: &str, data: bool) {
    if key.is_empty() {
        return;
    }
    let target = if data { Target::Normal } else { Target::Color };
    if source(world, key, target).is_some_and(|shape| target.accepts(shape)) {
        queue_load(ctx, key.to_owned(), target);
    }
}

pub(crate) fn pick_path(
    ui: &mut egui::Ui,
    id: egui::Id,
    world: &World,
    path: &mut String,
    target: Target,
    options: Options<'_>,
) -> bool {
    let prefix = if matches!(target, Target::Free(_)) && path.starts_with("load:") {
        "load:"
    } else {
        ""
    };
    let current = path.strip_prefix(prefix).unwrap_or(path);
    let (field, mut choice) = texture_picker::field(ui, id, Some(current), None, options, || {
        catalog(world, target)
    });
    // A browser drop follows the same shape check and lazy load as a modal pick.
    // Avoid reading KTX headers for unrelated fields during a drag.
    if ui.is_enabled() && field.contains_pointer() && !texture_picker::is_open(ui.ctx()) {
        if let Some(drag) = crate::editor::inspector::asset_drop_target(
            ui,
            field.rect,
            &[AssetKind::Texture],
            |rel| {
                source(
                    world,
                    &crate::editor::inspector::texture_key_of(rel),
                    target,
                )
                .is_some_and(|shape| target.accepts(shape))
            },
            if target == Target::Environment {
                "Назначить окружение"
            } else {
                "Назначить текстуру"
            },
        ) {
            choice = PickChange::Assign(crate::editor::inspector::texture_key_of(&drag.rel));
        }
    }
    match choice {
        PickChange::Assign(key) => {
            if !source(world, &key, target).is_some_and(|shape| target.accepts(shape)) {
                queue(ui.ctx(), |pending| {
                    pending.errors.push(format!(
                        "{key}: файл исчез или его тип изменился. Обновите список."
                    ))
                });
                return false;
            }
            let changed = current != key;
            *path = format!("{prefix}{key}");
            queue_load(ui.ctx(), key, target);
            changed
        }
        PickChange::Clear if !current.is_empty() => {
            *path = prefix.to_string();
            true
        }
        _ => false,
    }
}

/// Keep overrides with an immutable World during rendering. The owner drains
/// accepted selections before extracting the next GPU frame.
pub(crate) fn flush(ctx: &egui::Context, world: &mut World) -> Vec<String> {
    let Some(Pending { loads, mut errors }) =
        ctx.data_mut(|data| data.remove_temp::<Pending>(pending_id()))
    else {
        return Vec::new();
    };
    for Load { key, target } in loads {
        let result = match target {
            Target::Environment => world
                .sg_envs
                .borrow_mut()
                .ensure(&key)
                .map(|_| ())
                .ok_or_else(|| "не удалось прочитать HDRI или нет свободного слоя".to_string()),
            Target::Free(_) => world.load_named_free_texture(&key),
            Target::Parameter if world.texture_registered(&key) => Ok(()),
            Target::Parameter => {
                world.load_named_material_texture(&key, crate::texture_import::is_data_map(&key))
            }
            Target::Normal => world.load_named_material_texture(&key, true),
            Target::Asset2d { data } => world.load_named_material_texture_2d(&key, data),
            Target::Asset2dArray { data } => world.load_named_material_texture_2d_array(&key, data),
            Target::Color => world.load_named_material_texture(&key, false),
        };
        match result {
            Ok(()) => world.touch(),
            Err(error) => errors.push(format!("Текстура «{key}» не загружена: {error}")),
        }
    }
    errors
}

#[cfg(test)]
mod tests;
