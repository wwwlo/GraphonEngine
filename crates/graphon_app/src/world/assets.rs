//! Ассеты: поиск по имени/id, рескан реестра, реимпорт мешей,
//! текстур и звуков; загрузка файловых мешей (glTF/blend/gem).
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

/// Диспетчер файловых ссылок мешей по расширению (этапы 7c/13/16b):
/// `.gem` читается напрямую, `.blend` конвертируется Blender'ом в
/// runtime-GLB ([`crate::blend`]), glTF-семейство идёт через runtime-.gem
/// ([`crate::gem_convert`]). Единая точка: сцена .ges и редактор кладут в
/// библиотеку через неё, формат ссылок один — "file:путь#имя".
pub(crate) fn load_file_mesh(r#ref: &str) -> Result<(String, CpuMesh), String> {
    load_file_mesh_full(r#ref).map(|(name, lm)| (name, lm.cpu))
}

/// Полная версия диспетчера (этапы 13a/16e–16g): `LoadedMesh` — геометрия,
/// скин, морфы и запечённый BVH.
pub(crate) fn load_file_mesh_full(r#ref: &str) -> Result<(String, LoadedMesh), String> {
    let rest = r#ref
        .strip_prefix("file:")
        .ok_or_else(|| format!("«{}»: не file-ссылка", r#ref))?;
    let (path_str, name) = match rest.split_once('#') {
        Some((p, n)) => (p, Some(n)),
        None => (rest, None),
    };
    let resolved = crate::gltf::resolve_asset_path(path_str);
    let lower = path_str.to_ascii_lowercase();
    if lower.ends_with(".gem") {
        let lm = crate::gem_convert::load_gem_full(&resolved)?;
        return Ok((r#ref.to_string(), lm));
    }
    if lower.ends_with(".blend") {
        let glb = crate::blend::ensure_glb(&resolved)?;
        return crate::gem_convert::load_via_gem(&resolved, &glb, name)
            .map(|lm| (r#ref.to_string(), lm));
    }
    crate::gem_convert::load_via_gem(&resolved, &resolved, name)
        .map(|lm| (r#ref.to_string(), lm))
}

/// GRAPHON_MORPH="индекс:вес,…" (этап 16g, диагностика): статически запечь
/// веса морф-таргетов в геометрию при загрузке — визуальный смоук морфов
/// без GPU-пути (анимация весов — будущий этап).
pub(crate) fn bake_env_morphs(loaded: &mut LoadedMesh) {
    let Ok(spec) = std::env::var("GRAPHON_MORPH") else {
        return;
    };
    let Some(morphs) = loaded.morphs.clone() else {
        return;
    };
    let mut weights = vec![0.0f32; morphs.names.len()];
    for pair in spec.split(',') {
        let Some((idx, w)) = pair.split_once(':') else {
            continue;
        };
        if let (Ok(i), Ok(w)) = (idx.trim().parse::<usize>(), w.trim().parse::<f32>()) {
            if i < weights.len() {
                weights[i] = w;
            }
        }
    }
    if weights.iter().any(|&w| w != 0.0) {
        loaded.cpu = morphs.apply(&loaded.cpu, &weights);
        log::info!("GRAPHON_MORPH: запечены веса {weights:?} ({:?})", morphs.names);
    }
}


impl World {
    /// Индекс первого объекта с именем `name` (панели и логи; спавн-имена
    /// «Куб N» уникальны). Для ссылок на сущности есть `index_of_id`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn index_of_name(&self, name: &str) -> Option<usize> {
        self.instances.iter().position(|o| o.name == name)
    }

    /// Индекс объекта по стабильному id (иерархия, attach, ссыл сцены).
    pub(crate) fn index_of_id(&self, id: u64) -> Option<usize> {
        self.instances.iter().position(|o| o.id == id)
    }

    /// Свежий скан реестра и базы ассетов (после импорта/перемещения
    /// файлов, структурных событий вотчера).
    pub fn rescan_assets(&mut self) {
        self.assets
            .rescan(std::path::Path::new(crate::asset_ids::ASSETS_ROOT));
        self.asset_db = crate::asset_db::AssetDatabase::scan(std::path::Path::new(
            crate::asset_ids::ASSETS_ROOT,
        ));
        // Пути ассетов могли смениться (переименование/перенос) — кэш
        // резолва цепочек .gsm, ключующийся путями родителей, протух.
        self.material_resolve_cache.borrow_mut().clear();
    }

    /// Обновление записи ассета в базе (вотчер: изменился один файл) —
    /// без полного рескана.
    pub fn refresh_asset_record(&mut self, rel: &str) -> Option<bool> {
        self.refresh_asset_record_in(std::path::Path::new(crate::content_browser::ROOT), rel)
    }

    /// Вариант с явным корнем (тесты используют временный каталог).
    pub fn refresh_asset_record_in(&mut self, root: &std::path::Path, rel: &str) -> Option<bool> {
        self.asset_db.refresh_one(root, rel)
    }

    /// Реимпорт ассета (этап 15c, Unigine-стиль): свежий контент с диска
    /// подменяет загруженный НА МЕСТЕ — MeshId/слой текстуры/ключ звука
    /// стабильны, инстансы и эмиттеры не ремапятся, рендер перезаливает
    /// буферы по поколениям. Ассет не загружен в библиотеки — обновляется
    /// только запись (контент подхватится при следующей загрузке сцены).
    /// Операция над ассетом, не над авторскими данными сцены — не-undoable.
    pub fn reimport_asset(&mut self, rel: &str) -> Result<(), String> {
        self.reimport_asset_in(std::path::Path::new(crate::content_browser::ROOT), rel)
    }

    /// Вариант с явным корнем (тесты используют временный каталог).
    pub fn reimport_asset_in(&mut self, root: &std::path::Path, rel: &str) -> Result<(), String> {
        let path = root.join(rel);
        if !path.is_file() {
            return Err(format!("реимпорт {rel}: файла нет на диске"));
        }
        match crate::content_browser::classify(
            path.file_name().and_then(|n| n.to_str()).unwrap_or_default(),
        ) {
            Some(crate::content_browser::AssetKind::Mesh) => self.reimport_mesh(root, rel, &path),
            Some(crate::content_browser::AssetKind::Texture) => {
                self.reimport_texture(root, rel, &path)
            }
            Some(crate::content_browser::AssetKind::Sound) => self.reimport_sound(root, rel, &path),
            // Шейдер-граф (SG11a): перезагрузка в мир — uid тот же, вариант
            // перекомпилируется на следующем кадре по structure_key.
            Some(crate::content_browser::AssetKind::ShaderGraph) => self
                .load_shader_graph(rel)
                .map(|_| ())
                .map_err(|e| format!("реимпорт {rel}: {e}")),
            // Материал-инстанс (SG17b): перезагрузка .gsm — uid тот же,
            // кэши резолва/страниц сбрасываются загрузчиком.
            Some(crate::content_browser::AssetKind::MaterialInstance) => self
                .load_material_instance(rel)
                .map(|_| ())
                .map_err(|e| format!("реимпорт {rel}: {e}")),
            // Материал-ассет (43): перезагрузка .gmat — uid тот же, все
            // пользователи (объекты/поверхности) обновляются на кадре.
            Some(crate::content_browser::AssetKind::Material) => self
                .load_material_asset(rel)
                .map(|_| ())
                .map_err(|e| format!("реимпорт {rel}: {e}")),
            // Граф-функция (SG19): перезагрузка .gsf — тело в снапшоте
            // кадра обновится, потребитель пересоберётся по structure_key.
            Some(crate::content_browser::AssetKind::ShaderFunction) => self
                .load_shader_function(rel)
                .map(|_| ())
                .map_err(|e| format!("реимпорт {rel}: {e}")),
            // Исходник шейдера (SG14b/SG16): правка .wgsl перегенерирует
            // соседний .gsg (если импорт уже делался — тот перезагрузится
            // вотчером отдельным событием); иначе перезагружает назначенный
            // рукописный шейдер — рендер перекомпилирует вариант по хэшу
            // текста. Битый файл: ошибка наружу, старый вариант остаётся.
            Some(crate::content_browser::AssetKind::ShaderCode) => {
                if let Some(gsg_rel) = crate::importer::regen_wgsl_graph_if_exists(rel) {
                    self.load_shader_graph(&gsg_rel)
                        .map(|_| ())
                        .map_err(|e| format!("реимпорт {rel}: {e}"))?;
                } else if self.shader_code_uid_of(rel).is_some() {
                    self.load_shader_code(rel)
                        .map(|_| ())
                        .map_err(|e| format!("реимпорт {rel}: {e}"))?;
                }
                self.refresh_asset_record_in(root, rel)
                    .map(|_| ())
                    .ok_or_else(|| format!("реимпорт {rel}: файл не читается"))
            }
            // Сцены/префабы — только данные: контент читается при загрузке.
            Some(_) => self
                .refresh_asset_record_in(root, rel)
                .map(|_| ())
                .ok_or_else(|| format!("реимпорт {rel}: файл не читается")),
            None => Err(format!("реимпорт {rel}: тип не распознан")),
        }
    }

    /// Реимпорт меша: имена мешей файла (для .blend — после конверсии
    /// runtime; .gem — один ключ без «#имя», этап 16c) → замена загруженных
    /// ключей «file:rel#имя» на месте.
    pub(crate) fn reimport_mesh(
        &mut self,
        root: &std::path::Path,
        rel: &str,
        path: &std::path::Path,
    ) -> Result<(), String> {
        let keys: Vec<String> = if crate::content_browser::is_gem(path) {
            vec![format!("file:{rel}")]
        } else {
            let mesh_src = if crate::content_browser::is_blend(path) {
                crate::blend::ensure_glb(path)?
            } else {
                path.to_path_buf()
            };
            crate::content_browser::read_mesh_names(&mesh_src)
                .iter()
                .map(|n| format!("file:{rel}#{n}"))
                .collect()
        };
        if keys.is_empty() {
            return Err(format!("реимпорт {rel}: мешей нет или файл не читается"));
        }
        let mut replaced = 0usize;
        for key in &keys {
            let Some(id) = self.meshes.id_of(key) else { continue };
            match load_file_mesh_full(key) {
                Ok((_, lm)) => {
                    if Arc::make_mut(&mut self.meshes).replace_full(
                        id,
                        lm.cpu,
                        lm.skin,
                        lm.morphs,
                        lm.bvh,
                        lm.surfaces,
                    ) {
                        replaced += 1;
                    }
                }
                Err(e) => log::warn!("реимпорт {key}: {e} — старая геометрия осталась"),
            }
        }
        self.refresh_asset_record_in(root, rel);
        if replaced == 0 {
            log::info!("реимпорт {rel}: в библиотеках загруженных мешей нет — обновлена запись");
            return Ok(());
        }
        self.touch();
        log::info!("реимпорт {rel}: мешей заменено {replaced}");
        Ok(())
    }

    /// Реимпорт текстуры: замена слоя на месте (ключ «<корень>/<путь>» —
    /// в мире ключи текстур выглядят как «assets/…»).
    pub(crate) fn reimport_texture(
        &mut self,
        root: &std::path::Path,
        rel: &str,
        path: &std::path::Path,
    ) -> Result<(), String> {
        let name = format!(
            "{}/{rel}",
            root.file_name().and_then(|n| n.to_str()).unwrap_or(crate::content_browser::ROOT)
        );
        // Слот по роли (44b): альбедо/emissive живут в цветной библиотеке,
        // normal/MR — в линейной data-библиотеке; PNG может быть в обеих.
        let color = self.textures.id_of(&name);
        let data = self.textures_data.id_of(&name);
        if color.is_none() && data.is_none() {
            self.refresh_asset_record_in(root, rel);
            log::info!("реимпорт {rel}: текстура не загружена — обновлена запись");
            return Ok(());
        }
        let (rgba, w, h) = crate::gltf::load_png_rgba(path.to_str().unwrap_or_default())
            .map_err(|e| format!("реимпорт {rel}: {e}"))?;
        if let Some(layer) = color {
            Arc::make_mut(&mut self.textures).replace_layer(layer as usize, &rgba, w, h);
        }
        if let Some(layer) = data {
            Arc::make_mut(&mut self.textures_data).replace_layer(layer as usize, &rgba, w, h);
        }
        self.refresh_asset_record_in(root, rel);
        self.touch();
        log::info!("реимпорт {rel}: слои обновлены");
        Ok(())
    }

    /// Реимпорт звука: замена по ключу «<корень>/<путь>», поколение
    /// библиотеки двигается — AL-кэш пересоздаёт буфер.
    pub(crate) fn reimport_sound(
        &mut self,
        root: &std::path::Path,
        rel: &str,
        path: &std::path::Path,
    ) -> Result<(), String> {
        let name = format!(
            "{}/{rel}",
            root.file_name().and_then(|n| n.to_str()).unwrap_or(crate::content_browser::ROOT)
        );
        let Some(_) = self.audio_buffers.id_of(&name) else {
            self.refresh_asset_record_in(root, rel);
            log::info!("реимпорт {rel}: звук не загружен — обновлена запись");
            return Ok(());
        };
        let asset = graphon_audio::buffer::load_audio(path)
            .map_err(|e| format!("реимпорт {rel}: {e}"))?;
        Arc::make_mut(&mut self.audio_buffers).replace(
            &name,
            asset.samples,
            asset.freq,
            asset.channels,
        );
        self.refresh_asset_record_in(root, rel);
        self.touch();
        log::info!("реимпорт {rel}: буфер обновлён");
        Ok(())
    }
}
