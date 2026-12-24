//! Библиотека материал-текстур со стабильными логическими TextureId.
//!
//! Native GPU sampling использует PhysicalTexturePools с исходными блоками
//! .gtex либо существующими RGBA8 mip-цепочками; TextureId не является номером
//! физического слоя. Для устройств с ограничениями GPU и неподдерживаемых
//! текстур служит индексируемый физический пул нулевого слота каждой роли.
//! RGBA8 совместимость использует [`TEXTURE_SIZE`]² и ближайший ресемплинг,
//! тогда как native .gtex сохраняет исходные разрешения и mip-цепочки.
//! Приложение выполняет импорт/декодирование; рендер не зависит от кодеков.

/// Сторона квадратной текстуры материала.
pub const TEXTURE_SIZE: u32 = 512;
/// Число мип-уровней массива (512² → 1²): база + 9 уровней ниже. Слои
/// импортных текстур приезжают с готовой цепочкой из `.gtex` (фильтры
/// настроек импорта), остальные догенерируются box'ом.
pub const TEXTURE_MIP_LEVELS: u32 = 10;
/// Уровней ниже базового (512²).
const SUB_MIP_COUNT: usize = (TEXTURE_MIP_LEVELS - 1) as usize;
/// Equirect-окружения для нод «Окружение (equirect)» (SG26f): фиксированный
/// массив rgba16float 2:1 (массив не растёт — слой 0 чёрный «нет env», дальше
/// до [`SG_ENV_LAYERS`] карт; переполнение — warn, лишние рисуют слой 0).
/// Приложение ресемплит декод под целевой размер (как PNG → 512² у
/// материалов), graphon_render без кодеков.
pub const SG_ENV_WIDTH: u32 = 1024;
pub const SG_ENV_HEIGHT: u32 = 512;
/// Ёмкость массива окружений в слоях (служебный чёрный + 3 карты).
/// shortcut: фиксировано — рост потребовал бы пересборки geometry-sg группы;
/// апгрейдить при потребности в >3 окружениях на сцену.
pub const SG_ENV_LAYERS: usize = 4;

/// Native runtime payloads are independent of the legacy 512x512 RGBA8
/// fallback. Physical GPU arrays group images by format, dimensions and mip
/// count, so native textures never require an artificial resample.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NativeTextureFormat {
    Rgba8,
    Rgba16Float,
    Bc1,
    Bc3,
    Bc4,
    Bc5,
    Bc6hUfloat,
    Bc6hFloat,
    Bc7,
}

impl NativeTextureFormat {
    pub fn block_layout(self) -> (u32, u32, usize) {
        match self {
            Self::Rgba8 => (1, 1, 4),
            Self::Rgba16Float => (1, 1, 8),
            Self::Bc1 | Self::Bc4 => (4, 4, 8),
            Self::Bc3 | Self::Bc5 | Self::Bc6hUfloat | Self::Bc6hFloat | Self::Bc7 => (4, 4, 16),
        }
    }

    pub fn is_bc(self) -> bool {
        !matches!(self, Self::Rgba8 | Self::Rgba16Float)
    }
}

#[derive(Clone, Debug)]
pub struct NativeTextureMip {
    pub width: u32,
    pub height: u32,
    /// Unmodified .gtex blocks/texels, tightly packed (no padded rows).
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct NativeTexturePayload {
    pub format: NativeTextureFormat,
    pub srgb: bool,
    pub mips: Vec<NativeTextureMip>,
}

impl NativeTexturePayload {
    pub fn validate(&self) -> Result<(), &'static str> {
        let Some(base) = self.mips.first() else {
            return Err("texture has no mip levels");
        };
        if base.width == 0 || base.height == 0 || self.mips.len() > 32 {
            return Err("invalid texture dimensions or mip count");
        }
        let (bw, bh, block_bytes) = self.format.block_layout();
        if self.format.is_bc() && (base.width % 4 != 0 || base.height % 4 != 0) {
            return Err("BC base dimensions must be block-aligned");
        }
        for (index, mip) in self.mips.iter().enumerate() {
            let w = (base.width >> index).max(1);
            let h = (base.height >> index).max(1);
            if mip.width != w || mip.height != h {
                return Err("non-contiguous or invalid mip dimensions");
            }
            let blocks_x = w.div_ceil(bw) as usize;
            let blocks_y = h.div_ceil(bh) as usize;
            let Some(size) = blocks_x
                .checked_mul(blocks_y)
                .and_then(|n| n.checked_mul(block_bytes))
            else {
                return Err("mip size overflow");
            };
            if mip.bytes.len() != size {
                return Err("mip byte length does not match texture format");
            }
        }
        Ok(())
    }

    pub fn base_extent(&self) -> (u32, u32) {
        let mip = &self.mips[0];
        (mip.width, mip.height)
    }

    pub fn encoded_bytes(&self) -> u64 {
        self.mips.iter().map(|m| m.bytes.len() as u64).sum()
    }
}

/// CPU compatibility chain. Native assets materialize it only on first use.
pub struct TexturePixels {
    pub rgba: Vec<u8>,
    pub mips: Vec<Vec<u8>>,
}

impl TexturePixels {
    pub fn from_mips(base: Vec<u8>, mips: &[(u32, u32, Vec<u8>)]) -> Self {
        assert_eq!(base.len(), (TEXTURE_SIZE * TEXTURE_SIZE * 4) as usize);
        let (rgba, mips) = resized_with_mips(base, mips);
        Self { rgba, mips }
    }
}

/// GPU reconstruction layout; the planes use identical image coordinates and LOD.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GrassMode {
    Ga12,
    Ga24,
}

#[derive(Clone)]
enum GrassPart {
    Primary(GrassMode, std::sync::Arc<TextureAsset>),
    Companion(u64),
}

#[derive(Clone)]
pub struct TextureAsset {
    grass: Option<GrassPart>,
    grass_preview: Option<fn(&TextureAsset) -> TexturePixels>,
    pub graph_texture: Option<std::sync::Arc<crate::graph_texture::GraphTexture>>,
    pub scalar: Option<std::sync::Arc<crate::scalar_texture::ScalarTexture>>,
    pub name: String,
    pixels: std::sync::Arc<std::sync::OnceLock<TexturePixels>>,
    decode: Option<fn(&NativeTexturePayload) -> TexturePixels>,
    pub(crate) hdr_fallback: Option<fn(&NativeTexturePayload) -> NativeTexturePayload>,
    pub native: Option<std::sync::Arc<NativeTexturePayload>>,
    pub native_rgba_enabled: bool,
}

impl TextureAsset {
    /// A sampled material asset with one 2D image, distinct from a typed Free Graph
    /// image or a scalar animation array (sample those through an explicit Slice).
    pub fn is_material_texture_2d(&self) -> bool {
        self.graph_texture.is_none() && self.scalar.as_ref().is_none_or(|image| !image.array)
    }

    /// Only scalar KTX2 arrays have a slice-addressable descriptor in the material pool.
    /// A one-layer array is not interchangeable with a non-array 2D asset.
    pub fn is_material_texture_2d_array(&self) -> bool {
        self.graph_texture.is_none()
            && self.scalar.as_ref().is_some_and(|image| {
                image.array
                    && image.layers > 0
                    && matches!(
                        image.format,
                        wgpu::TextureFormat::R8Unorm | wgpu::TextureFormat::R16Unorm
                    )
            })
    }

    pub fn matches_material_texture_shape(&self, is_array: bool) -> bool {
        if is_array {
            self.is_material_texture_2d_array()
        } else {
            self.is_material_texture_2d()
        }
    }

    pub fn grass_mode(&self) -> Option<GrassMode> {
        match &self.grass {
            Some(GrassPart::Primary(mode, _)) => Some(*mode),
            _ => None,
        }
    }

    pub fn grass_companion(&self) -> Option<&TextureAsset> {
        match &self.grass {
            Some(GrassPart::Primary(_, a)) => Some(a),
            _ => None,
        }
    }

    pub fn is_grass_plane(&self) -> bool {
        self.grass.is_some()
    }

    pub fn with_grass_pair(
        mut self,
        mode: GrassMode,
        mut second: TextureAsset,
    ) -> Result<Self, &'static str> {
        let p = self.native.as_ref().ok_or("missing GrassGA primary")?;
        p.validate()?;
        let (w, h) = p.base_extent();
        let n = p.mips.len();
        if self.grass.is_some()
            || second.grass.is_some()
            || !p.srgb
            || n > (u32::BITS - w.max(h).leading_zeros()) as usize
        {
            return Err("invalid GrassGA primary");
        }
        let ok = match mode {
            GrassMode::Ga12 => {
                p.format == NativeTextureFormat::Bc1
                    && second.native.as_ref().is_some_and(|s| {
                        !s.srgb
                            && s.format == NativeTextureFormat::Bc5
                            && s.validate().is_ok()
                            && s.base_extent() == (w, h)
                            && s.mips.len() == n
                    })
            }
            GrassMode::Ga24 => {
                p.format == NativeTextureFormat::Bc7
                    && second.scalar.as_ref().is_some_and(|s| {
                        s.format == wgpu::TextureFormat::R16Unorm
                            && (s.width, s.height) == (w, h)
                            && !s.array
                            && s.layers == 1
                            && s.levels.len() == n
                    })
            }
        };
        if !ok {
            return Err("incompatible GrassGA planes");
        }
        second.name = format!("@grass-companion/{}", self.name);
        second.grass = Some(GrassPart::Companion(crate::next_asset_generation()));
        second.native_rgba_enabled = false;
        self.grass = Some(GrassPart::Primary(mode, std::sync::Arc::new(second)));
        self.native_rgba_enabled = false;
        Ok(self)
    }

    pub fn with_grass_preview(mut self, decoder: fn(&TextureAsset) -> TexturePixels) -> Self {
        self.grass_preview = Some(decoder);
        self
    }

    pub fn from_graph_texture(name: String, data: crate::graph_texture::GraphTexture) -> Self {
        Self {
            name,
            grass: None,
            grass_preview: None,
            graph_texture: Some(std::sync::Arc::new(data)),
            scalar: None,
            pixels: Default::default(),
            decode: None,
            hdr_fallback: None,
            native: None,
            native_rgba_enabled: false,
        }
    }
    pub fn from_scalar(name: String, data: crate::scalar_texture::ScalarTexture) -> Self {
        Self {
            name,
            grass: None,
            grass_preview: None,
            graph_texture: None,
            scalar: Some(std::sync::Arc::new(data)),
            pixels: Default::default(),
            decode: None,
            hdr_fallback: None,
            native: None,
            native_rgba_enabled: false,
        }
    }

    pub fn encoded(
        name: String,
        payload: NativeTexturePayload,
        decode: fn(&NativeTexturePayload) -> TexturePixels,
    ) -> Result<Self, &'static str> {
        payload.validate()?;
        Ok(Self {
            name,
            pixels: Default::default(),
            grass: None,
            grass_preview: None,
            graph_texture: None,
            scalar: None,
            decode: Some(decode),
            hdr_fallback: None,
            native: Some(std::sync::Arc::new(payload)),
            native_rgba_enabled: true,
        })
    }

    pub fn with_hdr_fallback(
        mut self,
        decoder: fn(&NativeTexturePayload) -> NativeTexturePayload,
    ) -> Self {
        self.hdr_fallback = Some(decoder);
        self
    }

    pub fn has_cpu_pixels(&self) -> bool {
        self.pixels.get().is_some()
    }

    pub fn from_rgba(name: String, rgba: &[u8], w: u32, h: u32) -> Self {
        let base = TextureLibrary::resized(rgba, w, h);
        let mips = gen_mip_chain(&base);
        Self::decoded(name, base, mips, true)
    }

    fn decoded(name: String, rgba: Vec<u8>, mips: Vec<Vec<u8>>, native_rgba_enabled: bool) -> Self {
        Self {
            name,
            pixels: std::sync::Arc::new(TexturePixels { rgba, mips }.into()),
            grass: None,
            grass_preview: None,
            graph_texture: None,
            scalar: None,
            decode: None,
            hdr_fallback: None,
            native: None,
            native_rgba_enabled,
        }
    }
}

impl std::ops::Deref for TextureAsset {
    type Target = TexturePixels;
    fn deref(&self) -> &Self::Target {
        self.pixels.get_or_init(|| {
            if let Some(decode) = self.grass_preview {
                return decode(self);
            }
            if let Some(data) = &self.graph_texture {
                let rgba = TextureLibrary::resized(
                    &data.preview_rgba8(),
                    data.size.width,
                    data.size.height,
                );
                let mips = gen_mip_chain(&rgba);
                return TexturePixels { rgba, mips };
            }
            if let Some(data) = &self.scalar {
                let rgba = TextureLibrary::resized(&data.preview_rgba8(), data.width, data.height);
                let mips = gen_mip_chain(&rgba);
                return TexturePixels { rgba, mips };
            }
            let decode = self.decode.expect("encoded texture decoder");
            decode(self.native.as_deref().expect("encoded texture payload"))
        })
    }
}

/// Библиотека текстур: слой текстурного массива = индекс + 1 (0 — белый).
/// Clone — для правки из редактора (импорт: `Arc::make_mut` в мире).
/// Поколения слоёв (этап 15c): каждое новое содержимое слоя — push в свежую
/// библиотеку (новая сцена) или replace_layer (реимпорт) — получает
/// глобально-уникальное значение ([`crate::next_asset_generation`]); рендер
/// перезаливает слой при несовпадении с кэшем, и библиотека новой сцены
/// никогда не маскируется под кэш прошлой.
#[derive(Clone, Default)]
pub struct TextureLibrary {
    grass_ids: std::collections::BTreeMap<usize, u32>,
    /// Free-only native images have no material ID, descriptor slot or indexed RGBA copy.
    graph_only: std::collections::BTreeMap<String, (TextureAsset, u64)>,
    assets: Vec<TextureAsset>,
    generations: Vec<u64>,
    vacant: std::collections::BTreeSet<usize>,
    /// Bounded COW journal of per-layer content changes for GPU uploads.
    gpu_change_log: Vec<(u64, usize)>,
}

/// Имя синтетического слоя «текстура потеряна» (маджента-шахматка).
pub const MISSING_TEXTURE_NAME: &str = "engine:missing";
/// Слой «текстура потеряна» — всегда 1: сидируется конструктором сразу за
/// белым «нет текстуры» (0). Сюда резолвятся ссылки с путём, которого нет
/// в библиотеке (файл удалён/не читается) — потеря видна в кадре, как
/// missing-texture в Source/UE. Для data-карт (normal/MR/height) шахматка
/// даёт намеренно мусорное освещение — потеря должна кричать.
pub const MISSING_TEXTURE_LAYER: u32 = 1;

impl TextureLibrary {
    const MAX_GPU_CHANGES: usize = 2048;

    fn mark_gpu_dirty(&mut self, index: usize) {
        if self.gpu_change_log.len() >= Self::MAX_GPU_CHANGES {
            self.gpu_change_log.drain(..Self::MAX_GPU_CHANGES / 2);
        }
        self.gpu_change_log
            .push((crate::next_asset_generation(), index));
    }

    pub(crate) fn gpu_change_sequence(&self) -> u64 {
        self.gpu_change_log.last().map_or(0, |event| event.0)
    }

    pub(crate) fn gpu_changes_since(&self, revision: u64) -> Option<&[(u64, usize)]> {
        let index = self
            .gpu_change_log
            .iter()
            .position(|(generation, _)| *generation == revision)?;
        Some(&self.gpu_change_log[index + 1..])
    }

    /// Библиотека со слоем 0 (белый, «нет текстуры») и слоем 1
    /// ([`MISSING_TEXTURE_LAYER`], маджента-шахматка) — ссылка без файла
    /// резолвится в неё.
    pub fn with_white_layer() -> Self {
        // Шахматка 8×8 ячеек (как missing-texture Source).
        let side = TEXTURE_SIZE as usize;
        let cell = side / 8;
        let mut missing = vec![0u8; side * side * 4];
        for y in 0..side {
            for x in 0..side {
                let (r, g, b) = if ((x / cell) + (y / cell)) % 2 == 0 {
                    (255, 0, 255)
                } else {
                    (32, 32, 32)
                };
                let i = (y * side + x) * 4;
                missing[i] = r;
                missing[i + 1] = g;
                missing[i + 2] = b;
                missing[i + 3] = 255;
            }
        }
        let white = vec![255; (TEXTURE_SIZE * TEXTURE_SIZE * 4) as usize];
        let missing_mips = gen_mip_chain(&missing);
        let mut library = Self {
            grass_ids: Default::default(),
            graph_only: Default::default(),
            assets: vec![
                TextureAsset::decoded("white".into(), white.clone(), gen_mip_chain(&white), false),
                TextureAsset::decoded(MISSING_TEXTURE_NAME.into(), missing, missing_mips, false),
            ],
            vacant: Default::default(),
            generations: vec![
                crate::next_asset_generation(),
                crate::next_asset_generation(),
            ],
            gpu_change_log: Vec::new(),
        };
        library.mark_gpu_dirty(0);
        library.mark_gpu_dirty(1);
        library
    }

    /// Добавляет текстуру (RGBA8 любого размера) с nearest-ресемплингом до
    /// квадратной [`TEXTURE_SIZE`]. Возвращает номер слоя для материала.
    pub fn push(&mut self, name: String, rgba: &[u8], w: u32, h: u32) -> u32 {
        let resized = Self::resized(rgba, w, h);
        let mips = gen_mip_chain(&resized);
        self.push_base(name, resized, mips)
    }

    /// Добавляет текстуру с готовой мип-цепочкой (импорт: уровни из `.gtex`).
    /// Цепочка не полная/не того размера — догенерируется box'ом.
    pub fn push_mips(
        &mut self,
        name: String,
        rgba: &[u8],
        w: u32,
        h: u32,
        mips: &[(u32, u32, Vec<u8>)],
    ) -> u32 {
        let resized = Self::resized(rgba, w, h);
        let (base, chain) = resized_with_mips(resized, mips);
        self.push_base(name, base, chain)
    }

    /// Путь (ключ) текстуры по слою библиотеки: None — слой вне диапазона.
    /// Служебные слои (0 — белый, 1 — missing) дают имена «white»/
    /// «engine:missing» — фильтрует вызывающий.
    pub fn name_of_layer(&self, layer: u32) -> Option<&str> {
        self.assets.get(layer as usize).map(|a| a.name.as_str())
    }

    /// Замена содержимого слоя на месте (этап 15c, реимпорт): слой и имя
    /// стабильны — материалы не ремапятся, рендер перезаливает слой по
    /// новому поколению. false — индекс вне библиотеки.
    pub fn replace_layer(&mut self, index: usize, rgba: &[u8], w: u32, h: u32) -> bool {
        self.replace_layer_mips(index, rgba, w, h, &[])
    }

    /// То же с готовой мип-цепочкой (реимпорт импортной текстуры).
    pub fn replace_layer_mips(
        &mut self,
        index: usize,
        rgba: &[u8],
        w: u32,
        h: u32,
        mips: &[(u32, u32, Vec<u8>)],
    ) -> bool {
        if self.vacant.contains(&index) {
            return false;
        }
        let Some(asset) = self.assets.get_mut(index) else {
            return false;
        };
        if asset.is_grass_plane() {
            return false;
        }
        let resized = Self::resized(rgba, w, h);
        let (base, chain) = resized_with_mips(resized, mips);
        *asset = TextureAsset::decoded(asset.name.clone(), base, chain, asset.native_rgba_enabled);
        if let Some(g) = self.generations.get_mut(index) {
            *g = crate::next_asset_generation();
        }
        self.mark_gpu_dirty(index);
        true
    }

    /// Set/revoke the original encoded payload without changing the logical
    /// texture ID. A changed native format invalidates physical residency.
    pub fn set_native_texture(
        &mut self,
        layer: u32,
        native: Option<NativeTexturePayload>,
    ) -> Result<(), &'static str> {
        if self.vacant.contains(&(layer as usize)) {
            return Err("retired texture layer");
        }
        if let Some(ref payload) = native {
            payload.validate()?;
        }
        let asset = self
            .assets
            .get_mut(layer as usize)
            .ok_or("invalid texture layer")?;
        if asset.is_grass_plane() {
            return Err("replace a GrassGA asset as a whole");
        }
        if asset.decode.is_some() {
            if native.is_none() {
                let _ = &asset.rgba;
                asset.decode = None;
            } else {
                asset.pixels = Default::default();
            }
        }
        asset.native = native.map(std::sync::Arc::new);
        self.generations[layer as usize] = crate::next_asset_generation();
        self.mark_gpu_dirty(layer as usize);
        Ok(())
    }

    /// Opt out of native RGBA8 residency for consumers that explicitly need
    /// the compatibility array (and for fallback-path regression tests).
    pub fn set_native_rgba_enabled(&mut self, layer: u32, enabled: bool) -> bool {
        let index = layer as usize;
        if self.vacant.contains(&index) {
            return false;
        }
        let Some(asset) = self.assets.get_mut(index) else {
            return false;
        };
        if asset.is_grass_plane() {
            return false;
        }
        if asset.native_rgba_enabled != enabled {
            asset.native_rgba_enabled = enabled;
            self.generations[index] = crate::next_asset_generation();
            self.mark_gpu_dirty(index);
        }
        true
    }

    fn push_base(&mut self, name: String, base: Vec<u8>, mips: Vec<Vec<u8>>) -> u32 {
        self.push_asset(TextureAsset::decoded(name, base, mips, true))
    }

    pub fn replace_asset(&mut self, index: usize, asset: TextureAsset) -> bool {
        if index >= self.assets.len() || self.vacant.contains(&index) {
            return false;
        }
        if matches!(self.assets[index].grass, Some(GrassPart::Companion(_)))
            || matches!(asset.grass, Some(GrassPart::Companion(_)))
        {
            return false;
        }
        let secondary = asset.grass_companion().cloned();
        let old = self.grass_ids.remove(&index);
        self.replace_one(index, asset);
        if let Some(s) = secondary {
            let id = if let Some(id) = old {
                self.replace_one(id as usize, s);
                id
            } else {
                self.push_one(s)
            };
            self.grass_ids.insert(index, id);
        } else if let Some(id) = old {
            self.retire_one(id as usize);
        }
        true
    }

    fn replace_one(&mut self, index: usize, asset: TextureAsset) {
        self.assets[index] = asset;
        self.generations[index] = crate::next_asset_generation();
        self.mark_gpu_dirty(index);
    }

    fn retire_one(&mut self, index: usize) {
        self.replace_one(
            index,
            TextureAsset::decoded(format!("@retired/{index}"), Vec::new(), Vec::new(), false),
        );
        self.vacant.insert(index);
    }

    pub fn grass_binding(&self, primary: usize) -> Option<(GrassMode, u32)> {
        let asset = self.assets.get(primary)?;
        let mode = asset.grass_mode()?;
        let companion = *self.grass_ids.get(&primary)?;
        let GrassPart::Companion(expected) = asset.grass_companion()?.grass.as_ref()? else {
            return None;
        };
        match self.assets.get(companion as usize)?.grass.as_ref() {
            Some(GrassPart::Companion(actual)) if actual == expected => Some((mode, companion)),
            _ => None,
        }
    }

    /// Named lookup for the Free Graph binding, including assets shared with materials.
    pub fn graph_asset(&self, name: &str) -> Option<(&TextureAsset, u64)> {
        self.graph_only
            .get(name)
            .map(|(asset, generation)| (asset, *generation))
            .or_else(|| {
                self.id_of(name)
                    .map(|id| (self.asset(id as usize), self.generation(id as usize)))
            })
    }

    pub fn graph_only_names(&self) -> impl Iterator<Item = &str> {
        self.graph_only.keys().map(String::as_str)
    }

    /// Keep a typed KTX2 outside the 2D material descriptor namespace. Existing
    /// ordinary float-image sources retain their original library semantics.
    pub fn set_graph_asset(&mut self, asset: TextureAsset) {
        if let Some(id) = self.id_of(&asset.name) {
            self.replace_asset(id as usize, asset);
        } else if asset.graph_texture.is_some() {
            self.graph_only
                .insert(asset.name.clone(), (asset, crate::next_asset_generation()));
        } else {
            self.push_asset(asset);
        }
    }

    pub fn push_asset(&mut self, asset: TextureAsset) -> u32 {
        let secondary = asset.grass_companion().cloned();
        let id = self.push_one(asset);
        if let Some(s) = secondary {
            let sid = self.push_one(s);
            self.grass_ids.insert(id as usize, sid);
        }
        id
    }

    fn push_one(&mut self, asset: TextureAsset) -> u32 {
        // Explicit legacy material requests can obtain the usual preview from
        // the same Arc-backed source; this is never a native integer/3D Surface binding.
        self.graph_only.remove(&asset.name);
        let generation = crate::next_asset_generation();
        let index = if let Some(index) = self.vacant.pop_first() {
            self.assets[index] = asset;
            self.generations[index] = generation;
            index
        } else {
            self.assets.push(asset);
            self.generations.push(generation);
            self.assets.len() - 1
        };
        self.mark_gpu_dirty(index);
        index as u32
    }

    /// Слияние чужой библиотеки (мультисцена, аддитивная загрузка): слои,
    /// отсутствующие у self по имени, клонируются в конец (базовый уровень
    /// уже ресемплен до [`TEXTURE_SIZE`]² у источника); возвращает таблицу
    /// old_layer → new_layer для ремапа материалов и декалей.
    pub fn merge_from(&mut self, other: &TextureLibrary) -> Vec<u32> {
        let mut remap = vec![0u32; other.assets.len()];
        for (i, asset) in other.assets.iter().enumerate() {
            if other.vacant.contains(&i) || matches!(asset.grass, Some(GrassPart::Companion(_))) {
                continue;
            }
            remap[i] = self
                .id_of(&asset.name)
                .unwrap_or_else(|| self.push_asset(asset.clone()));
        }
        for (&primary, &secondary) in &other.grass_ids {
            if let Some((_, local)) = self.grass_binding(remap[primary] as usize) {
                remap[secondary as usize] = local;
            }
        }
        for (name, (asset, _)) in &other.graph_only {
            if self.graph_asset(name).is_none() {
                self.set_graph_asset(asset.clone());
            }
        }
        remap
    }

    /// Retire only unreferenced layers. The CPU pixel/mip allocations are
    /// freed immediately; the GPU layer is reused or the array shrinks when
    /// trailing holes disappear. Layer numbers of surviving assets stay stable.
    pub fn retire_unused(
        &mut self,
        live: &std::collections::BTreeSet<u32>,
        protected: &std::collections::BTreeSet<String>,
    ) -> usize {
        let before = self.graph_only.len();
        self.graph_only.retain(|name, _| protected.contains(name));
        let mut count = before - self.graph_only.len();
        let secondaries: std::collections::BTreeSet<u32> = self
            .grass_ids
            .iter()
            .filter(|(p, _)| {
                live.contains(&(**p as u32)) || protected.contains(&self.assets[**p].name)
            })
            .map(|(_, s)| *s)
            .collect();
        for i in 2..self.assets.len() {
            if self.vacant.contains(&i)
                || secondaries.contains(&(i as u32))
                || live.contains(&(i as u32))
                || protected.contains(&self.assets[i].name)
            {
                continue;
            }
            self.grass_ids.remove(&i);
            self.retire_one(i);
            count += 1;
        }
        while self.assets.len() > 2 && self.vacant.remove(&(self.assets.len() - 1)) {
            self.assets.pop();
            self.generations.pop();
        }
        count
    }

    /// Ресемплинг до [`TEXTURE_SIZE`]² (nearest), если размер иной.
    fn resized(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
        assert_eq!(w as usize * h as usize * 4, rgba.len(), "rgba размер");
        if w == TEXTURE_SIZE && h == TEXTURE_SIZE {
            rgba.to_vec()
        } else {
            resample_nearest(rgba, w, h, TEXTURE_SIZE, TEXTURE_SIZE)
        }
    }

    pub fn len(&self) -> usize {
        self.assets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }

    /// Пиксели слоя-записи (индексация как в библиотеке, слой = индекс).
    pub fn asset(&self, index: usize) -> &TextureAsset {
        if self.vacant.contains(&index) {
            &self.assets[0]
        } else {
            &self.assets[index]
        }
    }

    /// Поколение слоя (растёт при replace_layer; 0 — залит push'ем).
    pub fn generation(&self, index: usize) -> u64 {
        self.generations.get(index).copied().unwrap_or(0)
    }

    /// Resolve only a live material ID of the authored shape. Unlike asset(),
    /// a hole is not a request for the white default, even if its generation is nonzero.
    pub fn material_shape_generation(&self, id: u32, is_array: bool) -> Option<u64> {
        let index = id as usize;
        let asset = self.assets.get(index)?;
        let generation = self.generation(index);
        (!self.vacant.contains(&index)
            && generation != 0
            && asset.matches_material_texture_shape(is_array))
        .then_some(generation)
    }

    /// Имя по слою материала (0 = белый «нет текстуры»).
    pub fn name_of(&self, layer: u32) -> &str {
        self.assets
            .get(layer as usize)
            .map(|a| a.name.as_str())
            .unwrap_or("white")
    }

    /// Слой по имени сцены; None — имя неизвестно.
    pub fn id_of(&self, name: &str) -> Option<u32> {
        self.assets
            .iter()
            .enumerate()
            .find(|(i, a)| !self.vacant.contains(i) && a.name == name)
            .map(|(i, _)| i as u32)
    }
}

/// Nearest-ресемплинг RGBA8 (без зависимостей; для альбедо-текстур
/// редактора качества достаточно).
fn resample_nearest(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((dw * dh * 4) as usize);
    for y in 0..dh {
        let sy = (y * sh / dh).min(sh - 1);
        for x in 0..dw {
            let sx = (x * sw / dw).min(sw - 1);
            let s = ((sy * sw + sx) * 4) as usize;
            out.extend_from_slice(&src[s..s + 4]);
        }
    }
    out
}

/// Мип-цепочка ниже базового уровня: box-фильтр 2×2 по байтам sRGB
/// (импортные текстуры приезжают с готовой, отфильтрованной по настройкам).
fn gen_mip_chain(base: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::with_capacity(SUB_MIP_COUNT);
    let (mut w, mut h, mut data) = (TEXTURE_SIZE, TEXTURE_SIZE, base.to_vec());
    for _ in 0..SUB_MIP_COUNT {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut down = vec![0u8; (nw * nh * 4) as usize];
        for y in 0..nh {
            for x in 0..nw {
                for k in 0..4 {
                    let mut acc = 0u32;
                    for dy in 0..2 {
                        for dx in 0..2 {
                            let sx = (x * 2 + dx).min(w - 1);
                            let sy = (y * 2 + dy).min(h - 1);
                            acc += data[((sy * w + sx) * 4 + k) as usize] as u32;
                        }
                    }
                    down[((y * nw + x) * 4 + k) as usize] = (acc / 4) as u8;
                }
            }
        }
        out.push(down.clone());
        (w, h, data) = (nw, nh, down);
    }
    out
}

/// База + цепочка: готовые уровни `.gtex` принимаются, только если их ровно
/// [`SUB_MIP_COUNT`] и размеры половинятся от [`TEXTURE_SIZE`]²; иначе
/// цепочка генерируется box'ом.
fn resized_with_mips(base: Vec<u8>, mips: &[(u32, u32, Vec<u8>)]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let ok = mips.len() == SUB_MIP_COUNT
        && mips.iter().enumerate().all(|(i, (w, h, data))| {
            *w == TEXTURE_SIZE >> (i + 1)
                && *h == TEXTURE_SIZE >> (i + 1)
                && data.len() == (w * h * 4) as usize
        });
    if ok {
        (base, mips.iter().map(|(_, _, d)| d.clone()).collect())
    } else {
        let chain = gen_mip_chain(&base);
        (base, chain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Слой 0 — белый, слой 1 — «missing» (шахматка); push возвращает слои
    /// по порядку; id_of/name_of согласованы.
    #[test]
    fn library_layers_are_stable() {
        let mut lib = TextureLibrary::with_white_layer();
        assert_eq!(lib.len(), 2, "белый + missing сидируются конструктором");
        assert_eq!(lib.name_of(0), "white");
        assert_eq!(
            lib.name_of(super::MISSING_TEXTURE_LAYER),
            super::MISSING_TEXTURE_NAME
        );

        // 1×1 красная текстура → ресемплинг до 512² слоя 2.
        let red = [255u8, 0, 0, 255];
        let layer = lib.push("red".into(), &red, 1, 1);
        assert_eq!(layer, 2, "первый пользовательский слой = 2");
        assert_eq!(lib.id_of("red"), Some(2));
        assert_eq!(lib.name_of(2), "red");
        assert_eq!(lib.id_of("нет"), None);

        let pixels = lib.asset(0).rgba.len();
        assert_eq!(pixels, (TEXTURE_SIZE * TEXTURE_SIZE * 4) as usize);
        // Слой missing: шахматка, первая ячейка — маджента.
        assert_eq!(
            &lib.asset(super::MISSING_TEXTURE_LAYER as usize).rgba[..4],
            &[255, 0, 255, 255]
        );
        // Красный растянут: первая пиксельная четвёрка красная.
        assert_eq!(&lib.asset(2).rgba[..4], &[255, 0, 0, 255]);
    }

    /// Ресемплинг: апскейл 1×1 → 2×2 дублирует пиксель.
    #[test]
    fn resample_nearest_scales() {
        let out = resample_nearest(&[1, 2, 3, 255], 1, 1, 2, 2);
        assert_eq!(out, vec![1u8, 2, 3, 255].repeat(4));
    }

    /// replace_layer (этап 15c): слой и имя стабильны, пиксели обновлены,
    /// поколение слоя выросло; вне библиотеки — false.
    #[test]
    fn replace_layer_bumps_generation() {
        let mut lib = TextureLibrary::with_white_layer();
        let red = [255u8, 0, 0, 255];
        let layer = lib.push("red".into(), &red, 1, 1);
        let gen0 = lib.generation(layer as usize);

        let green = [0u8, 255, 0, 255];
        assert!(lib.replace_layer(layer as usize, &green, 1, 1), "замена");
        assert_eq!(lib.name_of(layer), "red", "имя не тронуто");
        assert!(lib.generation(layer as usize) > gen0, "поколение выросло");
        assert_eq!(&lib.asset(layer as usize).rgba[..4], &[0, 255, 0, 255]);
        assert!(!lib.replace_layer(999, &green, 1, 1), "вне библиотеки");
    }
}

#[cfg(test)]
mod alife_residency_tests {
    use super::*;
    #[test]
    fn released_texture_layers_are_reused_and_tail_shrinks() {
        let mut lib = TextureLibrary::with_white_layer();
        let a = lib.push("a".into(), &[255; 4], 1, 1);
        let b = lib.push("b".into(), &[255; 4], 1, 1);
        let c = lib.push("c".into(), &[255; 4], 1, 1);
        let live = std::collections::BTreeSet::from([b]);
        assert_eq!(lib.retire_unused(&live, &Default::default()), 2);
        assert_eq!(lib.len(), c as usize);
        assert_eq!(lib.id_of("a"), None);
        assert_eq!(lib.id_of("b"), Some(b));
        assert_eq!(lib.push("d".into(), &[127; 4], 1, 1), a);
        assert_eq!(lib.id_of("b"), Some(b));
    }
}
