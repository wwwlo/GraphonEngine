//! Библиотека кривых/градиентов .gecv в мире: ссылки сцены загружаются при
//! построении мира, новые назначения — через пикер полей частиц. Повторный
//! вызов перечитывает файл (сейв редактора кривой, вотчер).

use crate::curve::CurveAsset;

use super::graph_rel_key;
use super::World;

impl World {
    /// Загрузка .gecv в мир: uid из sidecar .meta (ensure_uid) — стабильный
    /// между перезапусками; повторная загрузка того же пути обновляет ассет
    /// по тому же uid (сейв редактора/реимпорт). Ошибка наружу, старый
    /// ассет под uid не затирается (битый файл не роняет частицы).
    pub fn load_curve_asset(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::Curve)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text = std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: {e}"))?;
        let asset = CurveAsset::from_gecv_str(&text).map_err(|e| format!("{path}: {e}"))?;
        self.curves.insert(uid, asset);
        self.curve_paths.insert(uid, graph_rel_key(path));
        self.touch();
        Ok(uid)
    }

    /// uid загруженной кривой по rel-пути ассета (пикеры/браузер).
    pub fn curve_uid_of(&self, rel: &str) -> Option<u64> {
        let key = graph_rel_key(rel);
        self.curve_paths
            .iter()
            .find(|(_, p)| **p == key)
            .map(|(uid, _)| *uid)
    }

    /// Кривая по uid; не загружена — None (пикер рисует «⚠ нет в
    /// библиотеке», симуляция падает в нейтральный фолбэк 1.0).
    pub fn curve_asset(&self, uid: u64) -> Option<&CurveAsset> {
        self.curves.get(&uid)
    }

    /// Загрузить все .gecv-ссылки частиц до первого кадра симуляции.
    /// Иначе инспектор выбранной ноды догружал их позже и сам выбор менял
    /// размер/цвет уже видимых частиц.
    pub(crate) fn load_particle_curve_assets(&mut self) {
        let mut needed: Vec<(usize, &'static str, String)> = Vec::new();
        for (index, node) in self.particles.iter().enumerate() {
            node.params.for_each_curve_asset(|field, asset| {
                if (asset.uid == 0 || !self.curves.contains_key(&asset.uid))
                    && !asset.path.is_empty()
                {
                    needed.push((index, field, asset.path.clone()));
                }
            });
        }

        let mut loaded = std::collections::HashMap::<String, u64>::new();
        let mut failed = std::collections::HashSet::<String>::new();
        for (index, field, path) in needed {
            if failed.contains(&path) {
                continue;
            }
            let uid = match loaded.get(&path).copied() {
                Some(uid) => uid,
                None => match self.load_curve_asset(&path) {
                    Ok(uid) => {
                        loaded.insert(path, uid);
                        uid
                    }
                    Err(e) => {
                        log::warn!("кривая частиц «{path}»: {e}");
                        failed.insert(path);
                        continue;
                    }
                },
            };
            if self.particles[index].params.set_curve_uid(field, uid) {
                self.touch();
            }
        }
    }

    /// Миграция inline-ключей частиц в .gecv-ассеты: пост-пасс загрузки
    /// сцены (`from_scene_in`), покрывает старые .ges и .gesp-патчи
    /// (инстанцы спавнятся до этого места). Для каждого legacy-поля пишет
    /// `assets/curves/<сущность>_<поле>.gecv`, грузит в библиотеку и
    /// заменяет поле ссылкой. Идемпотентна: существующий файл с тем же
    /// содержимым переиспользуется (повторная загрузка без сейва сцены не
    /// плодит «(2)»-файлы); файл с другим содержимым получает суффикс.
    /// Тривиальный градиент (пусто/один белый ключ) сносится в None.
    pub fn migrate_particle_curves(&mut self) {
        self.migrate_particle_curves_in(std::path::Path::new(crate::asset_ids::ASSETS_ROOT))
    }

    /// Вариант с явным корнем ассетов (тесты пишут во временный каталог).
    pub fn migrate_particle_curves_in(&mut self, root: &std::path::Path) {
        if !self.particles.iter().any(|n| n.params.has_legacy_curves()) {
            return;
        }
        log::info!("миграция inline-кривых частиц → .gecv-ассеты");
        for i in 0..self.particles.len() {
            let mut plans: Vec<(&'static str, CurveAsset)> = Vec::new();
            self.particles[i].params.collect_legacy_curves(&mut plans);
            if plans.is_empty() {
                continue;
            }
            let stem = sanitize_file_stem(&self.particles[i].name);
            let mut refs = Vec::new();
            for (field, asset) in plans {
                match self.alloc_curve_asset_in(root, &stem, field, asset) {
                    Some(gref) => refs.push((field, gref)),
                    None => log::warn!(
                        "миграция кривой «{}»: не удалось создать ассет — оставлено inline",
                        field
                    ),
                }
            }
            self.particles[i].params.apply_curve_refs(refs);
        }
        self.touch();
    }

    /// Записать .gecv-ассет миграции (если ещё нет с таким содержимым) и
    /// вернуть ссылку. None — ошибка диска/сериализации (поле останется
    /// legacy, оно всё ещё оценивается).
    fn alloc_curve_asset_in(
        &mut self,
        root: &std::path::Path,
        entity_stem: &str,
        field: &str,
        asset: CurveAsset,
    ) -> Option<crate::scene::GesRef> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let dir = root.join("curves");
        if !dir.is_dir() {
            std::fs::create_dir_all(&dir).ok()?;
        }
        let rel = curve_alloc_rel(root, &format!("{entity_stem}_{field}"), &asset);
        let path = root.join(&rel);
        if !path.is_file() {
            let text = asset.to_gecv_string().ok()?;
            std::fs::write(&path, text).ok()?;
        }
        let uid = ensure_uid(&path, MetaKind::Curve)?;
        // resolve_asset_path ищет от CWD-ROOT: для тестового корня читаем
        // напрямую и кладём в библиотеку под uid из .meta.
        if crate::gltf::resolve_asset_path(&rel) == path {
            self.load_curve_asset(&rel).ok()?;
        } else {
            let text = std::fs::read_to_string(&path).ok()?;
            let parsed = CurveAsset::from_gecv_str(&text).ok()?;
            self.curves.insert(uid, parsed);
            self.curve_paths.insert(uid, super::graph_rel_key(&rel));
            self.touch();
        }
        Some(crate::scene::GesRef { uid, path: rel })
    }
}

/// Имя сущности для имени файла: только буквы/цифры/-/_, остальное — '_',
/// кап 32 символа (кириллица — ок, Windows её терпит).
fn sanitize_file_stem(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect()
}

/// Путь ассета миграции `curves/<stem>.gecv`: существующий файл с РАВНЫМ
/// значением переиспользуется (идемпотентность) — сравнение по разбору, не
/// по тексту: иначе безобидная реформация YAML (порядок ключей/запись
/// float) плодила бы «(2)»-файлы при каждой загрузке. Другое значение —
/// первый свободный суффикс «(2)», «(3)»…
fn curve_alloc_rel(root: &std::path::Path, stem: &str, asset: &CurveAsset) -> String {
    for i in 0..1000 {
        let rel = if i == 0 {
            format!("curves/{stem}.gecv")
        } else {
            format!("curves/{stem} ({}).gecv", i + 1)
        };
        let path = root.join(&rel);
        if !path.is_file() {
            return rel;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            if CurveAsset::from_gecv_str(&text).ok().as_ref() == Some(asset) {
                return rel;
            }
        }
    }
    format!("curves/{stem} (1001).gecv")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let base =
                std::env::temp_dir().join(format!("graphon_curves_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            std::fs::create_dir_all(&base).unwrap();
            Self(base)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn world_with_legacy() -> World {
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        world.particles.push(crate::world::ParticlesNode {
            tags: Vec::new(),
            id: 1,
            name: "Костёр 1".to_string(),
            parent: None,
            local: glam::Mat4::IDENTITY,
            transform: glam::Mat4::IDENTITY,
            params: crate::particles::ParticleParams {
                size_over_lifetime: crate::particles::ScalarParam::Curve {
                    keys: vec![
                        crate::particles::CurveKey(0.0, 1.0),
                        crate::particles::CurveKey(1.0, 0.2),
                    ],
                },
                color_over_lifetime: Some(crate::particles::GradientParam::Legacy {
                    keys: vec![crate::particles::GradientKey {
                        t: 0.0,
                        color: [1.0, 0.5, 0.2, 1.0],
                    }],
                }),
                ..Default::default()
            },
        });
        world
    }

    /// Миграция: inline-ключи конвертируются в ссылки, файлы пишутся в
    /// curves/, повторный прогод идемпотентен (те же файлы, не «(2)»).
    #[test]
    fn migration_writes_assets_and_is_idempotent() {
        let tmp = TempDir::new("migrate");
        let mut world = world_with_legacy();
        world.migrate_particle_curves_in(tmp.path());
        let p = &world.particles[0].params;
        let crate::particles::ScalarParam::Asset { asset } = &p.size_over_lifetime else {
            panic!(
                "size_over_lifetime не мигрировал: {:?}",
                p.size_over_lifetime
            );
        };
        assert!(
            asset.path.starts_with("curves/"),
            "путь rel: {}",
            asset.path
        );
        assert_ne!(asset.uid, 0);
        assert!(tmp.path().join(&asset.path).is_file(), "файл ассета создан");
        // Тривиальный одноключевой НЕ-белый градиент мигрировал в ассет.
        assert!(
            matches!(
                p.color_over_lifetime,
                Some(crate::particles::GradientParam::Asset { .. })
            ),
            "градиент мигрировал: {:?}",
            p.color_over_lifetime
        );
        assert!(!p.has_legacy_curves(), "legacy не осталось");
        // Ассет загружен в библиотеку и оценивается.
        let curves = &world.curves;
        assert!(
            (p.size_over_lifetime.eval(1.0, 0.5, curves) - 0.2).abs() < 1e-5,
            "форма из ассета"
        );

        // Повторная миграция (мир без сейва сцены) — те же файлы.
        let mut world2 = world_with_legacy();
        world2.migrate_particle_curves_in(tmp.path());
        let p2 = &world2.particles[0].params;
        let crate::particles::ScalarParam::Asset { asset: a2 } = &p2.size_over_lifetime else {
            panic!("второй прогон не мигрировал");
        };
        assert_eq!(a2.path, asset.path, "идемпотентность: тот же файл");
        assert_eq!(a2.uid, asset.uid, "uid из .meta стабилен");
    }

    /// Тривиальный градиент (один белый ключ) мигрирует в None («не трогает
    /// цвет»), файла не создаётся.
    #[test]
    fn migration_drops_trivial_gradient() {
        let tmp = TempDir::new("trivial");
        let mut world = world_with_legacy();
        world.particles[0].params.color_over_lifetime =
            Some(crate::particles::GradientParam::Legacy {
                keys: vec![crate::particles::GradientKey {
                    t: 0.0,
                    color: [1.0; 4],
                }],
            });
        world.migrate_particle_curves_in(tmp.path());
        assert!(
            world.particles[0].params.color_over_lifetime.is_none(),
            "белый градиент → None"
        );
        // Файла градиента нет (скалярное поле той же миграции — свой файл).
        assert!(
            !tmp.path()
                .join("curves")
                .join("Костёр_1_color_over_lifetime.gecv")
                .exists(),
            "файла градиента нет"
        );
    }

    /// Ссылки из сцены доступны первому кадру без выбора ноды в иерархии:
    /// регрессия против визуального скачка от отложенного резолва инспектором.
    #[test]
    fn scene_curve_assets_load_without_inspector() {
        let tmp = TempDir::new("scene_preload");
        let size_path = tmp.path().join("size.gecv");
        let size = CurveAsset::Curve {
            curve: crate::particles::MinMaxCurve::Curve {
                keys: vec![
                    crate::particles::CurveKey(0.0, 1.0),
                    crate::particles::CurveKey(1.0, 0.2),
                ],
            },
        };
        std::fs::write(&size_path, size.to_gecv_string().unwrap()).unwrap();
        let fade_path = tmp.path().join("fade.gecv");
        let fade = CurveAsset::Gradient {
            gradient: crate::particles::ColorGradient {
                keys: vec![
                    crate::particles::GradientKey {
                        t: 0.0,
                        color: [1.0; 4],
                    },
                    crate::particles::GradientKey {
                        t: 1.0,
                        color: [1.0, 1.0, 1.0, 0.0],
                    },
                ],
            },
        };
        std::fs::write(&fade_path, fade.to_gecv_string().unwrap()).unwrap();

        let mut scene = crate::scene::SceneData::empty();
        scene.particles.push(crate::scene::SceneParticles {
            tags: Vec::new(),
            id: 10,
            name: "Предзагрузка".into(),
            parent: None,
            pos: [0.0; 3],
            params: crate::particles::ParticleParams {
                size_over_lifetime: crate::particles::ScalarParam::Asset {
                    asset: crate::scene::GesRef {
                        uid: 0,
                        path: size_path.to_string_lossy().into_owned(),
                    },
                },
                color_over_lifetime: Some(crate::particles::GradientParam::Asset {
                    asset: crate::scene::GesRef {
                        uid: 0,
                        path: fade_path.to_string_lossy().into_owned(),
                    },
                }),
                ..Default::default()
            },
        });
        let world = World::from_scene(&scene);
        let params = &world.particles[0].params;
        let crate::particles::ScalarParam::Asset { asset } = &params.size_over_lifetime else {
            panic!("size_over_lifetime потерял ссылку");
        };
        assert_ne!(asset.uid, 0);
        assert!(world.curves.contains_key(&asset.uid));
        assert!((params.size_over_lifetime.eval(1.0, 0.5, &world.curves) - 0.2).abs() < 1e-5);
        let Some(crate::particles::GradientParam::Asset { asset }) = &params.color_over_lifetime
        else {
            panic!("color_over_lifetime потерял ссылку");
        };
        assert!(world.curves.contains_key(&asset.uid));
        let color = params
            .color_over_lifetime
            .as_ref()
            .unwrap()
            .eval(1.0, &world.curves);
        assert!(color[3].abs() < 1e-5, "градиент применён: {color:?}");
    }

    /// ScalarParam::Asset: резолв через библиотеку мира; битая/отсутствующая
    /// ссылка — нейтральный 1.0.
    #[test]
    fn scalar_asset_eval_resolves_and_falls_back() {
        let mut curves = std::collections::HashMap::new();
        let uid = 7;
        curves.insert(
            uid,
            CurveAsset::Curve {
                curve: crate::particles::MinMaxCurve::Curve {
                    keys: vec![
                        crate::particles::CurveKey(0.0, 2.0),
                        crate::particles::CurveKey(1.0, 4.0),
                    ],
                },
            },
        );
        let p = crate::particles::ScalarParam::Asset {
            asset: crate::scene::GesRef {
                uid,
                path: "curves/x.gecv".into(),
            },
        };
        assert_eq!(p.eval(0.0, 0.5, &curves), 2.0);
        assert_eq!(p.eval(1.0, 0.5, &curves), 4.0);
        let missing = crate::particles::ScalarParam::Asset {
            asset: crate::scene::GesRef {
                uid: 999,
                path: "curves/none.gecv".into(),
            },
        };
        assert_eq!(missing.eval(0.5, 0.5, &curves), 1.0, "фолбэк 1.0");
    }
}
