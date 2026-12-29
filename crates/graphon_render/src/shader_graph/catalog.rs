use super::*;
use std::borrow::Cow;

/// Порт «sampler» текстурных нод: принимает SamplerState. Пустой дефолт —
/// «не подключён»: эмиссия берёт легаси-сэмплер ноды (material_sampler /
/// material_sampler_clamp по флагу clamp).
fn texture_asset_port_val() -> SgPortVal {
    SgPortVal {
        name: "texture".into(),
        ty: SgType::TextureAsset2D,
        default: String::new(),
    }
}

fn sampler_port_val() -> SgPortVal {
    SgPortVal {
        name: "sampler".into(),
        ty: SgType::SamplerState,
        default: String::new(),
    }
}

/// Порты мип-режима текстурной ноды (Standard — без дополнительных;
/// Lod — явный уровень, Bias — сдвиг автоматики, Gradient — свои ddx/ddy).
fn mip_extra_ports(mip: SgMipMode, ports: &mut Vec<SgPortVal>) {
    match mip {
        SgMipMode::Standard => {}
        SgMipMode::Lod => ports.push(SgPortVal {
            name: "lod".into(),
            ty: SgType::Scalar,
            default: "0.0".into(),
        }),
        SgMipMode::Bias => ports.push(SgPortVal {
            name: "bias".into(),
            ty: SgType::Scalar,
            default: "0.0".into(),
        }),
        SgMipMode::Gradient => {
            ports.push(SgPortVal {
                name: "ddx".into(),
                ty: SgType::Vec2,
                default: "vec2f(0.0)".into(),
            });
            ports.push(SgPortVal {
                name: "ddy".into(),
                ty: SgType::Vec2,
                default: "vec2f(0.0)".into(),
            });
        }
    }
}

/// Встроенная выборка по мип-режиму ноды: Standard — textureSample,
/// Lod — textureSampleLevel (единственный легальный в vertex-стадии),
/// Bias — textureSampleBias, Gradient — textureSampleGrad. Порядок аргументов
/// Node literals use the same float ports as the rest of the graph; RGBA and bool
/// retain their arity/type. Reject non-finite values rather than emitting bad WGSL.
pub(super) fn literal_value_expr(value: &SgParamValue) -> Option<String> {
    let vector = |values: &[f32]| {
        values.iter().all(|v| v.is_finite()).then(|| {
            format!(
                "vec{}f({})",
                values.len(),
                values
                    .iter()
                    .copied()
                    .map(fmt_f32)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
    };
    match value {
        SgParamValue::Scalar(value) => value.is_finite().then(|| fmt_f32(*value)),
        SgParamValue::Int(value) => Some(fmt_f32(value.0 as f32)),
        SgParamValue::Bool(value) => Some(value.to_string()),
        SgParamValue::Vec2(value) => vector(value),
        SgParamValue::Vec3(value) => vector(value),
        SgParamValue::Color(value) => vector(value),
        SgParamValue::Texture(_) => None,
    }
}

/// WGSL для texture_2d_array: (tex, sampler, uv, array_index, level/bias/ddx…).
/// `extra` — порты мип-режима (хвост inputs() после «sampler»): [lod] |
/// [bias] | [ddx, ddy]; при Standard пуст.
pub(crate) fn tex_sample(
    tex: &str,
    smp: &str,
    uv: &str,
    layer: &str,
    mip: SgMipMode,
    extra: &[String],
) -> String {
    match mip {
        SgMipMode::Standard => format!("textureSample({tex}, {smp}, {uv}, {layer})"),
        SgMipMode::Lod => format!(
            "textureSampleLevel({tex}, {smp}, {uv}, {layer}, {})",
            extra[0]
        ),
        SgMipMode::Bias => format!(
            "textureSampleBias({tex}, {smp}, {uv}, {layer}, {})",
            extra[0]
        ),
        SgMipMode::Gradient => format!(
            "textureSampleGrad({tex}, {smp}, {uv}, {layer}, {}, {})",
            extra[0], extra[1]
        ),
    }
}

/// Суффикс выходного порта цветового текстурника (SG46c): 0 rgb, 1 a,
/// 2 rgba (vec4 без суффикса), 3/4/5 — r/g/b. Пины за пределами таблицы
/// не существуют: viewer и кодоген перечисляют выходы по static_outputs.
pub(crate) fn tex_out(sample: &str, out: usize) -> String {
    match out {
        0 => format!("{sample}.rgb"),
        1 => format!("{sample}.a"),
        2 => sample.to_string(),
        n => format!("{sample}.{}", ["r", "g", "b"][(n - 3).min(2)]),
    }
}

/// Emit the established helper call so typed native lowering sees the role binding.
pub(crate) fn triplanar_sample(
    texture: &str,
    sampler: &str,
    layer: &str,
    mip: SgMipMode,
    inputs: &[String],
) -> String {
    let (helper, extra) = match mip {
        SgMipMode::Standard => ("sg_triplanar", String::new()),
        SgMipMode::Lod => ("sg_triplanar_lod", format!(", {}", inputs[5])),
        SgMipMode::Bias => ("sg_triplanar_bias", format!(", {}", inputs[5])),
        SgMipMode::Gradient => (
            "sg_triplanar_grad",
            format!(", {}, {}", inputs[5], inputs[6]),
        ),
    };
    format!(
        "{helper}({texture}, {sampler}, {layer}, {}, {}, {}, {}{extra})",
        inputs[0], inputs[1], inputs[2], inputs[3]
    )
}

/// Выходы цветового текстурника (SG46c): rgb, a, rgba, r, g, b. Порядок
/// важен — индексы 0/1 (rgb/a) исторические, рёбра старых графов целы.
/// Каждый пин перевычисляет сэмпл (emit_body эмитит let на каждый выход) —
/// идиома кодогена; апгрейд — общий temp через CSE в emit_body.
const TEX_OUTS: &[SgType] = &[
    SgType::Vec3,
    SgType::Scalar,
    SgType::Vec4,
    SgType::Scalar,
    SgType::Scalar,
    SgType::Scalar,
];

impl SgNodeKind {
    /// Optional Texture2D reference follows the legacy inputs in every mip mode.
    pub fn texture_asset_input(&self) -> Option<usize> {
        if matches!(self, Self::Spom) {
            return Some(0);
        }
        if !matches!(
            self,
            Self::SampleTexture { .. }
                | Self::NormalFromHeight { .. }
                | Self::TriplanarTexture { .. }
                | Self::TriplanarBaked { .. }
        ) {
            return None;
        }
        Some(self.inputs().len() - 1)
    }

    /// Sampler priority for triplanar projections without a parameter preset.
    pub(crate) fn triplanar_sampler<'a>(&self, input: &'a str) -> &'a str {
        if !input.is_empty() {
            return input;
        }
        if let Some(hint) = self.texture_sampler_hint() {
            return hint.preset_name().unwrap_or("material_sampler");
        }
        match self {
            Self::TriplanarTexture { clamp: true, .. }
            | Self::TriplanarBaked { clamp: true, .. } => "material_sampler_clamp",
            _ => "material_sampler",
        }
    }

    /// Хинт сэмплинга константных текстур (SG28b); у прочих нод — None.
    pub fn texture_sampler_hint(&self) -> Option<SgSamplerHint> {
        match self {
            SgNodeKind::ConstantTexture { sampler, .. }
            | SgNodeKind::BakedTexture { sampler, .. }
            | SgNodeKind::TriplanarTexture { sampler, .. }
            | SgNodeKind::TriplanarBaked { sampler, .. } => *sampler,
            _ => None,
        }
    }

    /// Мип-режим текстурной ноды (Standard у нод без поля mip).
    pub fn mip_mode(&self) -> SgMipMode {
        match self {
            SgNodeKind::SampleImage { mip, .. } => *mip,
            SgNodeKind::SampleTexture { mip, .. }
            | SgNodeKind::SampleTextureArray { mip }
            | SgNodeKind::SampleTextureLayer { mip }
            | SgNodeKind::ConstantTexture { mip, .. }
            | SgNodeKind::BakedTexture { mip, .. }
            | SgNodeKind::SampleNormal { mip }
            | SgNodeKind::NormalFromHeight { mip }
            | SgNodeKind::ParamTexture { mip, .. }
            | SgNodeKind::TriplanarTexture { mip, .. }
            | SgNodeKind::TriplanarBaked { mip, .. } => *mip,
            _ => SgMipMode::Standard,
        }
    }

    /// Мутабельный доступ к мип-режиму текстурной ноды (инлайн-редактор
    /// на теле ноды); None у нод без поля mip.
    pub fn mip_mode_mut(&mut self) -> Option<&mut SgMipMode> {
        match self {
            SgNodeKind::SampleImage { mip, .. } => Some(mip),
            SgNodeKind::SampleTexture { mip, .. }
            | SgNodeKind::SampleTextureArray { mip }
            | SgNodeKind::SampleTextureLayer { mip }
            | SgNodeKind::ConstantTexture { mip, .. }
            | SgNodeKind::BakedTexture { mip, .. }
            | SgNodeKind::SampleNormal { mip }
            | SgNodeKind::NormalFromHeight { mip }
            | SgNodeKind::ParamTexture { mip, .. }
            | SgNodeKind::TriplanarTexture { mip, .. }
            | SgNodeKind::TriplanarBaked { mip, .. } => Some(mip),
            _ => None,
        }
    }

    /// Тип выборки текстурной ноды (SG46e; Default у нод без поля ty).
    /// Normal — выборка из data-массива + распаковка нормали: во входах
    /// vs-функции нет ни data-слоя, ни geom_n/in.tangent — в vertex-стадии
    /// недопустимо даже с мип-режимом LOD.
    pub fn tex_type(&self) -> SgTexType {
        match self {
            SgNodeKind::SampleTexture { ty, .. }
            | SgNodeKind::ConstantTexture { ty, .. }
            | SgNodeKind::BakedTexture { ty, .. } => *ty,
            _ => SgTexType::Default,
        }
    }

    /// Пространство выходной нормали (Tangent у нод без поля space).
    pub fn normal_space(&self) -> SgNormalSpace {
        match self {
            SgNodeKind::SampleTexture { space, .. }
            | SgNodeKind::ConstantTexture { space, .. }
            | SgNodeKind::BakedTexture { space, .. } => *space,
            _ => SgNormalSpace::Tangent,
        }
    }

    pub(crate) fn uses_surface_frame(&self) -> bool {
        matches!(
            self,
            Self::TangentWorld | Self::BitangentWorld | Self::TangentNormalToWorld
        ) || (self.tex_type() == SgTexType::Normal
            && matches!(
                self.normal_space(),
                SgNormalSpace::World | SgNormalSpace::View
            ))
    }

    /// Мутабельный доступ к типу выборки (инлайн-редактор на теле ноды).
    pub fn tex_type_mut(&mut self) -> Option<&mut SgTexType> {
        match self {
            SgNodeKind::SampleTexture { ty, .. }
            | SgNodeKind::ConstantTexture { ty, .. }
            | SgNodeKind::BakedTexture { ty, .. } => Some(ty),
            _ => None,
        }
    }

    /// Мутабельный доступ к пространству нормали.
    pub fn normal_space_mut(&mut self) -> Option<&mut SgNormalSpace> {
        match self {
            SgNodeKind::SampleTexture { space, .. }
            | SgNodeKind::ConstantTexture { space, .. }
            | SgNodeKind::BakedTexture { space, .. } => Some(space),
            _ => None,
        }
    }

    /// Текстурная нода с портом «sampler» (принимает SamplerState).
    pub fn has_sampler_port(&self) -> bool {
        matches!(self, Self::Spom)
            || matches!(
                self,
                SgNodeKind::SampleTexture { .. }
                    | SgNodeKind::SampleTextureArray { .. }
                    | SgNodeKind::SampleTextureLayer { .. }
                    | SgNodeKind::ConstantTexture { .. }
                    | SgNodeKind::BakedTexture { .. }
                    | SgNodeKind::SampleNormal { .. }
                    | SgNodeKind::NormalFromHeight { .. }
                    | SgNodeKind::ParamTexture { .. }
                    | SgNodeKind::TriplanarTexture { .. }
                    | SgNodeKind::TriplanarBaked { .. }
            )
    }

    /// Отображаемое имя (палитра редактора, SG6).
    pub fn title(&self) -> Cow<'static, str> {
        // Динамические заголовки (SG19) — до статического матча.
        if let SgNodeKind::TextureAssetParameter { name, .. } = self {
            return if name.is_empty() {
                Cow::Borrowed("Параметр Texture 2D")
            } else {
                Cow::Owned(format!("Параметр Texture 2D: {name}"))
            };
        }
        if let SgNodeKind::FunctionInput { name, .. } = self {
            return Cow::Owned(format!("Вход «{name}»"));
        }
        if let SgNodeKind::FunctionCall { name, .. } = self {
            return Cow::Owned(format!("ƒ {name}"));
        }
        if let SgNodeKind::CustomExpr { .. } = self {
            return Cow::Owned("Custom WGSL".to_string());
        }
        if let SgNodeKind::TextureObject { obj } = self {
            return Cow::Owned(match obj {
                SgTextureObj::MaterialColor => "Текстура материала (цвет)".to_string(),
                SgTextureObj::MaterialData => "Текстура материала (data)".to_string(),
            });
        }
        if let SgNodeKind::FreeIn { name, .. } = self {
            return Cow::Owned(format!("Вход in.{name}"));
        }
        if let SgNodeKind::LiteralConstant { value } = self {
            let kind = match value {
                SgParamValue::Color(_) => "RGBA".to_string(),
                _ => value.ty().to_string(),
            };
            return Cow::Owned(format!("Константа ({kind})"));
        }
        if let SgNodeKind::NamedConst { name, ty } = self {
            return Cow::Owned(format!("const {name}: {ty}"));
        }
        if let SgNodeKind::FreeGlobal { path, .. } = self {
            return Cow::Owned(format!("Ресурс {path}"));
        }
        if let SgNodeKind::SampleImage { view, .. } = self {
            return Cow::Owned(format!("Sample {}", view.label()));
        }
        if let SgNodeKind::Cast { ty } = self {
            return Cow::Owned(format!("Каст {ty}"));
        }
        if let SgNodeKind::Bitcast { ty } = self {
            return Cow::Owned(format!("Биткаст {ty}"));
        }
        if let SgNodeKind::FreeCall { name, args } = self {
            return Cow::Owned(format!("ƒ {name}×{args}"));
        }
        if let SgNodeKind::FreeAccess { path } = self {
            return Cow::Owned(format!("Доступ {path}"));
        }
        if let SgNodeKind::FreeStore { path, .. } = self {
            return Cow::Owned(format!("Запись {path}"));
        }
        Cow::Borrowed(match self {
            SgNodeKind::Uv => "UV",
            SgNodeKind::WorldPos => "Позиция (мир)",
            SgNodeKind::Normal => "Нормаль",
            SgNodeKind::LocalPosition => "Позиция (локальная)",
            SgNodeKind::TangentWorld => "Тангент (мир)",
            SgNodeKind::VertexPosition => "Позиция (объект)",
            SgNodeKind::VertexNormal => "Нормаль (объект)",
            SgNodeKind::VertexTangent => "Тангент (объект)",
            SgNodeKind::VertexColor => "Цвет вершины",
            SgNodeKind::Time => "Время",
            SgNodeKind::ParticleColor => "Цвет частицы",
            SgNodeKind::ParticleLifetime => "Время жизни частицы",
            SgNodeKind::ParticleUv => "UV частицы",
            SgNodeKind::ParticleFlow => "Поток частицы",
            SgNodeKind::ParticleWorldNormal => "Нормаль частицы (мир)",
            SgNodeKind::ObjectAlbedo => "Цвет материала",
            SgNodeKind::ObjectRoughness => "Шероховатость материала",
            SgNodeKind::ObjectMetalness => "Металличность материала",
            SgNodeKind::ObjectEmissive => "Свечение материала",
            SgNodeKind::VolumePosition => "Volume Position",
            SgNodeKind::VolumeUVW => "Volume UVW",
            SgNodeKind::VolumeTexture => "Текстура объёма 3D",
            SgNodeKind::TextureAsset2D { .. } | SgNodeKind::BakedTextureAsset2D { .. } => {
                "Текстура 2D (ассет)"
            }
            SgNodeKind::TextureAssetParameter { .. } => "Параметр Texture 2D",
            SgNodeKind::SampleTextureArray { .. } => "Sample Texture 2D Array",
            SgNodeKind::TextureArrayAsset { .. } | SgNodeKind::BakedTextureArrayAsset { .. } => {
                "Texture 2D Array (ассет)"
            }
            SgNodeKind::TextureArrayParameter { .. } => "Параметр Texture 2D Array",
            SgNodeKind::SampleTexture { .. } => "Образец текстуры",
            SgNodeKind::SampleTextureLayer { .. } => "Образец текстуры (слой)",
            SgNodeKind::SampleObject => "Сэмпл текстуры-объекта",
            SgNodeKind::MaterialLayer => "Слой материала",
            SgNodeKind::ConstantTexture { .. } => "Текстура (путь)",
            SgNodeKind::BakedTexture { .. } => "Текстура (слой)",
            SgNodeKind::SampleCubemap { .. } => "Окружение (equirect)",
            SgNodeKind::BakedCubemap { .. } => "Окружение (слой)",
            SgNodeKind::SampleNormal { .. } => "Нормал-карта",
            SgNodeKind::TriplanarTexture { .. } => "Трипланар",
            SgNodeKind::TriplanarBaked { .. } => "Трипланар (слой)",
            SgNodeKind::SamplerState { .. } => "Сэмплер (состояние)",
            SgNodeKind::SceneColor => "Цвет кадра",
            SgNodeKind::SceneDepth => "Глубина (линейная)",
            SgNodeKind::SampleTextureLevel => "Цвет кадра (LOD)",
            SgNodeKind::TextureLoad => "Глубина (сырая)",
            SgNodeKind::TextureDimensions => "Размер кадра",
            SgNodeKind::PixelCoord => "Пиксель (gid)",
            SgNodeKind::FovTan => "Tan FOV",
            SgNodeKind::CameraAspect => "Аспект кадра",
            SgNodeKind::LinearDepth => "Глубина (линеаризация)",
            SgNodeKind::DepthLoad => "Глубина (пиксель)",
            SgNodeKind::Gbuffer1Load => "GBuffer1 (нормаль)",
            SgNodeKind::PyramidLoad => "Пирамида глубин",
            SgNodeKind::TextureLevels => "Уровни пирамиды",
            SgNodeKind::ChainLoad => "Вход цепочки",
            SgNodeKind::ConstantScalar { .. } => "Число",
            SgNodeKind::ConstantColor { .. } => "Цвет",
            SgNodeKind::ConstantVec2 { .. } => "Vec2",
            SgNodeKind::LiteralConstant { .. } => "Константа",
            SgNodeKind::Add => "Сложить",
            SgNodeKind::Subtract => "Вычесть",
            SgNodeKind::Multiply => "Умножить",
            SgNodeKind::Divide => "Разделить",
            SgNodeKind::Min => "Минимум",
            SgNodeKind::Max => "Максимум",
            SgNodeKind::Power => "Степень",
            SgNodeKind::Lerp => "Смешать",
            SgNodeKind::SmoothStep => "SmoothStep",
            SgNodeKind::Remap => "Перевести диапазон",
            SgNodeKind::Clamp => "Ограничить",
            SgNodeKind::Sqrt => "Корень",
            SgNodeKind::Exp => "Экспонента (eˣ)",
            SgNodeKind::Exp2 => "Экспонента (2ˣ)",
            SgNodeKind::Log => "Логарифм (ln)",
            SgNodeKind::Log2 => "Логарифм (2)",
            SgNodeKind::InverseSqrt => "Обратный корень",
            SgNodeKind::Sign => "Знак",
            SgNodeKind::Ceil => "Потолок",
            SgNodeKind::Round => "Округление",
            SgNodeKind::Trunc => "Целая часть",
            SgNodeKind::Mod => "Остаток (mod)",
            SgNodeKind::Rem => "Остаток (%)",
            SgNodeKind::BitAnd => "Битовое И (&)",
            SgNodeKind::BitOr => "Битовое ИЛИ (|)",
            SgNodeKind::BitXor => "Битовое XOR (^)",
            SgNodeKind::ShiftLeft => "Сдвиг влево (<<)",
            SgNodeKind::ShiftRight => "Сдвиг вправо (>>)",
            SgNodeKind::BitwiseNot => "Битовое НЕ (~)",
            SgNodeKind::Distance => "Расстояние",
            SgNodeKind::Atan => "Арктангенс",
            SgNodeKind::Atan2 => "Арктангенс (y/x)",
            SgNodeKind::Asin => "Арксинус",
            SgNodeKind::Acos => "Арккосинус",
            SgNodeKind::Compare { .. } => "Сравнить",
            SgNodeKind::Select => "Выбрать (select)",
            SgNodeKind::Branch => "Ветвление (if/else)",
            SgNodeKind::And => "И",
            SgNodeKind::Or => "Или",
            SgNodeKind::Not => "Не",
            SgNodeKind::Any => "Any (хоть один)",
            SgNodeKind::All => "All (все)",
            SgNodeKind::Dpdx => "dpdx",
            SgNodeKind::Dpdy => "dpdy",
            SgNodeKind::Fwidth => "fwidth",
            SgNodeKind::Luminance => "Яркость (luma)",
            SgNodeKind::OneMinus => "Инвертировать (1 − x)",
            SgNodeKind::Saturate => "Saturate",
            SgNodeKind::Abs => "Модуль",
            SgNodeKind::Fract => "Дробная часть",
            SgNodeKind::Floor => "Пол",
            SgNodeKind::Sin => "Синус",
            SgNodeKind::Cos => "Косинус",
            SgNodeKind::Tan => "Тангенс",
            SgNodeKind::Normalize => "Нормализовать",
            SgNodeKind::Length => "Длина",
            SgNodeKind::Step => "Шаг",
            SgNodeKind::Dot => "Dot",
            SgNodeKind::Cross => "Cross",
            SgNodeKind::Reflect => "Отражение",
            SgNodeKind::Fresnel => "Френель (Шлик)",
            SgNodeKind::TangentNormalToWorld => "Нормаль T→мир",
            // UV-трансформы и прочие (SG26).
            SgNodeKind::TilingAndOffset => "Тайлинг и смещение",
            SgNodeKind::Rotate => "Поворот UV",
            SgNodeKind::PolarCoordinates => "Полярные координаты",
            SgNodeKind::Twirl => "Закручивание",
            SgNodeKind::Spherize => "Сферизация",
            SgNodeKind::Flipbook => "Флипбук",
            SgNodeKind::Refract => "Преломление",
            SgNodeKind::IsNaN => "Есть NaN?",
            SgNodeKind::IsInfinite => "Есть ∞?",
            SgNodeKind::RandomRange => "Случайный диапазон",
            SgNodeKind::SawtoothWave => "Волна (пила)",
            SgNodeKind::SquareWave => "Волна (меандр)",
            SgNodeKind::TriangleWave => "Волна (треугольник)",
            SgNodeKind::Spom => "SPOM: рельеф по карте высот",
            SgNodeKind::ParallaxOffset => "Параллакс (смещение)",
            SgNodeKind::ScreenPosition => "Экран UV",
            SgNodeKind::ViewDirection => "Направление взгляда",
            SgNodeKind::BitangentWorld => "Битангент (мир)",
            // Проба экрана (SG52): название по режиму.
            SgNodeKind::ScreenProbe {
                mode: SgProbeMode::Refract,
            } => "Проба экрана (преломление)",
            SgNodeKind::ScreenProbe {
                mode: SgProbeMode::Reflect,
            } => "Проба экрана (отражение)",
            // Затухание по глубине: мягкий стык прозрачного с геометрией.
            SgNodeKind::GlassFresnel => "Френель диэлектрика (TIR)",
            SgNodeKind::DepthSafeScreenUv => "Безопасный экранный UV",
            SgNodeKind::GlassTransmission => "Поглощение преломлённого луча",
            SgNodeKind::GlassCameraTransmittance => "Поглощение на пути к камере",
            SgNodeKind::GlassReflectionTransmittance => "Поглощение внутреннего отражения",
            SgNodeKind::GlassTransmittance => "Поглощение Бугера–Ламберта (legacy)",
            SgNodeKind::GlassEntering => "Вход в диэлектрик",
            SgNodeKind::DepthFade => "Затухание по глубине (fade)",
            // Планарное отражение (Этап 5 плана отражений): зеркальный кадр
            // воды — цвет таргета planar-отражения в точке поверхности.
            SgNodeKind::PlanarReflection => "Планарное отражение (вода)",
            SgNodeKind::Gradient { .. } => "Градиент",
            // Семейство нормалей (SG43).
            SgNodeKind::NormalStrength => "Сила нормали",
            SgNodeKind::NormalFromHeight { .. } => "Нормаль из высоты",
            SgNodeKind::NormalBlend => "Смешение нормалей",
            // Цвет (SG44).
            SgNodeKind::BlendColor { .. } => "Смешение цвета",
            SgNodeKind::Hue => "Оттенок",
            SgNodeKind::Saturation => "Насыщенность",
            SgNodeKind::InvertColors => "Инверсия цвета",
            SgNodeKind::ColorMask => "Маска цвета",
            SgNodeKind::Dither => "Дизеринг",
            SgNodeKind::BlueNoiseScreen => "Blue Noise (экран)",
            SgNodeKind::BlueNoisePosition => "Blue Noise (позиция)",
            SgNodeKind::DitherCoverage => "Dither Coverage",
            // Процедурные формы (SG45).
            SgNodeKind::Ellipse => "Эллипс",
            SgNodeKind::RoundedRect => "Скруглённый прямоугольник",
            SgNodeKind::Polygon => "Многоугольник",
            SgNodeKind::Checkerboard => "Шахматка",
            SgNodeKind::StaticSwitch { .. } => "Статический переключатель",
            SgNodeKind::EnumSwitch { name, cases } => {
                return Cow::Owned(format!(
                    "Переключатель «{name}» ({} вариантов)",
                    cases.len()
                ));
            }
            SgNodeKind::SunDirection => "Направление солнца",
            SgNodeKind::SunColor => "Цвет солнца",
            SgNodeKind::AmbientSky => "Ambient (небо)",
            SgNodeKind::AmbientGround => "Ambient (земля)",
            SgNodeKind::CameraPos => "Позиция камеры",
            SgNodeKind::NumPointLights => "Число точечных огней",
            SgNodeKind::PointLightByIndex => "Точечный огонь",
            SgNodeKind::ShadowAtten => "Shadow Attenuation",
            SgNodeKind::ContactShadowAtten => "Contact Shadow Attenuation",
            SgNodeKind::RawShadowAtten => "Raw Shadow Attenuation",
            SgNodeKind::ShadowVariance => "Shadow Variance",
            SgNodeKind::ShadowPenumbra => "Shadow Penumbra",
            SgNodeKind::ShadowHitDistance => "Shadow Hit Distance",
            SgNodeKind::ShadowHistoryConfidence => "Shadow History Confidence",
            SgNodeKind::SpotAtten => "Спот-затухание",
            SgNodeKind::PointShadowAtten => "Тень точечного (атлас)",
            SgNodeKind::SampleIrradiance => "Sample Irradiance / Baked GI",
            SgNodeKind::SampleReflectionProbe => "Sample Reflection Probe",
            SgNodeKind::SampleScreenGi => "Sample Screen GI",
            SgNodeKind::SampleDirectionalGi => "Sample Directional GI",
            SgNodeKind::GiDominantDirection => "GI Dominant Direction",
            SgNodeKind::GiDirectionality => "GI Directionality",
            SgNodeKind::GiConfidence => "GI Confidence",
            SgNodeKind::SampleApvGi => "Sample APV GI",
            SgNodeKind::SampleSsr => "Sample SSR",
            SgNodeKind::WorldFromDepth => "Мир из глубины",
            SgNodeKind::ViewFromDepth => "View из глубины",
            SgNodeKind::ProjectToUv => "Точка → UV",
            SgNodeKind::EdgeFade => "Затухание к краям",
            SgNodeKind::Hash12 => "hash12",
            SgNodeKind::SkyRadiance => "Небо (радианс)",
            SgNodeKind::SkyDir => "Направление неба",
            SgNodeKind::OctDecode => "Окта → нормаль",
            SgNodeKind::OctNormalWorld => "Окта → нормаль (мир)",
            SgNodeKind::PointLightFalloff => "Затухание огня",
            SgNodeKind::FresnelSchlickVec => "Френель (vec3 f0)",
            SgNodeKind::AcesTonemap => "ACES тонмап",
            SgNodeKind::Grade => "Грейд (пост)",
            SgNodeKind::Vignette => "Виньетка (пост)",
            SgNodeKind::RepeatCore { .. } => "RepeatCore (internal)",
            SgNodeKind::RepeatInput { .. } => "Repeat Input",
            SgNodeKind::RepeatOutput { .. } => "Repeat Output",
            SgNodeKind::SplitVec2 => "Разобрать vec2",
            SgNodeKind::SplitVec3 => "Разобрать vec3",
            SgNodeKind::SplitVec4 => "Разобрать vec4",
            SgNodeKind::CombineVec3 => "Собрать vec3",
            SgNodeKind::CombineVec2 => "Собрать vec2",
            SgNodeKind::CombineVec4 => "Собрать vec4",
            SgNodeKind::Swizzle { .. } => "Свизл",
            SgNodeKind::Reroute => "Перенаправить",
            SgNodeKind::ParamScalar { .. } => "Параметр (число)",
            SgNodeKind::ParamInt { .. } => "Параметр (целое)",
            SgNodeKind::ParamBool { .. } => "Параметр (флаг)",
            SgNodeKind::ParamVec2 { .. } => "Параметр (vec2)",
            SgNodeKind::ParamVec3 { .. } => "Параметр (vec3)",
            SgNodeKind::ParamColor { .. } => "Параметр (цвет)",
            SgNodeKind::ParamTexture { .. } => "Параметр (текстура)",
            SgNodeKind::SurfaceOutput => "Поверхность (выход)",
            SgNodeKind::MaterialPassOutput { .. } => "Проход материала (выход)",
            SgNodeKind::PassTargetRead { .. } => "Чтение цели прохода",
            SgNodeKind::SurfaceParameters { .. } => "Параметры поверхности",
            SgNodeKind::MaterialParameters { .. } => "Параметры материала",
            SgNodeKind::ParamGlobal { .. } => "Глобальный параметр",
            SgNodeKind::ParamArray { .. } => "Элемент массива",
            SgNodeKind::GlassOutput => "Стекло (выход)",
            SgNodeKind::PostOutput => "Пост (выход)",
            SgNodeKind::SkyOutput => "Небо (выход)",
            SgNodeKind::ParticleOutput => "Частица (выход)",
            SgNodeKind::VolumeOutput => "Объём (выход)",
            SgNodeKind::DecalOutput => "Декаль (Decal Output)",
            SgNodeKind::ComputeOutput => "Compute (выход)",
            SgNodeKind::VertexOutput => "Вершина (выход)",
            SgNodeKind::FunctionOutput { .. } => "Функция (выход)",
            // Свободные графы (SG20a/SG21d): выход и запись приходят из
            // импорта .wgsl — заголовок обязателен, падение UI на подписи
            // недопустимо (незаполненный вид — отладочный Debug).
            SgNodeKind::FreeOutput { .. } => "Свободный (выход)",
            SgNodeKind::FreeVertexOutput => "Вершина (свободный)",
            // SG24d: покрытие языка.
            SgNodeKind::Discard => "Discard",
            // П.3c: атомики и workgroup.
            SgNodeKind::Atomic { .. } => "Атомик",
            SgNodeKind::WorkgroupBarrier => "Барьер группы",
            SgNodeKind::WorkgroupVar { .. } => "Переменная группы",
            SgNodeKind::MatTranspose => "transpose (матрица)",
            SgNodeKind::MatDeterminant => "determinant (матрица)",
            // SG10c: подграфы (SubIn/SubOut внутри записи, в палитре нет).
            SgNodeKind::Subgraph { name, .. } => {
                return Cow::Owned(format!("▣ {name}"));
            }
            SgNodeKind::SubIn { .. } => "Вход подграфа",
            SgNodeKind::SubOut { .. } => "Выход подграфа",
            SgNodeKind::VaryingOut { name, .. } => {
                return Cow::Owned(format!("Интерполятор → {name}"));
            }
            SgNodeKind::VaryingIn { name, .. } => {
                return Cow::Owned(format!("Интерполятор ← {name}"));
            }
            // Заметка-стикер (SG27a): заголовок из поля, пустой — «Заметка».
            SgNodeKind::StickyNote { title, .. } => {
                return if title.is_empty() {
                    Cow::Borrowed("Заметка")
                } else {
                    Cow::Owned(title.clone())
                };
            }
            // Незаполненный вид ноды — отладочная подпись, не падение UI.
            other => return Cow::Owned(format!("{other:?}")),
        })
    }

    /// Короткое описание ноды для тултипов палитры «Ноды» и меню «Добавить
    /// ноду». None — динамические/неспавнимые виды: их title уже несёт
    /// суть (имя параметра, функции, путь).
    pub fn description(&self) -> Option<&'static str> {
        Some(match self {
            // ── Компоновка ──
            SgNodeKind::SplitVec2 => "Разбивает vec2 на компоненты x и y.",
            SgNodeKind::SplitVec3 => "Разбивает vec3 на компоненты x, y, z.",
            SgNodeKind::SplitVec4 => "Разбивает vec4 на компоненты x, y, z, w.",
            SgNodeKind::CombineVec2 => "Собирает vec2 из двух компонентов.",
            SgNodeKind::CombineVec3 => "Собирает vec3 из трёх компонентов.",
            SgNodeKind::CombineVec4 => "Собирает vec4 из четырёх компонентов.",
            SgNodeKind::Swizzle { .. } => "Переставляет компоненты вектора по маске, напр. «xyxy».",
            SgNodeKind::Reroute => "Нода-провод: просто передаёт значение дальше (разводка рёбер).",
            // ── Входы ──
            SgNodeKind::Uv => "UV-координаты меша (in.uv).",
            SgNodeKind::WorldPos => "Мировая позиция пикселя (in.world).",
            SgNodeKind::Normal => "Мировая нормаль (in.normal).",
            SgNodeKind::LocalPosition => "Позиция объекта в локальном пространстве.",
            SgNodeKind::TangentWorld => "Ось U мирового TBN поверхности.",
            SgNodeKind::BitangentWorld => "Ось V мирового TBN поверхности с учётом зеркальных UV.",
            SgNodeKind::VertexPosition => "Позиция вершины из вершинного буфера.",
            SgNodeKind::VertexNormal => "Нормаль вершины из вершинного буфера.",
            SgNodeKind::VertexTangent => "Тангент вершины из вершинного буфера.",
            SgNodeKind::VertexColor => "Цвет вершины из вершинного буфера.",
            SgNodeKind::Time => "Время игры в секундах.",
            SgNodeKind::ParticleColor => "Цвет частицы RGBA из varying in.color.",
            SgNodeKind::ParticleLifetime => {
                "Нормализованное время жизни частицы in.lifetime_t (0..1)."
            }
            SgNodeKind::ParticleUv => {
                "UV частицы с учётом flipbook-атласа: кадр и сетка тайлов системы, \
                 level 0 + полтекселя inset (соседние кадры не смешиваются)."
            }
            SgNodeKind::ParticleFlow => {
                "Flow-UV частицы: uv0/uv1 — две фазы потока (каждая зажата в ячейку \
                 атласа), blend — треугольный вес crossfade. Поток задаётся в −1..1 \
                 (RG flow-карты ×2−1); phase — время жизни или своя фаза."
            }
            SgNodeKind::ParticleWorldNormal => {
                "Тангенсная нормаль частицы → мировая через TBN вершинных \
                 tangent/bitangent/normal (для своего освещения)."
            }
            SgNodeKind::ObjectAlbedo => "Базовый цвет материала объекта (in.albedo).",
            SgNodeKind::ObjectRoughness => "Шероховатость материала объекта.",
            SgNodeKind::ObjectMetalness => "Металличность материала объекта.",
            SgNodeKind::ObjectEmissive => "Свечение материала объекта.",
            SgNodeKind::VolumePosition => "Мировая позиция текущей точки raymarch внутри локального объёма.",
            SgNodeKind::VolumeUVW => "Локальные координаты текущей точки внутри bounds, нормализованные в 0..1.",
            SgNodeKind::VolumeTexture => "Сэмплирует назначенный объёму RGBA 3D-atlas по uvw; старый выход R остаётся первым для density.",
            SgNodeKind::DecalOutput => "PBR decal: Base Color, Opacity, tangent Normal, strength, Roughness, Metallic, angle/depth fade.",
            SgNodeKind::VolumeOutput => "Выход объёма: density, albedo рассеяния, emission и anisotropy.",
            SgNodeKind::ScreenPosition => "UV текущего пикселя экрана (0..1).",
            SgNodeKind::ViewDirection => "Направление от пикселя к камере.",
            // Планарное отражение (Этап 5; доработка Этап 9 — вход «Смещение»
            // для искажения волнами): проекция мировой позиции пикселя
            // зеркальным VP (плоскость normal·p = offset узла «Мир»,
            // дефолт — горизонтальная вода) и
            // выборка зеркального кадра. Пасс planar_reflection выключен
            // или uv за пределами [0,1] — чёрный, вес 0. Surface и glass.
            SgNodeKind::PlanarReflection => {
                "Планарное отражение воды: выборка зеркального кадра в точке \
                 поверхности; вход «Смещение» искажает uv (подай wave-normal.xy \
                 × силу), вход «Шероховатость» размывает отражение по мип-цепочке \
                 зеркала (0 — чёткое). Вес 1 — отражение валидно, 0 — фолбэк \
                 (пасс выкл или uv вне кадра). Требует включённого пасса planar \
                 (флаг «Мир»)."
            }
            SgNodeKind::ScreenProbe { .. } => {
                "Проба экрана со своей нормалью (волны): марш по глубине до попадания; \
                 color — сэмпл кадра (промах — небо/глубина), uv — точка попадания \
                 (для поглощения через «Глубина (линейная)»). Только glass-графы."
            }
            SgNodeKind::GlassFresnel => "Точный двусторонний Френель; при полном внутреннем отражении возвращает 1.",
            SgNodeKind::DepthSafeScreenUv => "Отклоняет смещённый UV за экраном или перед поверхностью; возвращает UV текущего пикселя.",
            SgNodeKind::GlassTransmission | SgNodeKind::GlassCameraTransmittance | SgNodeKind::GlassReflectionTransmittance => "RGB exp(-absorption * distance), физический путь задан типом ноды.",
            SgNodeKind::GlassTransmittance => "RGB exp(-absorption * distance), absorption в обратных единицах мира. path_mode: 0 — преломление, 1 — путь к камере внутри среды, 2 — внутреннее отражение.",
            SgNodeKind::GlassEntering => "1 на лицевой стороне диэлектрика, 0 на обратной.",
            SgNodeKind::DepthFade => {
                "Мягкий стык прозрачной поверхности с геометрией сцены (depth fade): \
                 0 в точке контакта → 1 на дистанции «distance» по разнице линейных \
                 глубин (глубина сцены в пикселе vs глубина фрагмента). Подавать на \
                 альфу «Стекло (выход)» или «Частица (выход)»; доступно glass- и \
                 particle-графам."
            }
            SgNodeKind::Gradient { .. } => {
                "Цветовой градиент по t: кусочно-линейная интерполяция ключей (до 4)."
            }
            SgNodeKind::SkyDir => "Направление на точку неба — для сэмплов кубокарт/equirect.",
            SgNodeKind::SurfaceParameters { .. } => {
                "Кастомные параметры поверхности проекта пинами (из layout'а «Мира»)."
            }
            SgNodeKind::MaterialParameters { .. } => {
                "Материальные параметры проекта пинами (двойники «Параметров поверхности»)."
            }
            SgNodeKind::ParamGlobal { .. } => "Глобальный параметр движка (blackboard «Мира»).",
            SgNodeKind::ParamArray { .. } => {
                "Элемент массива-параметра по индексу (клампится к длине массива)."
            }
            // ── Текстуры и экран ──
            SgNodeKind::TextureAsset2D { .. } | SgNodeKind::BakedTextureAsset2D { .. } =>
                "Ссылка на конкретный ассет; подключите к порту texture ноды «Образец текстуры».",
            SgNodeKind::TextureAssetParameter { .. } =>
                "Ссылка на существующий параметр текстуры Blackboard; значение можно переопределять.",
            SgNodeKind::SampleTextureArray { .. } => "Index выбирает слой внутри подключённой текстуры-массива.",
            SgNodeKind::TextureArrayAsset { .. } | SgNodeKind::BakedTextureArrayAsset { .. } => "Ссылка на нативный массив R8/R16.",
            SgNodeKind::TextureArrayParameter { .. } => "Ссылка на массив текстуры из Blackboard.",
            SgNodeKind::SampleTexture { .. } => "Сэмплирует Texture 2D с порта texture или назначенную текстуру материала, если порт не подключён.",
            SgNodeKind::SampleTextureLayer { .. } => "Layer выбирает ассет материала. В режиме Lod подключите Slice для выбора кадра внутри R8/R16 KTX2-массива; R16 возвращается в R без преобразования в RGBA8. Неверный кадр или недоступный нативный слот — маджента.",
            SgNodeKind::SampleObject { .. } => {
                "Сэмплирует текстуру-объект материала (LOD 0 — безопасен в любом потоке)."
            }
            SgNodeKind::SampleImage { .. } => "Выборка из нативной текстуры. Подключите ресурс той же размерности и сэмплер. Index выбирает слой или куб, а не материал. Отрицательный и вышедший за пределы массива индекс возвращает пурпурный цвет.",
            SgNodeKind::ConstantTexture { .. } => "Текстура по пути к файлу (константа графа).",
            SgNodeKind::SamplerState { .. } => {
                "Состояние сэмплера: фильтр и адресация для нод сэмплов."
            }
            SgNodeKind::SampleNormal { .. } => {
                "Нормаль из нормал-карты (выход [-1,1] на порт normal)."
            }
            SgNodeKind::SampleCubemap { .. } => {
                "Сэмплирует окружение (equirect/кубокарту) по направлению."
            }
            SgNodeKind::TriplanarTexture { .. } => {
                "Текстура по трём проекциям (мир) — работает без UV-развертки."
            }
            SgNodeKind::SceneColor => "Цвет кадра сцены (пост-граф).",
            SgNodeKind::SampleTextureLevel => {
                "Цвет кадра с явным уровнем LOD — блюр по мипам (пост-шаблон)."
            }
            SgNodeKind::SceneDepth => "Линейная view-глубина кадра (g_depth + линеаризация).",
            SgNodeKind::TextureLoad { .. } => "Сырое чтение текселя без сэмплера (textureLoad).",
            SgNodeKind::TextureDimensions => "Размер кадра/текстуры в пикселях.",
            SgNodeKind::LinearDepth => "Линеаризация сырой глубины в метры (небо = 1.0).",
            // ── UV ──
            SgNodeKind::TilingAndOffset => "Тайлинг и смещение UV: плитки, скролл, анимация.",
            SgNodeKind::Rotate => "Поворот UV вокруг центра на заданный угол.",
            SgNodeKind::PolarCoordinates { .. } => "UV → полярные координаты (радиус и угол).",
            SgNodeKind::Twirl { .. } => {
                "Закручивание UV: угол поворота пропорционален расстоянию до центра."
            }
            SgNodeKind::Spherize { .. } => {
                "Радиальный warp «fisheye»: раздувание/сжатие UV от центра."
            }
            SgNodeKind::Flipbook { .. } => {
                "Листание кадров атласа по времени (спрайтовая анимация)."
            }
            SgNodeKind::Spom => "Смещает UV по высоте. Ray offset в метрах; coverage отсекает силуэт, visibility затеняет только прямой солнечный свет.",
            SgNodeKind::ParallaxOffset => {
                "Смещение UV для параллакса по карте высот (в паре с SampleTexture)."
            }
            // ── Нормали ──
            SgNodeKind::NormalStrength { .. } => {
                "Усиливает или ослабляет нормал-карту (с renormalize)."
            }
            SgNodeKind::NormalFromHeight { .. } => "Нормаль из карты высот по соседним сэмплам.",
            SgNodeKind::NormalBlend => {
                "Смешивает две нормали: base — нижний слой, detail — верхний."
            }
            // ── Цвет ──
            SgNodeKind::BlendColor { .. } => {
                "Смешивает два цвета по режиму (обычный, умножение, экран…); альфа — от base."
            }
            SgNodeKind::Hue => "Сдвиг оттенка цвета; offset в градусах.",
            SgNodeKind::Saturation => "Насыщенность: lerp к BT.709-люме (0 — серый, 1 — как есть).",
            SgNodeKind::InvertColors { .. } => "Инверсия каналов цвета с долей на каждый канал.",
            SgNodeKind::ColorMask { .. } => {
                "Обнуляет цвет вне диапазона от mask_color; fuzziness смягчает край."
            }
            SgNodeKind::Dither => "Дизеринг: шум против бандинга градиентов.",
            SgNodeKind::BlueNoiseScreen => "Порог синего шума 0…1 по экранным UV; фазы взаимодополняющие при включённом complementary alpha. После TAA используется стабильная фаза.",
            SgNodeKind::BlueNoisePosition => "Порог 0…1 по явной мировой или локальной позиции, масштабу и каналу. Для стандартного hashed alpha подавайте непрерывную альфу, а не бинарный порог.",
            SgNodeKind::DitherCoverage => "Только Post: RGBA = восстановленное покрытие, сырой бинарный сэмпл, дисперсия, число принятых кадров (0 — нет guide).",
            // ── Процедуры ──
            SgNodeKind::Ellipse => "Маска эллипса по UV с антиалиасингом fwidth.",
            SgNodeKind::RoundedRect => "Маска прямоугольника со скруглёнными углами (SDF).",
            SgNodeKind::Polygon { .. } => {
                "Маска правильного N-угольника (SDF); roundness скругляет углы."
            }
            SgNodeKind::Checkerboard { .. } => "Шахматка по UV: период по частоте, цвета A/B.",
            // ── Математика ──
            SgNodeKind::Add => "Складывает входы по компонентам.",
            SgNodeKind::Subtract => "Вычитает: A − B.",
            SgNodeKind::Multiply => "Перемножает входы по компонентам.",
            SgNodeKind::Divide => "Делит A на B по компонентам.",
            SgNodeKind::Min => "Минимум двух значений по компонентам.",
            SgNodeKind::Max => "Максимум двух значений по компонентам.",
            SgNodeKind::Power => "A в степени B.",
            SgNodeKind::Lerp => "Линейная интерполяция A→B по фактору T.",
            SgNodeKind::SmoothStep => "Плавный шаг между краями: Hermite-интерполяция 0→1.",
            SgNodeKind::Remap { .. } => "Переводит значение из одного диапазона в другой.",
            SgNodeKind::Clamp { .. } => "Зажим значения между минимумом и максимумом.",
            SgNodeKind::Step => "Шаг: 0 ниже порога, 1 выше.",
            SgNodeKind::Dot => "Скалярное произведение векторов.",
            SgNodeKind::Distance => "Расстояние между двумя точками.",
            SgNodeKind::Cross => "Векторное произведение (перпендикуляр к двум векторам).",
            SgNodeKind::Normalize => "Приводит вектор к длине 1.",
            SgNodeKind::Length => "Длина вектора.",
            SgNodeKind::Reflect => "Отражение вектора от нормали.",
            SgNodeKind::Refract => "Преломление вектора по нормали и коэффициенту преломления.",
            SgNodeKind::Fresnel => "Френель по Шлику: сила отражения на скользящих углах.",
            SgNodeKind::Sqrt => "Квадратный корень.",
            SgNodeKind::InverseSqrt => "Обратный квадратный корень (1/√x).",
            SgNodeKind::Exp => "Экспонента: e в степени x.",
            SgNodeKind::Exp2 => "2 в степени x.",
            SgNodeKind::Log => "Натуральный логарифм (ln).",
            SgNodeKind::Log2 => "Логарифм по основанию 2.",
            SgNodeKind::Mod => "Остаток от деления (mod).",
            SgNodeKind::Sign => "Знак числа: −1, 0 или +1.",
            SgNodeKind::Ceil => "Округление вверх.",
            SgNodeKind::Round => "Округление до ближайшего целого.",
            SgNodeKind::Trunc => "Отбрасывает дробную часть.",
            SgNodeKind::Atan => "Арктангенс.",
            SgNodeKind::Atan2 => "Арктангенс y/x: угол вектора в радианах.",
            SgNodeKind::Asin => "Арксинус.",
            SgNodeKind::Acos => "Арккосинус.",
            SgNodeKind::MatTranspose => "Транспонирование матрицы.",
            SgNodeKind::MatDeterminant => "Определитель матрицы.",
            SgNodeKind::IsNaN => "true, если x ≠ x — детектор NaN (компонентно).",
            SgNodeKind::IsInfinite => "Детектор ±бесконечности (компонентно).",
            SgNodeKind::RandomRange { .. } => {
                "Псевдослучайное число в диапазоне по seed (стабильно между GPU)."
            }
            SgNodeKind::SawtoothWave => "Пилообразная волна: fract(x).",
            SgNodeKind::SquareWave => "Меандр: step(fract(x), 0.5).",
            SgNodeKind::TriangleWave => "Треугольная волна: abs(2·fract(x) − 1).",
            // ── Движок ──
            SgNodeKind::WorldFromDepth => {
                "Мировая позиция пикселя из глубины (inv_view_proj; типовой кейс — пост-графы)."
            }
            SgNodeKind::ViewFromDepth => "View-позиция пикселя по uv и глубине.",
            SgNodeKind::ProjectToUv => "Проекция view-точки в экранные uv (SSR/SSAO-марши).",
            SgNodeKind::EdgeFade => "Маска затухания к краям экрана (швы в пост-эффектах).",
            SgNodeKind::Hash12 => "Хэш vec2 → скаляр (шум для дизера, случайных направлений).",
            SgNodeKind::SkyRadiance => "Радианс неба по направлению — фолбэк SSR/GI, скайбоксы.",
            SgNodeKind::OctDecode => "Октанормаль [0,1]² → vec3 (oct_decode).",
            SgNodeKind::OctNormalWorld => "Октанормаль сразу в мировом пространстве.",
            SgNodeKind::PointLightFalloff => "Затухание точечного огня по дистанции и радиусу.",
            SgNodeKind::FresnelSchlickVec => "Френель Шлика с векторным f0 (металлы, вода).",
            SgNodeKind::AcesTonemap => "ACES-тонмаппинг HDR → LDR.",
            SgNodeKind::Grade => "Грейд-коррекция цвета: яркость/контраст/насыщенность (пост).",
            SgNodeKind::Vignette => "Виньетка: затемнение краёв кадра (пост).",
            // ── Логика ──
            SgNodeKind::Compare { .. } => {
                "Сравнение двух значений по выбранному режиму (>, <, =…)."
            }
            SgNodeKind::Select => "Выбирает A или B по булеву условию.",
            SgNodeKind::Branch => "Ленивое if/else: рантайм считает только выбранную ветку (общие предки и условие — до ветвления).",
            SgNodeKind::And => "Логическое И: true, только если оба true.",
            SgNodeKind::Or => "Логическое ИЛИ: true, если хотя бы один true.",
            SgNodeKind::Not => "Логическое НЕ: инвертирует булево значение.",
            SgNodeKind::Any => "true, если хоть один компонент ненулевой.",
            SgNodeKind::All => "true, если все компоненты ненулевые.",
            // ── Функции ──
            SgNodeKind::OneMinus => {
                "Вычитает x из 1 по компонентам числа или вектора, без ограничения диапазона."
            }
            SgNodeKind::Saturate => "Зажим в диапазон 0..1.",
            SgNodeKind::Abs => "Модуль числа (по компонентам).",
            SgNodeKind::Fract => "Дробная часть числа.",
            SgNodeKind::Floor => "Округление вниз.",
            SgNodeKind::Sin => "Синус (угол в радианах).",
            SgNodeKind::Cos => "Косинус (угол в радианах).",
            SgNodeKind::Tan => "Тангенс (угол в радианах).",
            SgNodeKind::Dpdx => "Производная значения по x экрана (2×2-квадрант пикселей).",
            SgNodeKind::Dpdy => "Производная значения по y экрана.",
            SgNodeKind::Fwidth => "Скорость изменения значения на экране: |dpdx| + |dpdy|.",
            SgNodeKind::Luminance => "Яркость цвета (BT.709-luma).",
            SgNodeKind::TangentNormalToWorld => {
                "Переводит нормаль из тангентного пространства в мировое."
            }
            // ── Константы ──
            SgNodeKind::ConstantScalar { .. } => "Числовая константа графа.",
            SgNodeKind::ConstantColor { .. } => "Цветовая константа графа.",
            SgNodeKind::ConstantVec2 { .. } => "Константа — вектор из двух чисел.",
            // ── Освещение ──
            SgNodeKind::SunDirection => "Направление на солнце сцены.",
            SgNodeKind::SunColor => "Цвет и сила солнца сцены.",
            SgNodeKind::AmbientSky => "Ambient-свет от неба (верх полусферы).",
            SgNodeKind::AmbientGround => "Ambient-свет от земли (низ полусферы).",
            SgNodeKind::CameraPos => "Позиция камеры в мире.",
            SgNodeKind::FovTan => "tan(FOV/2) камеры — для реконструкции позиций из глубины.",
            SgNodeKind::CameraAspect => "Соотношение сторон кадра (ширина/высота).",
            SgNodeKind::NumPointLights => "Число активных точечных огней сцены.",
            SgNodeKind::PointLightByIndex => {
                "Параметры точечного огня по индексу — для циклов по огням."
            }
            SgNodeKind::RawShadowAtten => "Исходная CSM/PCSS видимость до фильтрации. Поздний deferred и непрозрачный Forward; недоступно — 1.0.",
            SgNodeKind::ShadowVariance => "Дисперсия CSM, 0…0.25. Поздний deferred и непрозрачный Forward; недоступно — 0.0.",
            SgNodeKind::ShadowPenumbra => "Радиус полутени в пикселях внутреннего разрешения. Поздний deferred и непрозрачный Forward; недоступно — 0.0.",
            SgNodeKind::ShadowHitDistance => "Расстояние до блокера, м; -1 — нет оценки. Поздний deferred и непрозрачный Forward; недоступно — -1.0.",
            SgNodeKind::ShadowHistoryConfidence => "Доверие к репроекции истории, 0…1. Поздний deferred и непрозрачный Forward; недоступно — 0.0.",
            SgNodeKind::ContactShadowAtten => "Контактная видимость: index < 0 — солнце, иначе индекс Point/Spot. Для custom lighting; ранний и теневой проходы возвращают 1.",
            SgNodeKind::ShadowAtten => "Полная аттенюация тени солнца: CSM, normal-offset, soft shadows, blend каскадов и fade дальности. 0 — полная тень, 1 — свет.",
            SgNodeKind::SpotAtten => {
                "Угловое затухание прожектора по индексу огня: 1 внутри конуса, 0 снаружи; у точечного огня всегда 1."
            }
            SgNodeKind::PointShadowAtten => {
                "Затенение точечного огня из атласа граней (38d): 0 — в тени, 1 — на свету; у огня без тени всегда 1."
            }
            SgNodeKind::SampleIrradiance => {
                "Сырой diffuse irradiance запечённых APV-вольюмов (SH L2). Умножьте на albedo в графе; вне вольюмов — чёрный. Для ручного GI используйте custom_lighting = 2."
            }
            SgNodeKind::SampleReflectionProbe => {
                "Сырой radiance reflection-проб объекта с учётом Blend/Off/Simple, box projection и roughness. BRDF/Fresnel применяйте в графе; для полностью ручного specular отключите SSR."
            }
            SgNodeKind::SampleDirectionalGi => {
                "Dynamic SH L1 irradiance E (linear HDR, no albedo/AO). Zero normal uses final GBuffer normal; otherwise world-space normal. Multiply by diffuse reflectance / pi. Late deferred surface only; unavailable = zero."
            }
            SgNodeKind::GiDominantDirection => {
                "World-space unit vector toward dominant incident light (luminance-weighted SH first moment). Zero when invalid or isotropic."
            }
            SgNodeKind::GiDirectionality => {
                "Normalized SH first moment: 0 = isotropic, 1 = single dominant direction. Invalid = zero."
            }
            SgNodeKind::GiConfidence => {
                "Reconstructed temporal SH confidence in [0,1]. Invalid = zero. Not a measure of irradiance brightness."
            }
            SgNodeKind::SampleApvGi => {
                "Baked APV SH L2 irradiance E at world position/normal; trilinear and volume crossfade. Multiply by diffuse reflectance / pi; outside volumes = zero."
            }
            SgNodeKind::SampleScreenGi => {
                "Экранный diffuse GI текущего кадра: сырой irradiance SSRTGI (без albedo). Материал получает поздний custom-indirect проход после gi_apply; в раннем gbuffer-проходе нода = 0 — подключайте аддитивно. При выключенном GI — чёрный."
            }
            SgNodeKind::SampleSsr => {
                "Экранные отражения текущего кадра: накопленная SSR-дельта (готовый specular-вклад с движковым BRDF, не сырой radiance). Как Sample Screen GI: поздний проход, ранний = 0. При выключенном SSR — чёрный."
            }
            // ── Циклы ──
            SgNodeKind::RepeatInput { .. } => {
                "Создаёт Repeat-зону из двух нод: Iterations и начальные состояния слева, результат справа."
            }
            SgNodeKind::RepeatOutput { .. } => {
                "Конец Repeat-зоны: Next — состояние следующей итерации, Result — итог после последней."
            }
            // ── Биты ──
            SgNodeKind::Rem => "Остаток от деления (%) — как в WGSL.",
            SgNodeKind::BitAnd => "Побитовое И.",
            SgNodeKind::BitOr => "Побитовое ИЛИ.",
            SgNodeKind::BitXor => "Побитовое исключающее ИЛИ.",
            SgNodeKind::ShiftLeft => "Сдвиг битов влево.",
            SgNodeKind::ShiftRight => "Сдвиг битов вправо.",
            SgNodeKind::BitwiseNot => "Побитовая инверсия (~).",
            // ── Compute ──
            SgNodeKind::PixelCoord => "Пиксель вызова compute: vec2f(gid.xy).",
            SgNodeKind::DepthLoad => "Сырая глубина по пикселю (compute).",
            SgNodeKind::Gbuffer1Load => "GBuffer1 по пикселю: нормаль (view) и шероховатость.",
            SgNodeKind::PyramidLoad => "Пирамида глубин по пикселю и уровню мипа (сырое значение).",
            SgNodeKind::TextureLevels => "Число уровней пирамиды глубин.",
            SgNodeKind::ChainLoad => "Вход цепочки стека compute-графов (textureLoad chain_in).",
            // ── Выходы и служебные спавнимые ──
            SgNodeKind::SurfaceOutput => {
                "Мастер-стек поверхностного шейдера: итоговые свойства поверхности."
            }
            SgNodeKind::MaterialPassOutput { .. } => {
                "Выход прохода материала: пины соответствуют color targets pass-list."
            }
            SgNodeKind::PassTargetRead { .. } => {
                "Чтение render target'а, объявленного в reads прохода материала."
            }
            SgNodeKind::GlassOutput => "Мастер-стек графа стекла.",
            SgNodeKind::PostOutput => "Мастер-стек пост-графа.",
            SgNodeKind::SkyOutput => "Мастер-стек графа неба.",
            SgNodeKind::ParticleOutput => "Color/alpha, tangent normal, lighting, screen distortion и coverage частицы.",
            SgNodeKind::ComputeOutput => "Мастер-стек compute-графа.",
            SgNodeKind::VertexOutput => "Мастер-стек вершинного шейдера.",
            SgNodeKind::FreeOutput { .. } => "Выход свободного графа (импорт .wgsl).",
            SgNodeKind::FreeVertexOutput => "Выход вершинной стадии свободного графа.",
            SgNodeKind::Discard => "Отбрасывает пиксель (alpha-клип по условию).",
            SgNodeKind::FunctionInput { .. } => {
                "Вход функции .gsf: пин вызова со значением по умолчанию."
            }
            SgNodeKind::FunctionOutput { .. } => {
                "Выход функции .gsf: значение, которое вернёт «Вызов функции»."
            }
            SgNodeKind::CustomExpr { .. } => {
                "Кастомный WGSL-фрагмент: let-присваивания становятся выходами."
            }
            SgNodeKind::StickyNote { .. } => {
                "Заметка-стикер: текстовое поле для аннотирования графа."
            }
            // Динамические (имя в title) и неспавнимые из палитры — без описания.
            _ => return None,
        })
    }

    /// Входные порты. У каждого есть значение по умолчанию — граф без
    /// подключений валиден и регенерирует дефолтную поверхность.
    /// Функциональные ноды (SG19) отдают owned-пины из своего вида.
    pub fn inputs(&self) -> Vec<SgPortVal> {
        match self {
            SgNodeKind::SampleImage { view, mip } => view.ports(*mip),
            // Вызов функции: аргументы — снапшот сигнатуры .gsf.
            SgNodeKind::FunctionCall { args, .. } => args
                .iter()
                .map(|p| {
                    let ty = p.sg_type();
                    let default = if p.default.is_empty() {
                        zero_expr(ty)
                    } else {
                        p.default.clone()
                    };
                    SgPortVal {
                        name: p.name.clone(),
                        ty,
                        default,
                    }
                })
                .collect(),
            // Выход прохода: color-пины + опциональный frag_depth.
            SgNodeKind::MaterialPassOutput { outputs, depth } => {
                let mut ports: Vec<SgPortVal> = outputs
                    .iter()
                    .map(|p| {
                        let ty = p.sg_type();
                        SgPortVal {
                            name: p.name.clone(),
                            ty,
                            default: if p.default.is_empty() {
                                zero_expr(ty)
                            } else {
                                p.default.clone()
                            },
                        }
                    })
                    .collect();
                if *depth {
                    ports.push(SgPortVal {
                        name: "depth".into(),
                        ty: SgType::Scalar,
                        default: "1.0".into(),
                    });
                }
                ports
            }
            // Чтение цели пасса: UV, по умолчанию — экранный UV пикселя.
            SgNodeKind::PassTargetRead { .. } => vec![SgPortVal {
                name: "uv".into(),
                ty: SgType::Vec2,
                // Цели пасса — экранные render targets; дефолт — экранный
                // UV пикселя, как у ScreenPosition.
                default: "(in.pos.xy * frame.viewport.zw)".into(),
            }],
            // Выход функции: возвращаемые пины (непоключённый — ноль типа).
            SgNodeKind::FunctionOutput { outputs } => outputs
                .iter()
                .map(|p| {
                    let ty = p.sg_type();
                    SgPortVal {
                        name: p.name.clone(),
                        ty,
                        default: zero_expr(ty),
                    }
                })
                .collect(),
            // Custom WGSL (волна 5.2): входы = плейсхолдеры кода.
            SgNodeKind::CustomExpr { inputs, .. } => inputs
                .iter()
                .map(|p| {
                    let ty = p.sg_type();
                    SgPortVal {
                        name: p.name.clone(),
                        ty,
                        default: zero_expr(ty),
                    }
                })
                .collect(),
            // Сэмпл текстуры-объекта (волна «Texture2D-пины»): слой — int
            // литерал по умолчанию (f32 в i32-параметр naga не приведёт).
            SgNodeKind::SampleObject => vec![
                SgPortVal {
                    name: "tex".into(),
                    ty: SgType::Texture2DArray,
                    default: zero_expr(SgType::Texture2DArray),
                },
                SgPortVal {
                    name: "uv".into(),
                    ty: SgType::Vec2,
                    default: zero_expr(SgType::Vec2),
                },
                SgPortVal {
                    name: "layer".into(),
                    ty: SgType::Scalar,
                    default: "0".into(),
                },
                SgPortVal {
                    name: "smp".into(),
                    ty: SgType::SamplerState,
                    default: zero_expr(SgType::SamplerState),
                },
            ],
            // SG10c: входы ноды-подграфа и входы «Выхода подграфа» — из
            // пинов вида (зафиксированы на сворачивании); «Вход подграфа»
            // входов не имеет.
            SgNodeKind::Subgraph { inputs, .. } | SgNodeKind::SubOut { pins: inputs } => inputs
                .iter()
                .map(|p| {
                    let ty = p.sg_type();
                    let default = if p.default.is_empty() {
                        zero_expr(ty)
                    } else {
                        p.default.clone()
                    };
                    SgPortVal {
                        name: p.name.clone(),
                        ty,
                        default,
                    }
                })
                .collect(),
            SgNodeKind::SubIn { .. } => Vec::new(),
            // Вызов функции (SG20d): порты a0..a{args-1}.
            SgNodeKind::FreeCall { args, .. } => (0..*args)
                .map(|i| SgPortVal {
                    name: format!("a{i}"),
                    ty: SgType::Scalar,
                    default: zero_expr(SgType::Scalar),
                })
                .collect(),
            // Доступ с индексами (SG20d): порты i0..iN по дыркам пути.
            SgNodeKind::FreeAccess { path } => {
                let holes = path.matches('{').count();
                (0..holes)
                    .map(|i| SgPortVal {
                        name: format!("i{i}"),
                        ty: SgType::Scalar,
                        default: zero_expr(SgType::Scalar),
                    })
                    .collect()
            }
            // Запись (SG21d): у буфера i0..iN — дырки пути; у текстуры
            // «xy» — координата; последний порт v — значение.
            SgNodeKind::FreeStore { path, texture } => {
                let mut ports: Vec<SgPortVal> = if *texture {
                    vec![SgPortVal {
                        name: "xy".into(),
                        ty: SgType::Vec2,
                        default: zero_expr(SgType::Vec2),
                    }]
                } else {
                    (0..path.matches('{').count())
                        .map(|i| SgPortVal {
                            name: format!("i{i}"),
                            ty: SgType::Scalar,
                            default: zero_expr(SgType::Scalar),
                        })
                        .collect()
                };
                ports.push(SgPortVal {
                    name: "v".into(),
                    ty: SgType::Vec4,
                    default: zero_expr(SgType::Vec4),
                });
                ports
            }
            // Приведение (SG23c): вход одной ширины с целью — vec2i(x)
            // принимает vec2f (WGSL-конверсия той же ширины), скалярные
            // касты — скаляр.
            SgNodeKind::Atomic { op, path } => {
                // Дырки пути + значение (у Load значения нет).
                let mut ports: Vec<SgPortVal> = (0..path.matches('{').count())
                    .map(|i| SgPortVal {
                        name: format!("i{i}"),
                        ty: SgType::Scalar,
                        default: zero_expr(SgType::Scalar),
                    })
                    .collect();
                if *op != crate::shader_graph::AtomicOp::Load {
                    ports.push(SgPortVal {
                        name: "v".into(),
                        ty: SgType::Scalar,
                        default: zero_expr(SgType::Scalar),
                    });
                }
                ports
            }
            SgNodeKind::WorkgroupBarrier | SgNodeKind::WorkgroupVar { .. } => Vec::new(),
            SgNodeKind::Cast { ty } => {
                let t = sg_type_of_wgsl(ty);
                vec![SgPortVal {
                    name: "x".into(),
                    ty: t,
                    default: zero_expr(t),
                }]
            }
            // Биткаст (SG24d): та же форма, тип — цель реинтерпретации.
            SgNodeKind::Bitcast { ty } => {
                let t = sg_type_of_wgsl(ty);
                vec![SgPortVal {
                    name: "x".into(),
                    ty: t,
                    default: zero_expr(t),
                }]
            }
            // Discard (SG24d): условие; false — не срабатывает.
            SgNodeKind::Discard => vec![SgPortVal {
                name: "cond".into(),
                ty: SgType::Bool,
                default: "false".into(),
            }],
            // Цикл (SG25): count, каналы init/body (k=0 — легаси-имена без
            // суффикса, порты 0/1/2 неподвижны), предикат cont последним
            // при breakable. Аккумуляторы — любой тип (сплат до доминирующего).
            SgNodeKind::RepeatCore {
                accs, breakable, ..
            } => {
                let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
                let mut ports = vec![SgPortVal {
                    name: "count".into(),
                    ty: SgType::Scalar,
                    default: "1.0".into(),
                }];
                for k in 0..n {
                    let sfx = if k == 0 {
                        String::new()
                    } else {
                        format!("_{k}")
                    };
                    ports.push(SgPortVal {
                        name: format!("init{sfx}"),
                        ty: SgType::Scalar,
                        default: "0.0".into(),
                    });
                    ports.push(SgPortVal {
                        name: format!("body{sfx}"),
                        ty: SgType::Scalar,
                        default: "0.0".into(),
                    });
                }
                if *breakable {
                    ports.push(SgPortVal {
                        name: "cont".into(),
                        ty: SgType::Bool,
                        default: "true".into(),
                    });
                }
                ports
            }
            // Repeat Input: count и компактные initial_0..N. Тело подключается
            // к парной Output, поэтому входов next здесь нет.
            SgNodeKind::RepeatInput { accs, .. } => {
                let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
                let mut ports = vec![SgPortVal {
                    name: "count".into(),
                    ty: SgType::Scalar,
                    default: "1.0".into(),
                }];
                for k in 0..n {
                    let sfx = if k == 0 {
                        String::new()
                    } else {
                        format!("_{k}")
                    };
                    ports.push(SgPortVal {
                        name: format!("init{sfx}"),
                        ty: SgType::Scalar,
                        default: "0.0".into(),
                    });
                }
                ports
            }
            // Repeat Output: компактные next_0..N и необязательный cont.
            SgNodeKind::RepeatOutput {
                accs, breakable, ..
            } => {
                let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
                let mut ports = Vec::with_capacity(n as usize + usize::from(*breakable));
                for k in 0..n {
                    let sfx = if k == 0 {
                        String::new()
                    } else {
                        format!("_{k}")
                    };
                    ports.push(SgPortVal {
                        name: format!("body{sfx}"),
                        ty: SgType::Scalar,
                        default: "0.0".into(),
                    });
                }
                if *breakable {
                    ports.push(SgPortVal {
                        name: "cont".into(),
                        ty: SgType::Bool,
                        default: "true".into(),
                    });
                }
                ports
            }
            // Выход свободного графа: те же правила (SG20a).
            SgNodeKind::FreeOutput { outputs } => outputs
                .iter()
                .map(|p| {
                    let ty = p.sg_type();
                    SgPortVal {
                        name: p.name.clone(),
                        ty,
                        // Явный дефолт пина (SG21e: значения материала в
                        // дефолтах контракта) сильнее нуля типа.
                        default: if p.default.is_empty() {
                            zero_expr(ty)
                        } else {
                            p.default.clone()
                        },
                    }
                })
                .collect(),
            // Кастомный интерполятор (SG27g): вход — значение в varying.
            SgNodeKind::VaryingOut { ty, .. } => vec![SgPortVal {
                name: "value".to_string(),
                ty: *ty,
                default: zero_expr(*ty),
            }],
            // Enum-переключатель (SG27d): порт на вариант, подпись —
            // снапшот options параметра (дефолты как у StaticSwitch).
            SgNodeKind::EnumSwitch { cases, .. } => cases
                .iter()
                .enumerate()
                .map(|(i, label)| SgPortVal {
                    name: if label.is_empty() {
                        format!("вариант {i}")
                    } else {
                        label.clone()
                    },
                    ty: SgType::Scalar,
                    default: "0.0".to_string(),
                })
                .collect(),
            // Текстурные сэмплы: uv (+«слой» у SampleTextureLayer), порт
            // «sampler» (SamplerState; пустой дефолт = легаси-сэмплер ноды)
            // и порты мип-режима по полю mip. Условные порты — прецедент
            // cont у Loop (SG25):Lod/bias — один скаляр, Gradient — ddx+ddy.
            SgNodeKind::SampleTexture { mip, .. }
            | SgNodeKind::ConstantTexture { mip, .. }
            | SgNodeKind::BakedTexture { mip, .. }
            | SgNodeKind::SampleNormal { mip } => {
                let mut ports = vec![
                    SgPortVal {
                        name: "uv".into(),
                        ty: SgType::Vec2,
                        default: "in.uv".into(),
                    },
                    sampler_port_val(),
                ];
                mip_extra_ports(*mip, &mut ports);
                if matches!(self, SgNodeKind::SampleTexture { .. }) {
                    ports.push(texture_asset_port_val());
                }
                ports
            }
            // Трипланар (SG46): позиция+нормаль в одном пространстве (мир по
            // умолчанию; локальная позиция — «Позиция (локальная)»), тайлинг
            // и резкость бленда — скаляры; сэмпл через порт или легаси.
            // Мип-порты — хвост после «sampler» (индекс 5+), как у остальных
            // текстурников; хелпер выбирается по мип-режиму (sg_triplanar*).
            SgNodeKind::TriplanarTexture { mip, .. } | SgNodeKind::TriplanarBaked { mip, .. } => {
                let mut ports = vec![
                    SgPortVal {
                        name: "world".into(),
                        ty: SgType::Vec3,
                        default: "in.world".into(),
                    },
                    SgPortVal {
                        name: "normal".into(),
                        ty: SgType::Vec3,
                        default: "in.normal".into(),
                    },
                    SgPortVal {
                        name: "tiling".into(),
                        ty: SgType::Scalar,
                        default: "1.0".into(),
                    },
                    SgPortVal {
                        name: "sharpness".into(),
                        ty: SgType::Scalar,
                        default: "4.0".into(),
                    },
                    sampler_port_val(),
                ];
                mip_extra_ports(*mip, &mut ports);
                ports.push(texture_asset_port_val());
                ports
            }
            SgNodeKind::SampleTextureArray { mip } => {
                let mut ports = vec![
                    SgPortVal {
                        name: "texture".into(),
                        ty: SgType::TextureArrayRef,
                        default: String::new(),
                    },
                    SgPortVal {
                        name: "uv".into(),
                        ty: SgType::Vec2,
                        default: "in.uv".into(),
                    },
                    SgPortVal {
                        name: "index".into(),
                        ty: SgType::Scalar,
                        default: "0.0".into(),
                    },
                    sampler_port_val(),
                ];
                mip_extra_ports(*mip, &mut ports);
                ports
            }
            SgNodeKind::SampleTextureLayer { mip } => {
                let mut ports = vec![
                    SgPortVal {
                        name: "uv".into(),
                        ty: SgType::Vec2,
                        default: "in.uv".into(),
                    },
                    // Уходит в textureSample дословно (i32-выражение, SG19).
                    SgPortVal {
                        name: "layer".into(),
                        ty: SgType::Scalar,
                        default: "i32(object.info.w + 0.5)".into(),
                    },
                    sampler_port_val(),
                ];
                mip_extra_ports(*mip, &mut ports);
                // Appended after existing ports so old edges keep their indices.
                if *mip == SgMipMode::Lod {
                    ports.push(SgPortVal {
                        name: "slice".into(),
                        ty: SgType::Scalar,
                        default: "-1.0".into(),
                    });
                }
                ports
            }
            // Нормаль из высоты (SG43): 4 тапа по data-слою нормал-карты.
            // Порты uv, offset (шаг в UV), strength, sampler, <мип-порты>.
            SgNodeKind::NormalFromHeight { mip } => {
                let mut ports = vec![
                    SgPortVal {
                        name: "uv".into(),
                        ty: SgType::Vec2,
                        default: "in.uv".into(),
                    },
                    SgPortVal {
                        name: "offset".into(),
                        ty: SgType::Scalar,
                        default: "0.01".into(),
                    },
                    SgPortVal {
                        name: "strength".into(),
                        ty: SgType::Scalar,
                        default: "1.0".into(),
                    },
                    sampler_port_val(),
                ];
                mip_extra_ports(*mip, &mut ports);
                ports.push(texture_asset_port_val());
                ports
            }
            // Элемент массива (42f): индекс едет ребром (динамический).
            SgNodeKind::ParamArray { .. } => {
                vec![SgPortVal {
                    name: "индекс".into(),
                    ty: SgType::Scalar,
                    default: "0.0".to_string(),
                }]
            }
            SgNodeKind::ParamTexture { mip, .. } => {
                let mut ports = vec![
                    SgPortVal {
                        name: "uv".into(),
                        ty: SgType::Vec2,
                        default: "in.uv".into(),
                    },
                    sampler_port_val(),
                ];
                mip_extra_ports(*mip, &mut ports);
                ports
            }
            // Состояние сэмплера: входов нет (настройки — поля варианта),
            // выход «sampler» несёт имя статического пресета.
            SgNodeKind::SamplerState { .. } => Vec::new(),
            _ => Self::static_inputs(self)
                .iter()
                .map(SgPortVal::from_static)
                .collect(),
        }
    }
    /// Статическая таблица входов (без owned-пинов функций, SG19).
    fn static_inputs(&self) -> &'static [SgPort] {
        const SCALAR_IN: &[SgPort] = &[SgPort {
            name: "x",
            ty: SgType::Scalar,
            default: "0.0",
        }];
        const VEC3_IN: &[SgPort] = &[SgPort {
            name: "x",
            ty: SgType::Vec3,
            default: "vec3f(0.0)",
        }];
        match self {
            SgNodeKind::VolumeTexture => &[
                SgPort { name: "uvw", ty: SgType::Vec3, default: "in.local * 0.5 + vec3f(0.5)" },
                SgPort { name: "level", ty: SgType::Scalar, default: "0.0" },
            ],
            // Частица (этап 6): flow-UV системы, UV flipbook-атласа и TBN.
            // Порты — обычные WGSL-значения; хост-параметры (frame/tiles)
            // берутся из varyings/таблицы систем в хелперах particles.wgsl.
            SgNodeKind::ParticleUv => &[SgPort {
                name: "uv",
                ty: SgType::Vec2,
                default: "in.uv",
            }],
            SgNodeKind::ParticleFlow => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "flow",
                    ty: SgType::Vec2,
                    default: "textureSampleLevel(material_data_tex, material_sampler, in.uv, i32(systems[in.system].flags.w + 0.5), 0.0).rg * 2.0 - 1.0",
                },
                SgPort {
                    name: "phase",
                    ty: SgType::Scalar,
                    default: "in.lifetime_t",
                },
                SgPort {
                    name: "strength",
                    ty: SgType::Scalar,
                    default: "systems[in.system].flags.z",
                },
            ],
            SgNodeKind::ParticleWorldNormal => &[SgPort {
                name: "tangent_normal",
                ty: SgType::Vec3,
                default: "vec3f(0.0, 0.0, 1.0)",
            }],
            SgNodeKind::SceneColor | SgNodeKind::SceneDepth => &[SgPort {
                name: "uv",
                ty: SgType::Vec2,
                default: "in.uv",
            }],
            SgNodeKind::SampleTextureLevel => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "level",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::TextureLoad => &[SgPort {
                name: "uv",
                ty: SgType::Vec2,
                default: "in.uv",
            }],
            // Проба экрана (SG52): своя нормаль (волны через
            // «Нормаль T→мир») + ior материала; у Reflect режимы ior не
            // читает, порт держим в обоих режимах — индексы рёбер
            // стабильны при смене режима в «Детали». Roughness (хвост
            // «размытие проб»): 0/не подключён — прежний чёткий сэмпл
            // (бит-в-бит старая эмиссия), иначе сэмпл с LOD по мип-цепочке
            // scene_color — ширина размытия растёт с roughness.
            SgNodeKind::ScreenProbe { .. } => &[
                SgPort {
                    name: "normal",
                    ty: SgType::Vec3,
                    default: "geom_n",
                },
                SgPort {
                    name: "ior",
                    ty: SgType::Scalar,
                    default: "ior",
                },
                SgPort {
                    name: "roughness",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            // Затухание по глубине: дистанция спада в метрах (view-юнитах).
            // Дефолт 0.5 — рабочее значение мягкого стыка вода/земля.
            SgNodeKind::GlassFresnel => &[
                SgPort { name: "normal", ty: SgType::Vec3, default: "geom_n" },
                SgPort { name: "ior", ty: SgType::Scalar, default: "ior" },
            ],
            SgNodeKind::DepthSafeScreenUv => &[SgPort {
                name: "uv", ty: SgType::Vec2, default: "(in.pos.xy * frame.viewport.zw)",
            }],
            SgNodeKind::GlassTransmission | SgNodeKind::GlassCameraTransmittance | SgNodeKind::GlassReflectionTransmittance => &[
                SgPort { name: "uv", ty: SgType::Vec2, default: "(in.pos.xy * frame.viewport.zw)" },
                SgPort { name: "absorption", ty: SgType::Vec3, default: "vec3f(0.35, 0.12, 0.06)" },
                SgPort { name: "max_distance", ty: SgType::Scalar, default: "30.0" },
            ],
            SgNodeKind::GlassTransmittance => &[
                SgPort { name: "uv", ty: SgType::Vec2, default: "(in.pos.xy * frame.viewport.zw)" },
                SgPort { name: "absorption", ty: SgType::Vec3, default: "vec3f(0.35, 0.12, 0.06)" },
                SgPort { name: "max_distance", ty: SgType::Scalar, default: "30.0" },
                SgPort { name: "path_mode", ty: SgType::Scalar, default: "0.0" },
            ],
            SgNodeKind::GlassEntering => &[],
            SgNodeKind::DepthFade => &[SgPort {
                name: "distance",
                ty: SgType::Scalar,
                default: "0.5",
            }],
            // Планарное отражение (Этап 9 доработки): смещение uv —
            // искажение волнами (по образцу one-tap SceneColor: wave-normal.xy
            // × сила). Неподключён — нет искажения (старые графы валидны).
            // Э5: шероховатость — LOD-выборка мип-цепочки зеркала
            // (размытие волн по гладкости); неподключён — LOD 0, строка
            // бит-в-бит прежней эмиссии.
            SgNodeKind::PlanarReflection => &[
                SgPort {
                    name: "offset",
                    ty: SgType::Vec2,
                    default: "vec2f(0.0)",
                },
                SgPort {
                    name: "roughness",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            // TextureDimensions — без входов (размер scene_color).
            // Compute (SG15b): пиксельные входы — f32-vec2, конверсия vec2i
            // внутри ноды; дефолт — пиксель вызова (валиден в cs_main).
            SgNodeKind::DepthLoad | SgNodeKind::Gbuffer1Load | SgNodeKind::ChainLoad => &[SgPort {
                name: "pix",
                ty: SgType::Vec2,
                default: "vec2f(gid.xy)",
            }],
            SgNodeKind::PyramidLoad => &[
                SgPort {
                    name: "pix",
                    ty: SgType::Vec2,
                    default: "vec2f(gid.xy)",
                },
                SgPort {
                    name: "level",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::LinearDepth => &[SgPort {
                name: "depth",
                ty: SgType::Scalar,
                default: "0.0",
            }],
            SgNodeKind::Add
            | SgNodeKind::Subtract
            | SgNodeKind::Multiply
            | SgNodeKind::Divide
            | SgNodeKind::Min
            | SgNodeKind::Max => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Power => &[
                SgPort {
                    name: "base",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "exp",
                    ty: SgType::Scalar,
                    default: "2.0",
                },
            ],
            SgNodeKind::Lerp => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "t",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
            ],
            SgNodeKind::SmoothStep => &[
                SgPort {
                    name: "edge0",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "edge1",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Remap => &[
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "in_min",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "in_max",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "out_min",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "out_max",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::Clamp => &[
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "min",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "max",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::Mod => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            // Целые/битовые (SG23c): скалярные порты, типы текут текстом.
            SgNodeKind::Rem
            | SgNodeKind::BitAnd
            | SgNodeKind::BitOr
            | SgNodeKind::BitXor
            | SgNodeKind::ShiftLeft
            | SgNodeKind::ShiftRight => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::BitwiseNot => SCALAR_IN,
            SgNodeKind::Atan2 => &[
                SgPort {
                    name: "y",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Distance => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Compare { .. } => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Select => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "cond",
                    ty: SgType::Bool,
                    default: "false",
                },
            ],
            SgNodeKind::Branch => &[
                SgPort {
                    name: "cond",
                    ty: SgType::Bool,
                    default: "false",
                },
                SgPort {
                    name: "then",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "else",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::And | SgNodeKind::Or => &[
                SgPort {
                    name: "a",
                    ty: SgType::Bool,
                    default: "true",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Bool,
                    default: "true",
                },
            ],
            SgNodeKind::Not | SgNodeKind::Any | SgNodeKind::All => &[SgPort {
                name: "x",
                ty: SgType::Bool,
                default: "false",
            }],
            SgNodeKind::OneMinus
            | SgNodeKind::Saturate
            | SgNodeKind::Abs
            | SgNodeKind::Fract
            | SgNodeKind::Floor
            | SgNodeKind::Sin
            | SgNodeKind::Cos
            | SgNodeKind::Tan
            | SgNodeKind::Sqrt
            | SgNodeKind::Exp
            | SgNodeKind::Exp2
            | SgNodeKind::Log
            | SgNodeKind::Log2
            | SgNodeKind::InverseSqrt
            | SgNodeKind::Sign
            | SgNodeKind::Ceil
            | SgNodeKind::Round
            | SgNodeKind::Trunc
            | SgNodeKind::Atan
            | SgNodeKind::Asin
            | SgNodeKind::Acos
            | SgNodeKind::Dpdx
            | SgNodeKind::Dpdy
            | SgNodeKind::Fwidth
            | SgNodeKind::Normalize
            | SgNodeKind::Length => SCALAR_IN,
            SgNodeKind::Step => &[
                SgPort {
                    name: "edge",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Dot => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Luminance => &[SgPort {
                name: "c",
                ty: SgType::Vec3,
                default: "vec3f(0.0)",
            }],
            SgNodeKind::Cross | SgNodeKind::Reflect => &[
                SgPort {
                    name: "a",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0, 0.0, 1.0)",
                },
            ],
            SgNodeKind::Fresnel => &[
                SgPort {
                    name: "cos_theta",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "f0",
                    ty: SgType::Scalar,
                    default: "0.04",
                },
            ],
            SgNodeKind::TangentNormalToWorld => &[SgPort {
                name: "normal",
                ty: SgType::Vec3,
                default: "vec3f(0.0, 0.0, 1.0)",
            }],
            // UV-трансформы (SG26a): uv-порт — vec2, дефолт in.uv.
            SgNodeKind::TilingAndOffset => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "tiling",
                    ty: SgType::Vec2,
                    default: "vec2f(1.0)",
                },
                SgPort {
                    name: "offset",
                    ty: SgType::Vec2,
                    default: "vec2f(0.0)",
                },
            ],
            SgNodeKind::Rotate => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "center",
                    ty: SgType::Vec2,
                    default: "vec2f(0.5)",
                },
                SgPort {
                    name: "angle",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::PolarCoordinates => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "center",
                    ty: SgType::Vec2,
                    default: "vec2f(0.5)",
                },
                SgPort {
                    name: "radial",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "length",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::Twirl => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "center",
                    ty: SgType::Vec2,
                    default: "vec2f(0.5)",
                },
                SgPort {
                    name: "strength",
                    ty: SgType::Scalar,
                    default: "10.0",
                },
                SgPort {
                    name: "offset",
                    ty: SgType::Vec2,
                    default: "vec2f(0.0)",
                },
            ],
            SgNodeKind::Spherize => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "center",
                    ty: SgType::Vec2,
                    default: "vec2f(0.5)",
                },
                SgPort {
                    name: "strength",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "offset",
                    ty: SgType::Vec2,
                    default: "vec2f(0.0)",
                },
            ],
            // Флипбук (SG26a): порядок пинов uv, tiles, frame, invert.
            SgNodeKind::Flipbook => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "tiles",
                    ty: SgType::Vec2,
                    default: "vec2f(1.0)",
                },
                SgPort {
                    name: "frame",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "invert",
                    ty: SgType::Bool,
                    default: "false",
                },
            ],
            // Прочие (SG26c).
            SgNodeKind::Refract => &[
                SgPort {
                    name: "i",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
                SgPort {
                    name: "n",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0, 0.0, 1.0)",
                },
                SgPort {
                    name: "eta",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
            ],
            SgNodeKind::IsNaN | SgNodeKind::IsInfinite => SCALAR_IN,
            SgNodeKind::RandomRange => &[
                SgPort {
                    name: "seed",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "min",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "max",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::SawtoothWave | SgNodeKind::SquareWave | SgNodeKind::TriangleWave => {
                SCALAR_IN
            }
            SgNodeKind::Spom => &[
                SgPort { name: "height_map", ty: SgType::TextureAsset2D, default: "" },
                SgPort { name: "sampler", ty: SgType::SamplerState, default: "" },
                SgPort { name: "uv", ty: SgType::Vec2, default: "in.uv" },
                SgPort { name: "thickness_m", ty: SgType::Scalar, default: "0.03" },
                SgPort { name: "reference_depth", ty: SgType::Scalar, default: "0.5" },
                SgPort { name: "min_cos", ty: SgType::Scalar, default: "0.1" },
                SgPort { name: "shadow_strength", ty: SgType::Scalar, default: "1.0" },
                SgPort { name: "min_layers", ty: SgType::Scalar, default: "8.0" },
                SgPort { name: "max_layers", ty: SgType::Scalar, default: "32.0" },
                SgPort { name: "refine_steps", ty: SgType::Scalar, default: "4.0" },
                SgPort { name: "shadow_steps", ty: SgType::Scalar, default: "12.0" },
                SgPort { name: "clip_rect", ty: SgType::Vec4, default: "vec4f(0,0,1,1)" },
                SgPort { name: "clip_uv", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "curvature_threshold", ty: SgType::Scalar, default: "0.05" },
                SgPort { name: "grazing_cos", ty: SgType::Scalar, default: "0.3" },
                SgPort { name: "erosion_strength", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "light_direction", ty: SgType::Vec3, default: "frame.sun_dir.xyz" },
                SgPort { name: "height_channel", ty: SgType::Scalar, default: "0.0" },
            ],
            SgNodeKind::ParallaxOffset => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "view",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0, 0.0, 1.0)",
                },
                SgPort {
                    name: "height",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
                SgPort {
                    name: "scale",
                    ty: SgType::Scalar,
                    default: "0.05",
                },
            ],
            // Градиент (SG26d): вход — позиция по градиенту.
            SgNodeKind::Gradient { .. } => &[SgPort {
                name: "t",
                ty: SgType::Scalar,
                default: "0.5",
            }],
            // ── Семейство нормалей (SG43) ──
            SgNodeKind::NormalStrength => &[
                SgPort {
                    name: "normal",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0, 0.0, 1.0)",
                },
                SgPort {
                    name: "strength",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::NormalBlend => &[
                SgPort {
                    name: "base",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0, 0.0, 1.0)",
                },
                SgPort {
                    name: "detail",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0, 0.0, 1.0)",
                },
            ],
            // ── Цвет (SG44) ──
            SgNodeKind::BlendColor { .. } => &[
                SgPort {
                    name: "base",
                    ty: SgType::Vec4,
                    default: "vec4f(0.0, 0.0, 0.0, 1.0)",
                },
                SgPort {
                    name: "blend",
                    ty: SgType::Vec4,
                    default: "vec4f(1.0)",
                },
            ],
            SgNodeKind::Hue => &[
                SgPort {
                    name: "in",
                    ty: SgType::Vec3,
                    default: "vec3f(0.5)",
                },
                SgPort {
                    name: "offset",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Saturation => &[
                SgPort {
                    name: "in",
                    ty: SgType::Vec3,
                    default: "vec3f(0.5)",
                },
                SgPort {
                    name: "saturation",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::InvertColors => &[
                SgPort {
                    name: "in",
                    ty: SgType::Vec4,
                    default: "vec4f(1.0)",
                },
                SgPort {
                    name: "range",
                    ty: SgType::Vec4,
                    default: "vec4f(1.0)",
                },
            ],
            SgNodeKind::ColorMask => &[
                SgPort {
                    name: "in",
                    ty: SgType::Vec4,
                    default: "vec4f(1.0)",
                },
                SgPort {
                    name: "mask_color",
                    ty: SgType::Vec4,
                    default: "vec4f(1.0)",
                },
                SgPort {
                    name: "range",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "fuzziness",
                    ty: SgType::Scalar,
                    default: "0.1",
                },
            ],
            SgNodeKind::DitherCoverage => &[SgPort {
                name: "uv",
                ty: SgType::Vec2,
                default: "(in.pos.xy * frame.viewport.zw)",
            }],
            SgNodeKind::BlueNoiseScreen => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "(in.pos.xy * frame.viewport.zw)",
                },
                SgPort {
                    name: "channel",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::BlueNoisePosition => &[
                SgPort {
                    name: "position",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
                SgPort {
                    name: "scale",
                    ty: SgType::Scalar,
                    default: "32.0",
                },
                SgPort {
                    name: "channel",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Dither => &[
                SgPort {
                    name: "in",
                    ty: SgType::Vec4,
                    default: "vec4f(0.5)",
                },
                // Экранные UV (как ScreenPosition) — шум по пикселям кадра.
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "(in.pos.xy * frame.viewport.zw)",
                },
                SgPort {
                    name: "amount",
                    ty: SgType::Scalar,
                    default: "0.004",
                },
            ],
            // ── Процедурные формы (SG45) ──
            SgNodeKind::Ellipse => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "width",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
                SgPort {
                    name: "height",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
            ],
            SgNodeKind::RoundedRect => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "width",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
                SgPort {
                    name: "height",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
                SgPort {
                    name: "roundness",
                    ty: SgType::Scalar,
                    default: "0.1",
                },
            ],
            SgNodeKind::Polygon => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "sides",
                    ty: SgType::Scalar,
                    default: "6.0",
                },
                SgPort {
                    name: "width",
                    ty: SgType::Scalar,
                    default: "0.4",
                },
                SgPort {
                    name: "roundness",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Checkerboard => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "color_a",
                    ty: SgType::Vec4,
                    default: "vec4f(0.0, 0.0, 0.0, 1.0)",
                },
                SgPort {
                    name: "color_b",
                    ty: SgType::Vec4,
                    default: "vec4f(1.0)",
                },
                SgPort {
                    name: "frequency",
                    ty: SgType::Vec2,
                    default: "vec2f(1.0)",
                },
            ],
            // Окружение (SG26f): вход — направление сэмпла (мировое;
            // отражение собирается из ViewDirection + Normal).
            SgNodeKind::SampleCubemap { .. } | SgNodeKind::BakedCubemap { .. } => &[SgPort {
                name: "dir",
                ty: SgType::Vec3,
                default: "vec3f(0.0, 1.0, 0.0)",
            }],
            SgNodeKind::StaticSwitch { .. } => &[
                SgPort {
                    name: "true",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "false",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::PointLightByIndex => &[SgPort {
                name: "index",
                ty: SgType::Scalar,
                default: "0.0",
            }],
SgNodeKind::RawShadowAtten | SgNodeKind::ShadowVariance | SgNodeKind::ShadowPenumbra | SgNodeKind::ShadowHitDistance | SgNodeKind::ShadowHistoryConfidence => &[SgPort { name: "world", ty: SgType::Vec3, default: "in.world" }],
            SgNodeKind::ContactShadowAtten => &[
                SgPort {
                    name: "world",
                    ty: SgType::Vec3,
                    default: "in.world",
                },
                SgPort {
                    name: "index",
                    ty: SgType::Scalar,
                    default: "-1.0",
                },
            ],
            SgNodeKind::ShadowAtten => &[
                SgPort {
                    name: "world",
                    ty: SgType::Vec3,
                    default: "in.world",
                },
                SgPort {
                    name: "normal",
                    ty: SgType::Vec3,
                    default: "geom_n",
                },
            ],
            SgNodeKind::SpotAtten => &[
                SgPort {
                    name: "index",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "l",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
            ],
            SgNodeKind::PointShadowAtten => &[
                SgPort {
                    name: "index",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "world",
                    ty: SgType::Vec3,
                    default: "in.world",
                },
                SgPort {
                    name: "n",
                    ty: SgType::Vec3,
                    default: "in.normal",
                },
            ],
            SgNodeKind::SampleIrradiance | SgNodeKind::SampleApvGi => &[
                SgPort {
                    name: "world",
                    ty: SgType::Vec3,
                    default: "in.world",
                },
                SgPort {
                    name: "normal",
                    ty: SgType::Vec3,
                    default: "geom_n",
                },
            ],
            SgNodeKind::SampleReflectionProbe => &[
                SgPort {
                    name: "world",
                    ty: SgType::Vec3,
                    default: "in.world",
                },
                SgPort {
                    name: "normal",
                    ty: SgType::Vec3,
                    default: "geom_n",
                },
                SgPort {
                    name: "view",
                    ty: SgType::Vec3,
                    default: "normalize(frame.camera_pos.xyz - in.world)",
                },
                SgPort {
                    name: "roughness",
                    ty: SgType::Scalar,
                    default: "object.params.x",
                },
            ],
            SgNodeKind::SampleDirectionalGi => &[
                SgPort { name: "uv", ty: SgType::Vec2, default: "(in.pos.xy * frame.viewport.zw)" },
                SgPort { name: "normal", ty: SgType::Vec3, default: "vec3f(0.0)" },
            ],
            SgNodeKind::GiDominantDirection | SgNodeKind::GiDirectionality | SgNodeKind::GiConfidence
            | SgNodeKind::SampleScreenGi | SgNodeKind::SampleSsr => &[SgPort {
                name: "uv",
                ty: SgType::Vec2,
                default: "(in.pos.xy * frame.viewport.zw)",
            }],
            SgNodeKind::WorldFromDepth | SgNodeKind::ViewFromDepth => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "depth",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
            ],
            SgNodeKind::ProjectToUv => &[SgPort {
                name: "view_p",
                ty: SgType::Vec3,
                default: "vec3f(0.0)",
            }],
            SgNodeKind::EdgeFade => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "k",
                    ty: SgType::Scalar,
                    default: "8.0",
                },
            ],
            SgNodeKind::Hash12 => &[SgPort {
                name: "p",
                ty: SgType::Vec2,
                default: "in.uv",
            }],
            SgNodeKind::SkyRadiance => &[
                SgPort {
                    name: "dir",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0, 1.0, 0.0)",
                },
                SgPort {
                    name: "sun_scale",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::OctDecode | SgNodeKind::OctNormalWorld => &[SgPort {
                name: "enc",
                ty: SgType::Vec2,
                default: "vec2f(0.5)",
            }],
            SgNodeKind::PointLightFalloff => &[
                SgPort {
                    name: "dist",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "radius",
                    ty: SgType::Scalar,
                    default: "4.0",
                },
            ],
            SgNodeKind::FresnelSchlickVec => &[
                SgPort {
                    name: "cos_theta",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "f0",
                    ty: SgType::Vec3,
                    default: "vec3f(0.04)",
                },
            ],
            SgNodeKind::AcesTonemap | SgNodeKind::Grade => &[SgPort {
                name: "color",
                ty: SgType::Vec3,
                default: "vec3f(1.0)",
            }],
            SgNodeKind::Vignette => &[
                SgPort {
                    name: "color",
                    ty: SgType::Vec3,
                    default: "vec3f(1.0)",
                },
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
            ],
            // Цикл (SG25): порты динамические, в inputs() — см. выше.
            SgNodeKind::SplitVec2 => &[SgPort {
                name: "v",
                ty: SgType::Vec2,
                default: "vec2f(0.0)",
            }],
            SgNodeKind::SplitVec3 => VEC3_IN,
            SgNodeKind::SplitVec4 => &[SgPort {
                name: "v",
                ty: SgType::Vec4,
                default: "vec4f(0.0)",
            }],
            SgNodeKind::CombineVec3 => &[
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "y",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "z",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::CombineVec2 => &[
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "y",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::CombineVec4 => &[
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "y",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "z",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "w",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            // Вход свизла — vec2/3/4; объявлен vec2 (частый кейс — UV),
            // панель пускает vec3/vec4 мимо строгой таблицы.
            SgNodeKind::Swizzle { .. } => &[SgPort {
                name: "v",
                ty: SgType::Vec2,
                default: "vec2f(0.0)",
            }],
            // Рерут: один вход, тип объявлен скаляром-заглушкой — реальный
            // тип определяет ребро (панель пускает любой, кодоген
            // полиморфен).
            SgNodeKind::Reroute => SCALAR_IN,
            SgNodeKind::DecalOutput => &[
                SgPort { name: "base_color", ty: SgType::Vec3, default: "vec3f(1.0)" },
                SgPort { name: "opacity", ty: SgType::Scalar, default: "1.0" },
                SgPort { name: "normal", ty: SgType::Vec3, default: "vec3f(0.0, 0.0, 1.0)" },
                SgPort { name: "normal_strength", ty: SgType::Scalar, default: "1.0" },
                SgPort { name: "roughness", ty: SgType::Scalar, default: "0.5" },
                SgPort { name: "metallic", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "angle_fade", ty: SgType::Scalar, default: "0.2" },
                SgPort { name: "depth_fade", ty: SgType::Scalar, default: "0.0" },
            ],
            SgNodeKind::VolumeOutput => &[
                SgPort { name: "density", ty: SgType::Scalar, default: "1.0" },
                SgPort { name: "albedo", ty: SgType::Vec3, default: "vec3f(1.0)" },
                SgPort { name: "emission", ty: SgType::Vec3, default: "vec3f(0.0)" },
                SgPort { name: "anisotropy", ty: SgType::Scalar, default: "0.0" },
            ],
            SgNodeKind::SurfaceOutput => &[
                SgPort {
                    name: "base_color",
                    ty: SgType::Vec3,
                    default: "object.albedo.rgb",
                },
                SgPort {
                    name: "roughness",
                    ty: SgType::Scalar,
                    default: "object.params.x",
                },
                SgPort {
                    name: "metallic",
                    ty: SgType::Scalar,
                    default: "object.params.y",
                },
                // Особый случай: дефолт ссылается на уже сгенерированный
                // sg_albedo (эмитится строкой раньше) — семантика дефолтного
                // пути «albedo × интенсивность» сохраняется.
                SgPort {
                    name: "emissive",
                    ty: SgType::Vec3,
                    default: "sg_albedo * object.params.z",
                },
                // Нормал-карта (SG7b): tangent-space, (0,0,1) — геометрическая
                // нормаль (epilogue select возвращает бит-в-бит прежний путь).
                SgPort {
                    name: "normal",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0, 0.0, 1.0)",
                },
                // Кастомное освещение (SG12): 0 — стандартный deferred-свет;
                // 1 — граф сам посчитал прямой свет в emissive (light-пасс
                // пропустит солнце/точечные/ambient); 2 — гасится и GI.
                // Пишется в канал shading model gbuffer2.b (код ×0.5).
                SgPort {
                    name: "custom_lighting",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                // Альфа среза (листва): граф отдаёт альфу (обычно .a альбедо
                // — у сэмпл-нод это порт 1); discard после маркеров шаблона
                // режет фрагмент, если альфа < params3.w. 1.0 = не режется.
                SgPort {
                    name: "alpha",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                // Просвечивание (листва): маска подповерхностного
                // рассеивания → gbuffer2.a; light.wgsl добавляет backlight
                // от солнца/точечных за поверхностью. 0 = выкл.
                SgPort {
                    name: "translucency",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "subsurface_weight",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "subsurface_color",
                    ty: SgType::Vec3,
                    default: "vec3f(1.0)",
                },
                SgPort {
                    name: "subsurface_radius",
                    ty: SgType::Scalar,
                    default: "0.035",
                },
                SgPort {
                    name: "thickness",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "custom_diffuse",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
                SgPort { name: "relief_depth_offset", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "relief_coverage", ty: SgType::Scalar, default: "1.0" },
                SgPort { name: "relief_visibility", ty: SgType::Scalar, default: "1.0" },
            ],
            // Стекло (выход): tint — цвет (смесь проб прелюды по умолчанию
            // выводится в sg_glass_color), alpha — альфа (SG52; оживает при
            // «Смешение = Alpha» в настройках графа, replace пишет как есть).
            SgNodeKind::GlassOutput => &[
                SgPort {
                    name: "tint",
                    ty: SgType::Vec3,
                    default: "vec3f(1.0)",
                },
                SgPort {
                    name: "alpha",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::PostOutput => &[SgPort {
                name: "color",
                ty: SgType::Vec3,
                default: "textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb",
            }],
            // Небо (выход): дефолт — процедурное небо по направлению бейка,
            // правится в граф.
            SgNodeKind::SkyOutput => &[SgPort {
                name: "color",
                ty: SgType::Vec3,
                default: "sky_radiance(sg_sky_dir, 1.0)",
            }],
            // Частица (выход): первые два порта — прежний контракт color/alpha
            // (индексы 0/1 не двигаются); дальше — append-only порты эпилога:
            // normal (тангенс, хостовая normal-карта), lighting (sun+hemi или 1),
            // distortion (смещение экрана px), coverage (множитель покрытия).
            SgNodeKind::ParticleOutput => &[
                SgPort {
                    name: "color",
                    ty: SgType::Vec3,
                    default: "color.rgb",
                },
                SgPort {
                    name: "alpha",
                    ty: SgType::Scalar,
                    default: "color.a",
                },
                SgPort {
                    name: "normal",
                    ty: SgType::Vec3,
                    default: "particle_host_normal",
                },
                SgPort {
                    name: "lighting",
                    ty: SgType::Vec3,
                    default: "particle_default_lighting(in, sg_particle_normal, normal_layer)",
                },
                SgPort {
                    name: "distortion",
                    ty: SgType::Vec2,
                    default: "sg_particle_normal.xy * system.anim.z * aspect",
                },
                SgPort {
                    name: "coverage",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::ComputeOutput => &[SgPort {
                name: "color",
                ty: SgType::Vec4,
                default: "vec4f(1.0)",
            }],
            // Vertex-стадия (SG18b): пины — СМЕЩЕНИЯ в объектном пространстве
            // (как master stack в Unity), прибавляются к вершине после скина.
            // FreeVertexOutput (SG24f) — тот же контракт mesh.wgsl.
            SgNodeKind::VertexOutput | SgNodeKind::FreeVertexOutput => &[
                SgPort {
                    name: "position",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
                SgPort {
                    name: "normal",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
                SgPort {
                    name: "tangent",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
            ],
            // Каст свободного графа (SG20c): скаляр-источник.
            SgNodeKind::Cast { .. } | SgNodeKind::Bitcast { .. } => &[SgPort {
                name: "x",
                ty: SgType::Scalar,
                default: "0.0",
            }],
            // Матричные функции (SG24d): матрица-аргумент (заглушка-скаляр).
            SgNodeKind::MatTranspose | SgNodeKind::MatDeterminant => &[SgPort {
                name: "m",
                ty: SgType::Scalar,
                default: "0.0",
            }],
            _ => &[],
        }
    }

    /// Типы выходных портов по индексу.
    /// Выходные порты (типы). Функциональные ноды (SG19) отдают owned-список.
    pub fn outputs(&self) -> Vec<SgType> {
        match self {
            // Цикл (SG25): out_0..out_{N-1} (реальные ширины выводит
            // кодоген из init/body канала), index, prev_0..prev_{N-1}
            // (значение аккумулятора на входе итерации) — все скаляры-
            // плейсхолдеры.
            SgNodeKind::RepeatCore { accs, .. } => {
                let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS) as usize;
                vec![SgType::Scalar; 2 * n + 1]
            }
            // Repeat Input: index + state_0..N; Repeat Output: result_0..N.
            SgNodeKind::RepeatInput { accs, .. } | SgNodeKind::RepeatOutput { accs, .. } => {
                let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS) as usize;
                vec![
                    SgType::Scalar;
                    n + usize::from(matches!(self, SgNodeKind::RepeatInput { .. }))
                ]
            }
            SgNodeKind::FunctionInput { ty, .. } => vec![sg_type_of_wgsl(ty)],
            // Волна 5.2: выходы Custom WGSL — пины (порядок = порты);
            // неизвестный строкой тип даёт скаляр-порт — комбо редактора
            // знает набор. Фолбэк на legacy out_ty — для ненормализованных
            // данных (нормальная загрузка мигрирует в outputs).
            SgNodeKind::CustomExpr {
                outputs, out_ty, ..
            } => {
                if outputs.is_empty() && !out_ty.is_empty() {
                    vec![sg_type_of_wgsl(out_ty)]
                } else {
                    outputs.iter().map(|p| p.sg_type()).collect()
                }
            }
            // Текстура-объект (волна «Texture2D-пины»): оба материала —
            // пресет-массивы texture_2d_array<f32>.
            SgNodeKind::TextureObject { .. } => vec![SgType::Texture2DArray],
            // Свободные графы (SG20a): чтение поля входа/ресурса — один
            // выход WGSL-типа.
            SgNodeKind::FreeIn { ty, .. } | SgNodeKind::FreeGlobal { ty, .. } => {
                vec![sg_type_of_wgsl(ty)]
            }
            // Каст (SG20c): тип — целевой скаляр.
            SgNodeKind::Cast { ty } | SgNodeKind::Bitcast { ty } => vec![sg_type_of_wgsl(ty)],
            // Матричные функции (SG24d): матрицы — скаляры-заглушки.
            SgNodeKind::MatTranspose | SgNodeKind::MatDeterminant => vec![SgType::Scalar],
            // Discard (SG24d): side-effect, выходов нет.
            SgNodeKind::Discard => Vec::new(),
            // Свободные вызовы/доступы (SG20d): реальные типы проверяет
            // naga — редактору достаточно скаляра-заглушки.
            SgNodeKind::FreeCall { .. } | SgNodeKind::FreeAccess { .. } => {
                vec![SgType::Scalar]
            }
            // Запись (SG21d): side-effect, выходов нет.
            SgNodeKind::FreeStore { .. } => Vec::new(),
            // Кастомный интерполятор (SG27g): In читает varying (один выход
            // типа поля), Out — только вход (пишет в struct VsOut).
            SgNodeKind::VaryingIn { ty, .. } => vec![*ty],
            SgNodeKind::VaryingOut { .. } => Vec::new(),
            // Атомик Load/Add/Exchange дают старое значение (скаляр).
            SgNodeKind::Atomic { op, .. } => match op {
                crate::shader_graph::AtomicOp::Store => Vec::new(),
                _ => vec![SgType::Scalar],
            },
            SgNodeKind::WorkgroupBarrier | SgNodeKind::WorkgroupVar { .. } => Vec::new(),
            SgNodeKind::FunctionCall { rets, .. } => rets.iter().map(|p| p.sg_type()).collect(),
            // SG10c: выходы ноды-подграфа и «Входа подграфа» — из пинов вида;
            // «Выход подграфа» выходов не имеет.
            SgNodeKind::Subgraph { outputs, .. } | SgNodeKind::SubIn { pins: outputs } => {
                outputs.iter().map(|p| p.sg_type()).collect()
            }
            SgNodeKind::SubOut { .. } => Vec::new(),
            // Кастомные параметры (42a/42b): 4 built-in + параметры снапшота —
            // всё скаляры (int-слова прозрачно конвертируются кодогеном).
            SgNodeKind::SurfaceParameters { params }
            | SgNodeKind::MaterialParameters { params } => {
                vec![SgType::Scalar; 4 + params.len()]
            }
            _ => Self::static_outputs(self).to_vec(),
        }
    }

    /// Статическая таблица выходов (без owned-пинов функций, SG19).
    fn static_outputs(&self) -> &'static [SgType] {
        match self {
            SgNodeKind::Uv => &[SgType::Vec2],
            SgNodeKind::WorldPos | SgNodeKind::Normal | SgNodeKind::ObjectAlbedo => &[SgType::Vec3],
            // Vertex-входы (SG18b) и мировой тангент — vec3.
            SgNodeKind::TangentWorld
            | SgNodeKind::VertexPosition
            | SgNodeKind::VertexNormal
            | SgNodeKind::VertexTangent
            | SgNodeKind::VolumePosition
            | SgNodeKind::VolumeUVW => &[SgType::Vec3],
            // Цвет частицы (П4): vec4 (RGB + альфа).
            SgNodeKind::VertexColor | SgNodeKind::ParticleColor => &[SgType::Vec4],
            // Частица (этап 6): одиночный UV и мировая нормаль.
            SgNodeKind::ParticleUv => &[SgType::Vec2],
            SgNodeKind::ParticleWorldNormal => &[SgType::Vec3],
            // Flow-UV: две фазы и вес crossfade.
            SgNodeKind::ParticleFlow => &[SgType::Vec2, SgType::Vec2, SgType::Scalar],
            SgNodeKind::PassTargetRead { .. } => &[SgType::Vec4],
            SgNodeKind::Time
            | SgNodeKind::ParticleLifetime
            | SgNodeKind::ObjectRoughness
            | SgNodeKind::ObjectMetalness
            | SgNodeKind::ObjectEmissive => &[SgType::Scalar],
            // Backward compatible: порт 0 — прежний scalar R/density.
            // Далее добавлены цвет и каналы atlas без сдвига старых рёбер.
            SgNodeKind::VolumeTexture => &[
                SgType::Scalar,
                SgType::Vec3,
                SgType::Scalar,
                SgType::Vec4,
                SgType::Scalar,
                SgType::Scalar,
            ],
            SgNodeKind::SampleTexture { .. }
            | SgNodeKind::ConstantTexture { .. }
            | SgNodeKind::BakedTexture { .. }
            | SgNodeKind::SampleTextureArray { .. }
            | SgNodeKind::SampleTextureLayer { .. } => TEX_OUTS,
            SgNodeKind::MaterialLayer => &[SgType::Scalar],
            SgNodeKind::SampleNormal { .. } => &[SgType::Vec3],
            // Состояние сэмплера: значение — имя статического пресета.
            SgNodeKind::SamplerState { .. } => &[SgType::SamplerState],
            // Текстура-объект / сэмпл объекта (волна «Texture2D-пины»).
            SgNodeKind::TextureObject { .. } => &[SgType::Texture2DArray],
            SgNodeKind::SampleObject => &[SgType::Vec4],
            SgNodeKind::SampleImage { .. } => &[SgType::Vec4],
            SgNodeKind::TextureArrayParameter { .. }
            | SgNodeKind::TextureArrayAsset { .. }
            | SgNodeKind::BakedTextureArrayAsset { .. } => &[SgType::TextureArrayRef],
            SgNodeKind::TextureAsset2D { .. }
            | SgNodeKind::BakedTextureAsset2D { .. }
            | SgNodeKind::TextureAssetParameter { .. } => &[SgType::TextureAsset2D],
            // Окружение (SG26f): сэмпл по направлению → RGB.
            SgNodeKind::SampleCubemap { .. } | SgNodeKind::BakedCubemap { .. } => &[SgType::Vec3],
            // Трипланар (SG46): как у обычного текстурника (SG46c:
            // rgb, a, rgba, r, g, b).
            SgNodeKind::TriplanarTexture { .. } | SgNodeKind::TriplanarBaked { .. } => TEX_OUTS,
            SgNodeKind::SceneColor => &[SgType::Vec3],
            // Линейная глубина — скаляр (полиморфная арифметика с ней
            // доминируется правильно, без «везения» vec*scalar).
            SgNodeKind::SceneDepth => &[SgType::Scalar],
            // Затухание по глубине — множитель 0..1 (на альфу стекла).
            SgNodeKind::GlassFresnel | SgNodeKind::GlassEntering => &[SgType::Scalar],
            SgNodeKind::DepthSafeScreenUv => &[SgType::Vec2],
            SgNodeKind::GlassTransmittance | SgNodeKind::GlassTransmission | SgNodeKind::GlassCameraTransmittance | SgNodeKind::GlassReflectionTransmittance => &[SgType::Vec3],
            SgNodeKind::DepthFade => &[SgType::Scalar],
            SgNodeKind::SampleTextureLevel => &[SgType::Vec3],
            SgNodeKind::TextureLoad => &[SgType::Scalar],
            SgNodeKind::TextureDimensions => &[SgType::Vec2],
            SgNodeKind::PixelCoord => &[SgType::Vec2],
            SgNodeKind::DepthLoad => &[SgType::Scalar],
            SgNodeKind::Gbuffer1Load => &[SgType::Vec3, SgType::Scalar],
            SgNodeKind::PyramidLoad => &[SgType::Scalar],
            SgNodeKind::TextureLevels => &[SgType::Scalar],
            SgNodeKind::FovTan | SgNodeKind::CameraAspect | SgNodeKind::LinearDepth => {
                &[SgType::Scalar]
            }
            SgNodeKind::ChainLoad => &[SgType::Vec4],
            SgNodeKind::SplitVec2 => &[SgType::Scalar, SgType::Scalar],
            SgNodeKind::SplitVec3 => &[SgType::Scalar, SgType::Scalar, SgType::Scalar],
            SgNodeKind::SplitVec4 => &[
                SgType::Scalar,
                SgType::Scalar,
                SgType::Scalar,
                SgType::Scalar,
            ],
            SgNodeKind::CombineVec3 => &[SgType::Vec3],
            SgNodeKind::CombineVec2 => &[SgType::Vec2],
            SgNodeKind::CombineVec4 => &[SgType::Vec4],
            SgNodeKind::Cross => &[SgType::Vec3],
            SgNodeKind::TangentNormalToWorld => &[SgType::Vec3],
            // UV-трансформы и прочие (SG26): фиксированные типы; волны —
            // полиморфные (плейсхолдер из общего `_ => Scalar`).
            SgNodeKind::TilingAndOffset
            | SgNodeKind::Rotate
            | SgNodeKind::PolarCoordinates
            | SgNodeKind::Twirl
            | SgNodeKind::Spherize
            | SgNodeKind::Flipbook
            | SgNodeKind::ParallaxOffset => &[SgType::Vec2],
            SgNodeKind::Spom => &[
                SgType::Vec2,
                SgType::Scalar,
                SgType::Scalar,
                SgType::Scalar,
                SgType::Scalar,
            ],
            SgNodeKind::Refract => &[SgType::Vec3],
            SgNodeKind::RandomRange => &[SgType::Vec4],
            // Детекторы (SG26c): плейсхолдер — реальная ширина bool-семейства
            // выводится кодогеном из входа (Codegen::out_type).
            SgNodeKind::IsNaN | SgNodeKind::IsInfinite => &[SgType::Bool],
            // Экранная геометрия (SG26b): без входов, типы фиксированы.
            SgNodeKind::ScreenPosition => &[SgType::Vec2],
            SgNodeKind::ViewDirection | SgNodeKind::BitangentWorld => &[SgType::Vec3],
            // Проба экрана (SG52): цвет попадания + UV точки.
            SgNodeKind::ScreenProbe { .. } => {
                &[SgType::Vec3, SgType::Vec2, SgType::Scalar, SgType::Scalar]
            }
            // Планарное отражение (Этап 5; Этап 9): цвет зеркального кадра
            // (0) + вес валидности (1): 1 — сэмпл взят, 0 — пасс выключен
            // или uv вне [0,1] (граф миксует фолбэк, напр. SSR-пробу).
            SgNodeKind::PlanarReflection => &[SgType::Vec3, SgType::Scalar],
            SgNodeKind::Gradient { .. } => &[SgType::Vec4],
            // Нормали (SG43): тангенс-нормаль.
            SgNodeKind::NormalStrength
            | SgNodeKind::NormalFromHeight { .. }
            | SgNodeKind::NormalBlend => &[SgType::Vec3],
            // Цвет (SG44): ширины зафиксированы портами.
            SgNodeKind::BlendColor { .. } | SgNodeKind::InvertColors | SgNodeKind::Dither => {
                &[SgType::Vec4]
            }
            SgNodeKind::Hue | SgNodeKind::Saturation => &[SgType::Vec3],
            SgNodeKind::ColorMask | SgNodeKind::BlueNoiseScreen | SgNodeKind::BlueNoisePosition => {
                &[SgType::Scalar]
            }
            SgNodeKind::DitherCoverage => &[SgType::Vec4],
            // Процедурные формы (SG45): маски — скаляр, шахматка — цвет.
            SgNodeKind::Ellipse | SgNodeKind::RoundedRect | SgNodeKind::Polygon => {
                &[SgType::Scalar]
            }
            SgNodeKind::Checkerboard => &[SgType::Vec4],
            SgNodeKind::SunDirection
            | SgNodeKind::SunColor
            | SgNodeKind::AmbientSky
            | SgNodeKind::AmbientGround
            | SgNodeKind::CameraPos
            | SgNodeKind::SampleIrradiance
            | SgNodeKind::SampleReflectionProbe
            | SgNodeKind::SampleScreenGi
            | SgNodeKind::SampleDirectionalGi
            | SgNodeKind::GiDominantDirection
            | SgNodeKind::SampleApvGi
            | SgNodeKind::SampleSsr
            | SgNodeKind::SkyDir => &[SgType::Vec3],
            SgNodeKind::GiDirectionality | SgNodeKind::GiConfidence => &[SgType::Scalar],
            SgNodeKind::NumPointLights
            | SgNodeKind::ContactShadowAtten
            | SgNodeKind::RawShadowAtten
            | SgNodeKind::ShadowVariance
            | SgNodeKind::ShadowPenumbra
            | SgNodeKind::ShadowHitDistance
            | SgNodeKind::ShadowHistoryConfidence
            | SgNodeKind::ShadowAtten
            | SgNodeKind::SpotAtten
            | SgNodeKind::PointShadowAtten => &[SgType::Scalar],
            // Хелперы движка (SG13e): типы зафиксированы сигнатурами
            // функций common.wgsl.
            SgNodeKind::WorldFromDepth
            | SgNodeKind::ViewFromDepth
            | SgNodeKind::SkyRadiance
            | SgNodeKind::OctDecode
            | SgNodeKind::OctNormalWorld
            | SgNodeKind::FresnelSchlickVec
            | SgNodeKind::AcesTonemap
            | SgNodeKind::Grade
            | SgNodeKind::Vignette => &[SgType::Vec3],
            SgNodeKind::ProjectToUv => &[SgType::Vec2],
            SgNodeKind::EdgeFade | SgNodeKind::Hash12 | SgNodeKind::PointLightFalloff => {
                &[SgType::Scalar]
            }
            // Булевы (SG13b): плейсхолдер для панели — реальная ширина
            // выводится кодогеном из входов (Codegen::out_type).
            SgNodeKind::Compare { .. }
            | SgNodeKind::And
            | SgNodeKind::Or
            | SgNodeKind::Not
            | SgNodeKind::Any
            | SgNodeKind::All => &[SgType::Bool],
            // Ветвление (if/else): плейсхолдер-скаляр; реальная ширина —
            // доминанта then/else в Codegen::out_type.
            SgNodeKind::Branch => &[SgType::Scalar],
            // (out — полиморфный, реальный тип в Codegen::out_type; SG25:
            // порты цикла — динамические, в outputs() выше).
            SgNodeKind::PointLightByIndex => &[
                SgType::Vec3,
                SgType::Scalar,
                SgType::Vec3,
                SgType::Vec3,
                SgType::Scalar,
                SgType::Vec2,
            ],
            SgNodeKind::ParamScalar { .. } => &[SgType::Scalar],
            // Глобальный параметр (42e): скаляр из Frame uniform.
            SgNodeKind::ParamGlobal { .. } => &[SgType::Scalar],
            // Элемент массива (42f): скаляр из страницы.
            SgNodeKind::ParamArray { .. } => &[SgType::Scalar],
            SgNodeKind::ParamInt { .. } => &[SgType::Scalar],
            SgNodeKind::ParamBool { .. } => &[SgType::Bool],
            SgNodeKind::ParamVec2 { .. } => &[SgType::Vec2],
            SgNodeKind::ParamVec3 { .. } => &[SgType::Vec3],
            SgNodeKind::ParamColor { .. } => &[SgType::Vec3],
            // Текстурный параметр — как SampleTexture (SG46c: +rgba/r/g/b).
            SgNodeKind::ParamTexture { .. } => TEX_OUTS,
            SgNodeKind::ConstantScalar { .. } => &[],
            SgNodeKind::ConstantColor { .. } => &[],
            SgNodeKind::ConstantVec2 { .. } => &[],
            SgNodeKind::LiteralConstant { value } => match value {
                SgParamValue::Vec2(_) => &[SgType::Vec2],
                SgParamValue::Vec3(_) => &[SgType::Vec3],
                SgParamValue::Color(_) => &[SgType::Vec4],
                SgParamValue::Bool(_) => &[SgType::Bool],
                SgParamValue::Scalar(_) | SgParamValue::Int(_) | SgParamValue::Texture(_) => {
                    &[SgType::Scalar]
                }
            },
            // Виртуальный выход как у Constant* (инлайн в позицию выражения).
            SgNodeKind::NamedConst { .. } => &[],
            SgNodeKind::VolumeOutput | SgNodeKind::DecalOutput => &[],
            SgNodeKind::SurfaceOutput => &[],
            SgNodeKind::MaterialPassOutput { .. } => &[],
            SgNodeKind::GlassOutput => &[],
            SgNodeKind::PostOutput => &[],
            SgNodeKind::SkyOutput => &[],
            SgNodeKind::ParticleOutput => &[],
            SgNodeKind::ComputeOutput => &[],
            SgNodeKind::VertexOutput | SgNodeKind::FreeVertexOutput => &[],
            SgNodeKind::FunctionOutput { .. } => &[],
            SgNodeKind::FreeOutput { .. } => &[],
            SgNodeKind::Cast { .. } => &[],
            // Арифметика и унарные — полиморфные, тип выводится при генерации.
            _ => &[SgType::Scalar],
        }
    }

    /// Число выходов для валидации рёбер: константы имеют один «виртуальный»
    /// выход (инлайнятся литералом, без let — потому outputs() пуст).
    pub fn output_count(&self) -> usize {
        match self {
            SgNodeKind::ConstantScalar { .. }
            | SgNodeKind::ConstantColor { .. }
            | SgNodeKind::ConstantVec2 { .. }
            | SgNodeKind::NamedConst { .. } => 1,
            _ => self.outputs().len(),
        }
    }

    /// Нода доступна только во фрагментных классах (SG15): compute-шаблон
    /// не биндит `in.*`/`object`/материальный массив/scene_color/огни и
    /// не допускает производных (textureSample, dpdx — запрещены WGSL
    /// в compute-стадии).
    pub fn fragment_only(&self) -> bool {
        if let Self::SampleImage { mip, .. } = self {
            return matches!(mip, SgMipMode::Standard | SgMipMode::Bias);
        }
        matches!(
            self,
            SgNodeKind::Spom | SgNodeKind::Uv
                | SgNodeKind::WorldPos
                | SgNodeKind::Normal
                | SgNodeKind::ScreenPosition
                | SgNodeKind::ViewDirection
                | SgNodeKind::BitangentWorld
                // Проба экрана (SG52): скоуп fs_glass (screen_probe,
                // scene_color) — только фрагмент.
                | SgNodeKind::ScreenProbe { .. }
                | SgNodeKind::GlassFresnel
                | SgNodeKind::DepthSafeScreenUv
                | SgNodeKind::GlassTransmittance
                | SgNodeKind::GlassTransmission
                | SgNodeKind::GlassCameraTransmittance
                | SgNodeKind::GlassReflectionTransmittance
                | SgNodeKind::GlassEntering
                // Затухание по глубине: читает g_depth и in.pos — скоуп
                // fs_glass, только фрагмент.
                | SgNodeKind::DepthFade
                // Планарное отражение (Этап 5; Этап 9 — ещё и glass): читает
                // in.world и сэмплит текстуру — только фрагмент; классовый
                // гейт — в кодогене (PlanarParams биндят группы surface/glass).
                | SgNodeKind::PlanarReflection
                | SgNodeKind::ObjectAlbedo
                | SgNodeKind::ObjectRoughness
                | SgNodeKind::ObjectMetalness
                | SgNodeKind::ObjectEmissive
                | SgNodeKind::SampleTexture { .. }
                | SgNodeKind::SampleTextureArray { .. }
                | SgNodeKind::SampleTextureLayer { .. }
                | SgNodeKind::MaterialLayer
                | SgNodeKind::ConstantTexture { .. }
                | SgNodeKind::BakedTexture { .. }
                | SgNodeKind::SampleCubemap { .. }
                | SgNodeKind::BakedCubemap { .. }
                | SgNodeKind::SampleNormal { .. }
                | SgNodeKind::NormalFromHeight { .. }
                | SgNodeKind::ParamTexture { .. }
                // Трипланар (SG46): входы in.world/in.normal/in.local —
                // фрагментные varying'и; хелперы sg_triplanar* всех мип-
                // режимов (textureSample/Level/Bias/Grad) живут во фрагменте.
                | SgNodeKind::TriplanarTexture { .. }
                | SgNodeKind::TriplanarBaked { .. }
                // in.local — фрагментный varying (SG46).
                | SgNodeKind::LocalPosition
                | SgNodeKind::SceneColor
                | SgNodeKind::MaterialPassOutput { .. }
                | SgNodeKind::PassTargetRead { .. }
                | SgNodeKind::SampleObject
                | SgNodeKind::SampleTextureLevel
                | SgNodeKind::NumPointLights
                | SgNodeKind::PointLightByIndex
                | SgNodeKind::ContactShadowAtten
                | SgNodeKind::ShadowAtten
                | SgNodeKind::SpotAtten
                | SgNodeKind::PointShadowAtten
                | SgNodeKind::SampleIrradiance
                | SgNodeKind::SampleReflectionProbe
                | SgNodeKind::SampleScreenGi
                | SgNodeKind::SampleDirectionalGi
                | SgNodeKind::GiDominantDirection
                | SgNodeKind::GiDirectionality
                | SgNodeKind::GiConfidence
                | SgNodeKind::SampleApvGi
                | SgNodeKind::SampleSsr
                | SgNodeKind::TangentNormalToWorld
                | SgNodeKind::Dpdx
                | SgNodeKind::Dpdy
                | SgNodeKind::Fwidth
                // Формы (SG45) и дизеринг: антиалиасинг fwidth / экранные
                // пиксели — производные и in.pos живут только в фрагменте.
                | SgNodeKind::Ellipse
                | SgNodeKind::RoundedRect
                | SgNodeKind::Polygon
                | SgNodeKind::Dither
                | SgNodeKind::BlueNoiseScreen
                | SgNodeKind::BlueNoisePosition
                | SgNodeKind::DitherCoverage
                | SgNodeKind::VolumePosition
                | SgNodeKind::VolumeUVW
                | SgNodeKind::VolumeTexture
                | SgNodeKind::VolumeOutput
                | SgNodeKind::DecalOutput
                | SgNodeKind::SurfaceOutput
                | SgNodeKind::GlassOutput
                | SgNodeKind::PostOutput
                | SgNodeKind::SkyOutput
                | SgNodeKind::ParticleColor
                | SgNodeKind::ParticleLifetime
                | SgNodeKind::ParticleUv
                | SgNodeKind::ParticleFlow
                | SgNodeKind::ParticleWorldNormal
                | SgNodeKind::ParticleOutput
                | SgNodeKind::SkyDir
                // Кастомные параметры (42a/42b): читают буферы блоков по obj —
                // varying живёт только в фрагменте.
                | SgNodeKind::SurfaceParameters { .. }
                | SgNodeKind::MaterialParameters { .. }
        )
    }

    /// Нода доступна только в compute-классе (SG15): chain_out пишет
    /// compute-шаблон, фрагментным его биндинга не достаётся.
    pub fn compute_only(&self) -> bool {
        matches!(
            self,
            SgNodeKind::ComputeOutput
                | SgNodeKind::PixelCoord
                | SgNodeKind::DepthLoad
                | SgNodeKind::Gbuffer1Load
                | SgNodeKind::PyramidLoad
                | SgNodeKind::TextureLevels
                | SgNodeKind::ChainLoad
                // П.3c: атомики/барьер/workgroup-переменные — только compute.
                | SgNodeKind::Atomic { .. }
                | SgNodeKind::WorkgroupBarrier
                | SgNodeKind::WorkgroupVar { .. }
        )
    }

    /// Нода vertex-стадии (SG18b): в фрагментных цепочках запрещена —
    /// vs_pos/vs_nrm/vs_tan живут только внутри vs-функций.
    pub fn vertex_only(&self) -> bool {
        matches!(
            self,
            SgNodeKind::VertexOutput
                | SgNodeKind::VertexPosition
                | SgNodeKind::VertexNormal
                | SgNodeKind::VertexTangent
        )
    }

    /// Структурная нода свободного графа (SG24b): осмысленна только в
    /// Free-классе — ссылается на ресурсы/entry, которых у шаблонных
    /// классов нет (палитра их им не показывает, смена класса — блок).
    /// Discard (SG24d) там же: это стейтмент, у шаблонного кодогена
    /// выражений для него нет.
    pub fn volume_only(&self) -> bool {
        matches!(
            self,
            SgNodeKind::VolumePosition
                | SgNodeKind::VolumeUVW
                | SgNodeKind::VolumeTexture
                | SgNodeKind::VolumeOutput
        )
    }

    /// Decal graphs execute inside a divergent tile loop. Only inputs actually
    /// provided by the decal host and derivative-free expressions are legal.
    pub fn decal_allowed(&self) -> bool {
        use SgNodeKind::*;
        if matches!(
            self,
            SampleTexture { .. } | ConstantTexture { .. } | BakedTexture { .. }
        ) {
            return self.normal_space() == SgNormalSpace::Tangent
                && self.texture_sampler_hint().is_none()
                && self.mip_mode() != SgMipMode::Bias;
        }
        if matches!(self, ParamTexture { .. } | SampleTextureLayer { .. }) {
            return self.mip_mode() != SgMipMode::Bias;
        }
        if matches!(
            self,
            DecalOutput
                | Uv
                | WorldPos
                | LocalPosition
                | Normal
                | ScreenPosition
                | ViewDirection
                | SceneDepth
                | TextureLoad
                | ObjectAlbedo
                | ObjectRoughness
                | ObjectMetalness
                | Time
                | CameraPos
                | SunDirection
                | SunColor
                | AmbientSky
                | AmbientGround
                | FunctionInput { .. }
                | FunctionOutput { .. }
                | FunctionCall { .. }
                | CustomExpr { .. }
                | BlueNoiseScreen
                | BlueNoisePosition
        ) {
            return true;
        }
        self.pure_math()
            && !self.free_only()
            && !self.surface_only()
            && !self.volume_only()
            && !self.sky_only()
            && !self.particle_only()
            && !self.glass_only()
            && !matches!(
                self,
                ObjectEmissive
                    | SamplerState { .. }
                    | TextureObject { .. }
                    | ParamGlobal { .. }
                    | SurfaceParameters { .. }
                    | MaterialParameters { .. }
            )
    }

    pub fn volume_allowed(&self) -> bool {
        if self.volume_only() {
            return true;
        }
        if self.compute_only()
            || self.vertex_only()
            || self.free_only()
            || self.sky_only()
            || self.particle_only()
        {
            return false;
        }
        !matches!(
            self,
            SgNodeKind::ObjectAlbedo
                | SgNodeKind::ObjectRoughness
                | SgNodeKind::ObjectMetalness
                | SgNodeKind::ObjectEmissive
                | SgNodeKind::TangentWorld
                | SgNodeKind::BitangentWorld
                | SgNodeKind::TangentNormalToWorld
                | SgNodeKind::SampleTexture { .. }
                | SgNodeKind::SampleTextureArray { .. }
                | SgNodeKind::SampleTextureLayer { .. }
                | SgNodeKind::ConstantTexture { .. }
                | SgNodeKind::BakedTexture { .. }
                | SgNodeKind::ParamTexture { .. }
                | SgNodeKind::MaterialLayer
                | SgNodeKind::SamplerState { .. }
                | SgNodeKind::TextureObject { .. }
                | SgNodeKind::SampleObject
                | SgNodeKind::SampleNormal { .. }
                | SgNodeKind::NormalFromHeight { .. }
                | SgNodeKind::TriplanarTexture { .. }
                | SgNodeKind::TriplanarBaked { .. }
                | SgNodeKind::SceneColor
                | SgNodeKind::SceneDepth
                | SgNodeKind::SampleTextureLevel
                | SgNodeKind::TextureLoad
                | SgNodeKind::TextureDimensions
                | SgNodeKind::DepthLoad
                | SgNodeKind::Gbuffer1Load
                | SgNodeKind::PyramidLoad
                | SgNodeKind::TextureLevels
                | SgNodeKind::ChainLoad
                | SgNodeKind::ScreenProbe { .. }
                | SgNodeKind::GlassFresnel
                | SgNodeKind::DepthSafeScreenUv
                | SgNodeKind::GlassTransmittance
                | SgNodeKind::GlassTransmission
                | SgNodeKind::GlassCameraTransmittance
                | SgNodeKind::GlassReflectionTransmittance
                | SgNodeKind::GlassEntering
                | SgNodeKind::DepthFade
                | SgNodeKind::PlanarReflection
                | SgNodeKind::SampleCubemap { .. }
                | SgNodeKind::BakedCubemap { .. }
                | SgNodeKind::NumPointLights
                | SgNodeKind::PointLightByIndex
                | SgNodeKind::ContactShadowAtten
                | SgNodeKind::ShadowAtten
                | SgNodeKind::SpotAtten
                | SgNodeKind::PointShadowAtten
                | SgNodeKind::SampleIrradiance
                | SgNodeKind::SampleReflectionProbe
                | SgNodeKind::SampleScreenGi
                | SgNodeKind::SampleDirectionalGi
                | SgNodeKind::GiDominantDirection
                | SgNodeKind::GiDirectionality
                | SgNodeKind::GiConfidence
                | SgNodeKind::SampleApvGi
                | SgNodeKind::SampleSsr
                | SgNodeKind::Dpdx
                | SgNodeKind::Dpdy
                | SgNodeKind::Fwidth
                | SgNodeKind::Ellipse
                | SgNodeKind::RoundedRect
                | SgNodeKind::Polygon
                | SgNodeKind::Dither
                | SgNodeKind::SurfaceOutput
                | SgNodeKind::MaterialPassOutput { .. }
                | SgNodeKind::PassTargetRead { .. }
                | SgNodeKind::GlassOutput
                | SgNodeKind::PostOutput
                | SgNodeKind::SkyOutput
                | SgNodeKind::ParticleOutput
                | SgNodeKind::ComputeOutput
                | SgNodeKind::SurfaceParameters { .. }
                | SgNodeKind::MaterialParameters { .. }
                | SgNodeKind::ParamGlobal { .. }
                | SgNodeKind::ParamArray { .. }
        )
    }

    /// Нода только класса Sky: пины/прелюд живут в шаблоне sky_graph.wgsl
    /// (sg_sky_dir), остальным классам не показываются и запрещены кодогеном.
    pub fn sky_only(&self) -> bool {
        matches!(self, SgNodeKind::SkyOutput | SgNodeKind::SkyDir)
    }

    /// Нода использует varying'и/выход, которые есть только у particle-хоста.
    pub fn particle_only(&self) -> bool {
        matches!(
            self,
            SgNodeKind::ParticleColor
                | SgNodeKind::ParticleLifetime
                | SgNodeKind::ParticleUv
                | SgNodeKind::ParticleFlow
                | SgNodeKind::ParticleWorldNormal
                | SgNodeKind::ParticleOutput
        )
    }

    /// Белый список particle-хоста: object/world/lighting/ресурсные хэндлы
    /// отсекаются до WGSL. Текстуры используют только общий material_sampler
    /// из frame group; пресеты и clamp-сэмплер недоступны. Разрешены
    /// частичные (particle-онли) входы, UV/Time, математика, soft depth-fade,
    /// экранная позиция и frame-свет солнца/ambient (своё освещение).
    pub fn particle_allowed(&self) -> bool {
        if matches!(
            self,
            SgNodeKind::Uv
                | SgNodeKind::Time
                | SgNodeKind::ParticleColor
                | SgNodeKind::ParticleLifetime
                | SgNodeKind::ParticleUv
                | SgNodeKind::ParticleFlow
                | SgNodeKind::ParticleWorldNormal
                | SgNodeKind::ParticleOutput
                // Soft depth-fade частицы: тот же g_depth/in.pos, что у glass
                // (классовый гейт кодогена — только glass/particle).
                | SgNodeKind::DepthFade
                | SgNodeKind::ScreenPosition
                | SgNodeKind::SunDirection
                | SgNodeKind::SunColor
                | SgNodeKind::AmbientSky
                | SgNodeKind::AmbientGround
                | SgNodeKind::ParamTexture { clamp: false, .. }
        ) {
            return true;
        }
        if let SgNodeKind::BakedTexture {
            clamp,
            sampler,
            space,
            ..
        }
        | SgNodeKind::ConstantTexture {
            clamp,
            sampler,
            space,
            ..
        } = self
        {
            return !*clamp && sampler.is_none() && *space == SgNormalSpace::Tangent;
        }
        if matches!(
            self,
            SgNodeKind::FunctionInput { .. }
                | SgNodeKind::FunctionOutput { .. }
                | SgNodeKind::FunctionCall { .. }
                | SgNodeKind::CustomExpr { .. }
                | SgNodeKind::ParamGlobal { .. }
                | SgNodeKind::VertexColor
                | SgNodeKind::SamplerState { .. }
                | SgNodeKind::TextureObject { .. }
        ) || self.free_only()
            || self.surface_only()
            || self.sky_only()
            || self.glass_only()
        {
            return false;
        }
        self.pure_math()
    }

    /// Ноды фиксированного post/glass screen-стека, которых нет в шаблоне
    /// MaterialPass. Чтение кадра там задаётся явно через PassTargetRead —
    /// иначе кодоген сослался бы на отсутствующие scene_color/g_depth.
    /// Screen-dependent GI/SSR is available only in the deferred late pass.
    pub fn late_indirect_only(&self) -> bool {
        matches!(
            self,
            Self::ContactShadowAtten
                | Self::RawShadowAtten
                | Self::ShadowVariance
                | Self::ShadowPenumbra
                | Self::ShadowHitDistance
                | Self::ShadowHistoryConfidence
                | Self::SampleScreenGi
                | Self::SampleSsr
                | Self::SampleDirectionalGi
                | Self::GiDominantDirection
                | Self::GiDirectionality
                | Self::GiConfidence
        )
    }

    pub fn material_pass_unsupported(&self) -> bool {
        self.late_indirect_only()
            || matches!(
                self,
                SgNodeKind::SceneColor
                    | SgNodeKind::SceneDepth
                    | SgNodeKind::SampleTextureLevel
                    | SgNodeKind::TextureLoad
                    | SgNodeKind::TextureDimensions
            )
    }

    /// Нода только класса Glass (SG52): эмиссия ссылается на скоуп fs_glass
    /// (screen_probe/scene_color/прелюда/in.pos) — прочим шаблонам не
    /// показывается и запрещена кодогеном. DepthFade сюда НЕ входит: он
    /// живёт и в particle-хосте (g_depth/in.pos общие), его классовый гейт —
    /// отдельной веткой кодогена (glass | particle).
    pub fn glass_only(&self) -> bool {
        matches!(
            self,
            SgNodeKind::ScreenProbe { .. }
                | SgNodeKind::GlassFresnel
                | SgNodeKind::DepthSafeScreenUv
                | SgNodeKind::GlassTransmittance
                | SgNodeKind::GlassTransmission
                | SgNodeKind::GlassCameraTransmittance
                | SgNodeKind::GlassReflectionTransmittance
                | SgNodeKind::GlassEntering
        )
    }

    /// Нода кастомных интерполяторов (SG27g): varying'и объявляет только
    /// mesh.wgsl (маркеры %SG_VSOUT_*%) — glass/post/compute шаблоны не
    /// трогаем, кодоген такие ноды вне surface отклоняет.
    pub fn surface_only(&self) -> bool {
        matches!(
            self,
            SgNodeKind::Spom
                | SgNodeKind::VaryingOut { .. }
                | SgNodeKind::VaryingIn { .. }
                | SgNodeKind::ContactShadowAtten
                | SgNodeKind::SampleIrradiance
                | SgNodeKind::SampleReflectionProbe
                | SgNodeKind::SampleScreenGi
                | SgNodeKind::SampleDirectionalGi
                | SgNodeKind::GiDominantDirection
                | SgNodeKind::GiDirectionality
                | SgNodeKind::GiConfidence
                | SgNodeKind::SampleApvGi
                | SgNodeKind::SampleSsr
        )
    }

    pub fn free_only(&self) -> bool {
        matches!(
            self,
            SgNodeKind::FreeIn { .. }
                | SgNodeKind::FreeGlobal { .. }
                | SgNodeKind::FreeOutput { .. }
                | SgNodeKind::FreeCall { .. }
                | SgNodeKind::FreeAccess { .. }
                | SgNodeKind::FreeStore { .. }
                | SgNodeKind::Discard
                | SgNodeKind::FreeVertexOutput
        )
    }

    /// Нода допустима в vertex-цепочке (SG18b): только то, чей WGSL валиден
    /// и осмыслен в vs-функции mesh.wgsl — `object`/`frame`/страница
    /// параметров доступны всей модуле, производные (textureSample, dpdx)
    /// в vertex запрещены WGSL, экранных ресурсов у vs нет.
    pub fn vertex_allowed(&self) -> bool {
        if let Self::SampleImage { mip, .. } = self {
            return matches!(mip, SgMipMode::Lod | SgMipMode::Gradient);
        }
        matches!(
            self,
            // Выход и входы стадии.
            SgNodeKind::VertexOutput
                | SgNodeKind::VertexPosition
                | SgNodeKind::VertexNormal
                | SgNodeKind::VertexTangent
                | SgNodeKind::VertexColor // in.color есть в обоих входах (П4)
                // Материал, время и UV — читаются из object/frame/in, в vs есть.
                | SgNodeKind::ObjectAlbedo
                | SgNodeKind::ObjectRoughness
                | SgNodeKind::ObjectMetalness
                | SgNodeKind::ObjectEmissive
                | SgNodeKind::Time
                | SgNodeKind::Uv
                // Константы и динамические параметры (uniform-страница SG8/17a).
                | SgNodeKind::ConstantScalar { .. }
                | SgNodeKind::ConstantColor { .. }
                | SgNodeKind::ConstantVec2 { .. }
                | SgNodeKind::LiteralConstant { .. }
                // Константа графа (SG22e): читает только шапку модуля.
                | SgNodeKind::NamedConst { .. }
                | SgNodeKind::ParamScalar { .. }
                | SgNodeKind::ParamInt { .. }
                | SgNodeKind::ParamBool { .. }
                | SgNodeKind::ParamVec2 { .. }
                | SgNodeKind::ParamVec3 { .. }
                | SgNodeKind::ParamColor { .. }
                // Глобальный параметр (42e): uniform frame.globals читается
                // в любой стадии.
                | SgNodeKind::ParamGlobal { .. }
                // Элемент массива (42f): чтение страницы — любой стадии.
                | SgNodeKind::ParamArray { .. }
                // Переключатель (SG11b) — структурный, сам ресурсов не читает.
                | SgNodeKind::StaticSwitch { .. }
                // Состояние сэмплера — чисто статическое (имя пресета
                // инлайнится в потребителя; let ему невозможен — sampler
                // не value-тип WGSL). Нужно в vertex-цепочках: текстурная
                // нода с мип-режимом LOD берёт сэмплер из порта.
                | SgNodeKind::SamplerState { .. }
                // Интерполятор Out (SG27g) — пишет выходную структуру vs.
                | SgNodeKind::VaryingOut { .. }
                // Цикл (SG12) и Repeat-зона — чистые управляющие конструкции.
                | SgNodeKind::RepeatCore { .. }
                | SgNodeKind::RepeatInput { .. }
                | SgNodeKind::RepeatOutput { .. }
        ) || self.pure_math()
    }

    /// Чистая математика/логика: не читает ни буферов, ни текстур — любой
    /// стадии годится (SG18b).
    fn pure_math(&self) -> bool {
        !self.fragment_only()
            && !self.compute_only()
            && !self.vertex_only()
            && !matches!(
                self,
                // Служебные и не-математические варианты, не входящие в whitelist:
                // SampleNormal и прочие текстуры уже покрыты fragment_only,
                // тут — ноды, читающие экран/свет/камеру и параметры-текстуры.
                // Uv в whitelist (in.uv есть и в vs); WorldPos/Normal —
                // фрагментные поля VsOutGBuffer, в vs их нет.
                SgNodeKind::SceneColor
                    | SgNodeKind::SceneDepth
                    | SgNodeKind::SampleTextureLevel
                    | SgNodeKind::TextureLoad
                    | SgNodeKind::TextureDimensions
                    | SgNodeKind::SunDirection
                    | SgNodeKind::SunColor
                    | SgNodeKind::AmbientSky
                    | SgNodeKind::AmbientGround
                    | SgNodeKind::CameraPos
                    | SgNodeKind::FovTan
                    | SgNodeKind::CameraAspect
                    | SgNodeKind::LinearDepth
                    | SgNodeKind::WorldFromDepth
                    | SgNodeKind::ViewFromDepth
                    | SgNodeKind::SkyRadiance
                    | SgNodeKind::ProjectToUv
                | SgNodeKind::TangentNormalToWorld
                | SgNodeKind::TangentWorld
                | SgNodeKind::WorldPos
                | SgNodeKind::Normal
                // Экранная геометрия (SG26b) — то же фрагментное чтение.
                | SgNodeKind::ScreenPosition
                | SgNodeKind::ViewDirection
                | SgNodeKind::BitangentWorld
            )
    }

    /// Текстура-объект и её сэмпл (волна «Texture2D-пины»): значение
    /// TextureObject — идентификатор пресет-биндинга (инлайнится, let
    /// хэндла невалиден — как SamplerState); SampleObject — Lod-сэмпл
    /// массива (0.0 — безопасен в любом управлении потоком тела функции).
    fn expr_obj(&self, ins: &[String]) -> Option<String> {
        Some(match self {
            SgNodeKind::TextureObject { obj } => match obj {
                SgTextureObj::MaterialColor => "material_tex".into(),
                SgTextureObj::MaterialData => "material_data_tex".into(),
            },
            SgNodeKind::SampleObject => format!(
                "textureSampleLevel({}, {}, {}, {}, 0.0)",
                ins[0], ins[3], ins[1], ins[2]
            ),
            SgNodeKind::SampleImage { view, mip } => view.expression(*mip, ins),
            _ => return None,
        })
    }

    /// WGSL-выражение ноды с подставленными выражениями входов. `dom` —
    /// доминирующий тип входов (сплат литералов: pow требует совпадения).
    /// Категории — цепочка до первого попадания; ноды, эмитящиеся вне expr
    /// (Loop — много-стейтментно в surface_block/Codegen::loop_lines;
    /// Custom WGSL — стейтментами в Codegen::custom_lines; параметры SG8 и
    /// переключатель SG11b — в Codegen::out_expr, им нужны таблица
    /// статов/params), дают пустую строку.
    /// эмиссия выражения узла: единый словарь кодогена шаблонов и свободных
    /// графов (SG20a) — universal-ветка вызывает её же, чтобы значения узлов
    /// совпадали байт-в-байт с шаблонным кодогеном.
    pub(crate) fn expr(&self, ins: &[String], out: usize, dom: SgType) -> String {
        self.expr_obj(ins)
            .or_else(|| self.expr_input(ins, out))
            .or_else(|| self.expr_particle(ins, out))
            .or_else(|| self.expr_compute(ins, out))
            .or_else(|| self.expr_texture(ins, out))
            .or_else(|| self.expr_constant())
            .or_else(|| self.expr_math(ins, dom))
            .or_else(|| self.expr_vector(ins, out))
            .or_else(|| self.expr_frame(ins, out))
            .or_else(|| self.expr_engine(ins))
            .unwrap_or_default()
    }

    /// Атрибуты поверхности и объекта.
    fn expr_input(&self, _ins: &[String], _out: usize) -> Option<String> {
        Some(match self {
            SgNodeKind::Uv => "in.uv".into(),
            SgNodeKind::ParticleColor => "in.color".into(),
            SgNodeKind::ParticleLifetime => "in.lifetime_t".into(),
            SgNodeKind::WorldPos => "in.world".into(),
            SgNodeKind::Normal => "in.normal".into(),
            // Локальная (объектная) позиция во фрагменте (SG46): varying
            // VsOutGBuffer.local — vs_pos после деформаций, до model-трансформа.
            SgNodeKind::LocalPosition => "in.local".into(),
            // Vertex-стадия (SG18b): локалы vs-функции (после скина,
            // до деформации и model-трансформа).
            SgNodeKind::VertexPosition => "vs_pos".into(),
            SgNodeKind::VertexNormal => "vs_nrm".into(),
            SgNodeKind::VertexTangent => "vs_tan".into(),
            // Цвет вершины (П4): varying в обеих стадиях (VsIn.color @6 /
            // VsOut.color @7).
            SgNodeKind::VertexColor => "in.color".into(),
            // Интерполяция вершинного тангента (SG18a); только surface.
            // varying — vec4f (w — знак битангента), нода отдаёт xyz.
            SgNodeKind::TangentWorld => "sg_frame.t".into(),
            // Экранная геометрия (SG26b): in.pos — @builtin(position) из
            // VsOutGBuffer (пиксели таргета, y-down); нормализация —
            // обратный размер из frame.viewport (SG26b). В шаблонах без
            // этих полей нода даст ошибку валидации, как TangentNormalToWorld.
            SgNodeKind::ScreenPosition => "(in.pos.xy * frame.viewport.zw)".into(),
            SgNodeKind::ViewDirection => "normalize(frame.camera_pos.xyz - in.world)".into(),
            // Битангент мира с учётом знака (w·cross), зеркальные UV честны.
            SgNodeKind::BitangentWorld => "sg_frame.b".into(),
            SgNodeKind::Time => "frame.params.x".into(),
            SgNodeKind::VolumePosition => "in.world".into(),
            SgNodeKind::VolumeUVW => "(in.local * 0.5 + vec3f(0.5))".into(),
            SgNodeKind::ObjectAlbedo => "object.albedo.rgb".into(),
            SgNodeKind::ObjectRoughness => "object.params.x".into(),
            SgNodeKind::ObjectMetalness => "object.params.y".into(),
            SgNodeKind::ObjectEmissive => "object.params.z".into(),
            // Аргумент функции (SG19): голый идентификатор параметра
            // эмиттированной fn. Имя валидируется на кодогене.
            SgNodeKind::FunctionInput { name, .. } => name.clone(),
            // Свободные графы (SG20a): поле входа (корень всегда «in») и
            // дословный путь ресурса.
            SgNodeKind::FreeIn { name, .. } => format!("in.{name}"),
            SgNodeKind::FreeGlobal { path, .. } => path.clone(),
            _ => return None,
        })
    }

    /// Частица (этап 6): flipbook/flow UV и мировая нормаль. Хелперы живут
    /// в particles.wgsl (particle_uv/particle_flow_uv/particle_world_normal);
    /// ноды particle-only, поэтому шаблон с ними всегда тот.
    fn expr_particle(&self, ins: &[String], out: usize) -> Option<String> {
        Some(match self {
            SgNodeKind::ParticleUv => format!(
                "particle_uv({}, in.flipbook_frame, systems[in.system].anim.xy, i32(systems[in.system].layers.x + 0.5))",
                ins[0]
            ),
            SgNodeKind::ParticleFlow => match out {
                0 => format!(
                    "particle_flow_uv({}, {}, {}, {}, in.flipbook_frame, systems[in.system].anim.xy, i32(systems[in.system].layers.x + 0.5))",
                    ins[0], ins[1], ins[2], ins[3]
                ),
                1 => format!(
                    "particle_flow_uv({}, {}, ({}) + 0.5, {}, in.flipbook_frame, systems[in.system].anim.xy, i32(systems[in.system].layers.x + 0.5))",
                    ins[0], ins[1], ins[2], ins[3]
                ),
                _ => format!("abs(fract({}) * 2.0 - 1.0)", ins[2]),
            },
            SgNodeKind::ParticleWorldNormal => {
                format!("particle_world_normal(in, {})", ins[0])
            }
            _ => return None,
        })
    }

    /// Compute-ноды (SG15b): textureLoad по фиксированным биндингам
    /// compute_graph.wgsl. textureSample здесь невозможен (нет производных).
    fn expr_compute(&self, ins: &[String], out: usize) -> Option<String> {
        Some(match self {
            SgNodeKind::PixelCoord => "vec2f(gid.xy)".into(),
            SgNodeKind::DepthLoad => format!("textureLoad(g_depth, vec2i({}), 0)", ins[0]),
            SgNodeKind::Gbuffer1Load => {
                let load = format!("textureLoad(g_normal_rough, vec2i({}), 0)", ins[0]);
                match out {
                    0 => format!("{load}.xyz"),
                    _ => format!("{load}.w"),
                }
            }
            SgNodeKind::PyramidLoad => {
                let mip = format!("u32(max({}, 0.0))", ins[1]);
                format!("textureLoad(g_depth_pyramid, vec2i({}), {}).x", ins[0], mip)
            }
            SgNodeKind::TextureLevels => "f32(textureNumLevels(g_depth_pyramid))".into(),
            SgNodeKind::ChainLoad => format!("textureLoad(chain_in, vec2i({}), 0)", ins[0]),
            _ => return None,
        })
    }

    /// Выборки текстур и чтение кадра сцены.
    pub(crate) fn decode_texture_sample(&self, sample: &str, layer: &str, out: usize) -> String {
        if self.tex_type() == SgTexType::Default {
            return tex_out(sample, out);
        }
        // Normal: native BC5 reconstructs +Z; RGB keeps all three channels.
        // нормаль в выбранном пространстве (sg_frame — TBN поверхности; View —
        // ещё поворот frame.view); скалярные (a/r/g/b) — сырые
        // каналы сэмпла.
        let unpacked = format!("sg_material_normal(material_data_tex, {layer}, {sample}.rgb)");
        let normal = match self.normal_space() {
            SgNormalSpace::Tangent => unpacked,
            SgNormalSpace::World => {
                format!("surface_normal_to_world(sg_frame, {unpacked})")
            }
            SgNormalSpace::View => format!(
                "(frame.view * vec4f(surface_normal_to_world(sg_frame, {unpacked}), 0.0)).xyz"
            ),
            // Object: объектная нормал-карта → мировая через normal_mat
            // инстанса (objects.wgsl; object во фрагменте есть у всех
            // surface-шаблонов).
            SgNormalSpace::Object => {
                format!("normalize((object.normal_mat * vec4f({unpacked}, 0.0)).xyz)")
            }
        };
        match out {
            0 => normal,
            1 => format!("{sample}.a"),
            2 => format!("vec4f({normal}, {sample}.a)"),
            n => format!("{sample}.{}", ["r", "g", "b"][(n - 3).min(2)]),
        }
    }

    fn expr_texture(&self, ins: &[String], out: usize) -> Option<String> {
        Some(match self {
            SgNodeKind::VolumeTexture => {
                let sample = format!(
                    "textureSampleLevel(volume_tex, volume_sampler, clamp({}, vec3f(0.0), vec3f(1.0)), max({}, 0.0))",
                    ins[0], ins[1]
                );
                return Some(match out {
                    0 => format!("{sample}.r"),
                    1 => format!("{sample}.rgb"),
                    2 => format!("{sample}.a"),
                    3 => sample,
                    4 => format!("{sample}.g"),
                    _ => format!("{sample}.b"),
                });
            }
            SgNodeKind::SampleTexture { .. }
            | SgNodeKind::ConstantTexture { .. }
            | SgNodeKind::BakedTexture { .. } => {
                // Слой: у SampleTexture — материал (info.w; при ty=Normal —
                // слот нормал-карты params3.x, как у SampleNormal); запечённая
                // — константа; незапечённый ConstantTexture (панель/тесты до
                // extract) — белый слой 0. Сэмплер (SG28b): подключённый
                // SamplerState (ins[sampler]) — статический пресет из
                // SG_PRESETS; без ребра — хинт сэмплинга ноды; без хинта —
                // легаси: repeat общий, clamp по флагу clamp ноды (SG26e).
                let ty = self.tex_type();
                let layer = match self {
                    SgNodeKind::SampleTexture { .. } if ty == SgTexType::Normal => {
                        "i32(object.params3.x + 0.5)".to_string()
                    }
                    SgNodeKind::SampleTexture { .. } => "i32(object.info.w + 0.5)".to_string(),
                    SgNodeKind::BakedTexture { layer, .. } => format!("{layer}"),
                    _ => "0".to_string(),
                };
                let smp = if !ins[1].is_empty() {
                    ins[1].clone()
                } else if let Some(h) = self.texture_sampler_hint() {
                    // Невалидная комбинация хинта отсечена валидацией
                    // check_reachable — unwrap недостижим.
                    h.preset_name().unwrap_or("material_sampler").to_string()
                } else {
                    match self {
                        SgNodeKind::ConstantTexture { clamp: true, .. }
                        | SgNodeKind::BakedTexture { clamp: true, .. } => {
                            "material_sampler_clamp".to_string()
                        }
                        _ => "material_sampler".to_string(),
                    }
                };
                // extra — порты мип-режима (хвост после «sampler»).
                let tex = if ty == SgTexType::Normal {
                    // SG46e: Normal — линейный data-массив (путь запёкся
                    // в DATA-библиотеку), цвет — sRGB material_tex.
                    "material_data_tex"
                } else {
                    "material_tex"
                };
                let sample = tex_sample(tex, &smp, &ins[0], &layer, self.mip_mode(), &ins[2..]);
                self.decode_texture_sample(&sample, &layer, out)
            }
            // Слой — дословно (i32-выражение: ребро от FunctionInput i32
            // или дефолт «слой материала»; скаляр-константа даёт naga-ошибку
            // — тип честно проверяется на компиляции). Порты: uv, layer,
            // sampler, <мип-порты>.
            SgNodeKind::SampleTextureLayer { .. } => {
                // Только surface-шаблон (material_tex/material_sampler);
                // слой — дословно (FunctionInput i32 или дефолт материала).
                let smp = if ins[2].is_empty() {
                    "material_sampler".to_string()
                } else {
                    ins[2].clone()
                };
                let sample = if self.mip_mode() == SgMipMode::Lod
                    && ins.get(4).is_some_and(|slice| slice != "-1.0")
                {
                    format!(
                        "sg_material_sample_slice_level(material_tex, {smp}, {}, i32({}), i32({}), {})",
                        ins[0], ins[1], ins[4], ins[3]
                    )
                } else {
                    tex_sample(
                        "material_tex",
                        &smp,
                        &ins[0],
                        &ins[1],
                        self.mip_mode(),
                        &ins[3..],
                    )
                };
                tex_out(&sample, out)
            }
            SgNodeKind::MaterialLayer => "i32(object.info.w + 0.5)".to_string(),
            // Окружение (SG26f): сэмпл через инжектируемый хелпер
            // sg_env_sample (декларация — SG_ENV_DECLS, слой массива
            // sg_env_tex: запечённый — константа, сырой (панель до extract) —
            // чёрный слой 0).
            SgNodeKind::BakedCubemap { layer } => {
                format!("sg_env_sample({}, {layer})", ins[0])
            }
            SgNodeKind::SampleCubemap { .. } => {
                format!("sg_env_sample({}, 0)", ins[0])
            }
            // Трипланар (SG46): хелпер sg_triplanar (common.wgsl) блендит
            // три выборки material_tex по весам |n|^sharpness. Слой:
            // запечённый — константа; пустой путь — альбедо материала
            // (object.info.w), как у SampleTexture. Сэмплер: порт «sampler»
            // (индекс 4) → хинт → clamp-флаг → легаси. Порты: world, normal,
            // tiling, sharpness, sampler, <мип-порты>. Хелпер выбирается по
            // мип-режиму: sg_triplanar{,_lod,_bias,_grad}.
            SgNodeKind::TriplanarTexture { .. } | SgNodeKind::TriplanarBaked { .. } => {
                let layer = match self {
                    SgNodeKind::TriplanarBaked { layer, .. } => format!("{layer}"),
                    _ => "i32(object.info.w + 0.5)".to_string(),
                };
                let sample = triplanar_sample(
                    "material_tex",
                    self.triplanar_sampler(&ins[4]),
                    &layer,
                    self.mip_mode(),
                    ins,
                );
                tex_out(&sample, out)
            }
            SgNodeKind::SampleNormal { .. } => {
                // Normal semantics are applied after linear filtering on the material data role.
                // Native BC5 supplies only XY; RGB sources keep their actual blue.
                // Декод на сэмпле не применяется — pow не нужен. Сэмплер:
                // пресет из порта «sampler» либо легаси material_sampler
                // (флага clamp у нормал-карты нет). Порты: uv, sampler,
                // <мип-порты>.
                let smp = if ins[1].is_empty() {
                    "material_sampler".to_string()
                } else {
                    ins[1].clone()
                };
                let sample = tex_sample(
                    "material_data_tex",
                    &smp,
                    &ins[0],
                    "i32(object.params3.x + 0.5)",
                    self.mip_mode(),
                    &ins[2..],
                );
                format!("sg_material_normal(material_data_tex, i32(object.params3.x + 0.5), {sample}.rgb)")
            }
            SgNodeKind::NormalFromHeight { .. } => {
                // Нормаль из высоты (SG43): data-слой нормал-карты
                // (params3.x), красный канал = высота [0,1]. Симметричный
                // градиент по 4 тапам; множитель strength / (2·offset) —
                // offset клампится снизу, деление на ноль не даёт NaN.
                // Порты: uv, offset, strength, sampler, <мип-порты>.
                let smp = if ins[3].is_empty() {
                    "material_sampler".to_string()
                } else {
                    ins[3].clone()
                };
                let layer = "i32(object.params3.x + 0.5)";
                let (uv, off, strg) = (&ins[0], &ins[1], &ins[2]);
                let tap = |dx: &str, dy: &str| {
                    format!(
                        "{}.r",
                        tex_sample(
                            "material_data_tex",
                            &smp,
                            &format!("({} + vec2f({} * {}, {} * {}))", uv, off, dx, off, dy),
                            layer,
                            self.mip_mode(),
                            &ins[4..],
                        )
                    )
                };
                let k = format!("({} / (2.0 * max({}, 1e-5)))", strg, off);
                let hl = tap("-1.0", "0.0");
                let hr = tap("1.0", "0.0");
                let hd = tap("0.0", "-1.0");
                let hu = tap("0.0", "1.0");
                format!("normalize(vec3f((({hl}) - ({hr})) * {k}, (({hd}) - ({hu})) * {k}, 1.0))")
            }
            SgNodeKind::GlassFresnel => format!("glass_dielectric_fresnel(unit_rd, {}, {}, exiting)", ins[0], ins[1]),
            SgNodeKind::DepthSafeScreenUv => format!("glass_safe_scene_uv({}, in.pos)", ins[0]),
            SgNodeKind::GlassTransmission => format!("glass_transmittance({}, {}, {}, 0.0, p_view, exiting)", ins[0], ins[1], ins[2]),
            SgNodeKind::GlassCameraTransmittance => format!("glass_transmittance({}, {}, {}, 1.0, p_view, exiting)", ins[0], ins[1], ins[2]),
            SgNodeKind::GlassReflectionTransmittance => format!("glass_transmittance({}, {}, {}, 2.0, p_view, exiting)", ins[0], ins[1], ins[2]),
            SgNodeKind::GlassTransmittance => format!("glass_transmittance({}, {}, {}, {}, p_view, exiting)", ins[0], ins[1], ins[2], ins[3]),
            SgNodeKind::GlassEntering => "glass_entering(exiting)".into(),
            SgNodeKind::SceneColor => format!(
                "textureSampleLevel(scene_color, linear_sampler, {}, 0.0).rgb",
                ins[0]
            ),
            SgNodeKind::SampleTextureLevel => format!(
                "textureSampleLevel(scene_color, linear_sampler, {}, {}).rgb",
                ins[0], ins[1]
            ),
            SgNodeKind::TextureLoad => format!(
                "textureLoad(g_depth, vec2i({} * vec2f(textureDimensions(g_depth))), 0)",
                ins[0]
            ),
            SgNodeKind::SceneDepth => format!(
                "linear_depth(textureLoad(g_depth, vec2i({} * vec2f(textureDimensions(g_depth))), 0))",
                ins[0]
            ),
            // Затухание по глубине: разница линейных глубин сцены и
            // фрагмента (view z вперёд отрицателен — linear_depth даёт
            // положительную дальность). Безусловный textureLoad пикселя
            // (in.pos — @builtin(position) фрагмента), мип 0 — правило
            // divergent flow; небо (d = 1) → far → fade 1. Контакт
            // (diff ≤ 0) → 0, полная непрозрачность — с «distance».
            SgNodeKind::DepthFade => format!(
                "smoothstep(0.0, max({}, 1e-5), linear_depth(textureLoad(g_depth, vec2i(in.pos.xy), 0)) - linear_depth(in.pos.z))",
                ins[0]
            ),
            SgNodeKind::LiteralConstant { value } => literal_value_expr(value)?,
            _ => return None,
        })
    }

    /// Литералы-константы (инлайнятся без let).
    pub(super) fn expr_constant(&self) -> Option<String> {
        Some(match self {
            SgNodeKind::ConstantScalar { value } => fmt_f32(*value),
            SgNodeKind::ConstantColor { value } => format!(
                "vec3f({}, {}, {})",
                fmt_f32(value[0]),
                fmt_f32(value[1]),
                fmt_f32(value[2])
            ),
            SgNodeKind::ConstantVec2 { value } => {
                format!("vec2f({}, {})", fmt_f32(value[0]), fmt_f32(value[1]))
            }
            // Имя константы (SG22e): объявление едет шапкой модуля
            // (ShaderGraph::consts); имя сверяется с таблицей на кодогене.
            SgNodeKind::NamedConst { name, .. } => name.clone(),
            _ => return None,
        })
    }

    /// Арифметика и математические функции (полиморфные по доминирующему
    /// типу входов).
    fn expr_math(&self, ins: &[String], dom: SgType) -> Option<String> {
        Some(match self {
            SgNodeKind::Add => format!("({} + {})", ins[0], ins[1]),
            SgNodeKind::Subtract => format!("({} - {})", ins[0], ins[1]),
            SgNodeKind::Multiply => format!("({} * {})", ins[0], ins[1]),
            SgNodeKind::Divide => format!("({} / {})", ins[0], ins[1]),
            SgNodeKind::Min => format!("min({}, {})", ins[0], ins[1]),
            SgNodeKind::Max => format!("max({}, {})", ins[0], ins[1]),
            SgNodeKind::Power => format!("pow({}, {})", ins[0], ins[1]),
            SgNodeKind::Lerp => format!("mix({}, {}, {})", ins[0], ins[1], ins[2]),
            SgNodeKind::SmoothStep => format!("smoothstep({}, {}, {})", ins[0], ins[1], ins[2]),
            SgNodeKind::Remap => format!(
                "(({} - {}) / max({} - {}, 1e-5)) * ({} - {}) + {}",
                ins[0], ins[1], ins[2], ins[1], ins[4], ins[3], ins[3]
            ),
            SgNodeKind::OneMinus => format!("(1.0 - {})", ins[0]),
            SgNodeKind::Saturate => format!("saturate({})", ins[0]),
            SgNodeKind::Abs => format!("abs({})", ins[0]),
            SgNodeKind::Fract => format!("fract({})", ins[0]),
            SgNodeKind::Floor => format!("floor({})", ins[0]),
            SgNodeKind::Sin => format!("sin({})", ins[0]),
            SgNodeKind::Cos => format!("cos({})", ins[0]),
            SgNodeKind::Tan => format!("tan({})", ins[0]),
            SgNodeKind::Normalize => format!("normalize({})", ins[0]),
            SgNodeKind::Length => format!("length({})", ins[0]),
            SgNodeKind::Step => format!("step({}, {})", ins[0], ins[1]),
            SgNodeKind::Dot => format!("dot({}, {})", ins[0], ins[1]),
            SgNodeKind::Cross => format!("cross({}, {})", ins[0], ins[1]),
            SgNodeKind::Reflect => format!("reflect({}, {})", ins[0], ins[1]),
            SgNodeKind::Fresnel => format!(
                "({} + (1.0 - {}) * pow(1.0 - saturate({}), {}))",
                ins[1],
                ins[1],
                ins[0],
                splat("5.0", SgType::Scalar, dom)
            ),
            SgNodeKind::Clamp => format!("clamp({}, {}, {})", ins[0], ins[1], ins[2]),
            SgNodeKind::Sqrt => format!("sqrt({})", ins[0]),
            SgNodeKind::Exp => format!("exp({})", ins[0]),
            SgNodeKind::Exp2 => format!("exp2({})", ins[0]),
            SgNodeKind::Log => format!("log({})", ins[0]),
            SgNodeKind::Log2 => format!("log2({})", ins[0]),
            SgNodeKind::InverseSqrt => format!("inverseSqrt({})", ins[0]),
            SgNodeKind::Sign => format!("sign({})", ins[0]),
            SgNodeKind::Ceil => format!("ceil({})", ins[0]),
            SgNodeKind::Round => format!("round({})", ins[0]),
            SgNodeKind::Trunc => format!("trunc({})", ins[0]),
            SgNodeKind::Mod => {
                format!("({} - {} * floor({} / {}))", ins[0], ins[1], ins[0], ins[1])
            }
            // Целые/битовые (SG23c): операторы дословно; на f32-портах это
            // эмиттится как есть, типовую корректность проверяет naga.
            SgNodeKind::Rem => format!("({} % {})", ins[0], ins[1]),
            SgNodeKind::BitAnd => format!("({} & {})", ins[0], ins[1]),
            SgNodeKind::BitOr => format!("({} | {})", ins[0], ins[1]),
            SgNodeKind::BitXor => format!("({} ^ {})", ins[0], ins[1]),
            SgNodeKind::ShiftLeft => format!("({} << {})", ins[0], ins[1]),
            SgNodeKind::ShiftRight => format!("({} >> {})", ins[0], ins[1]),
            SgNodeKind::BitwiseNot => format!("(~{})", ins[0]),
            SgNodeKind::Atan => format!("atan({})", ins[0]),
            SgNodeKind::Atan2 => format!("atan2({}, {})", ins[0], ins[1]),
            SgNodeKind::Asin => format!("asin({})", ins[0]),
            SgNodeKind::Acos => format!("acos({})", ins[0]),
            SgNodeKind::Distance => format!("distance({}, {})", ins[0], ins[1]),
            // UV-трансформы (SG26a). Все — чистые выражения над vec2;
            // матрица поворота: col0 = (cos, −sin), col1 = (sin, cos) —
            // положительный угол от +x к +y (UV y-down → визуально по
            // часовой). sqrt в Spherize клампится снизу — вне единичного
            // круга множитель вырождается в (1 − strength), а не NaN.
            SgNodeKind::TilingAndOffset => {
                format!("({} * {} + {})", ins[0], ins[1], ins[2])
            }
            SgNodeKind::Rotate => format!(
                "(({} - {}) * mat2x2f(cos({}), -sin({}), sin({}), cos({})) + {})",
                ins[0], ins[1], ins[2], ins[2], ins[2], ins[2], ins[1]
            ),
            SgNodeKind::PolarCoordinates => format!(
                "vec2f(length({0} - {1}) * {2}, atan2(({0} - {1}).y, ({0} - {1}).x) * 0.15915494309189535 * {3})",
                ins[0], ins[1], ins[2], ins[3]
            ),
            SgNodeKind::Twirl => format!(
                "((({0} - {1}) * mat2x2f(cos({2} * length({0} - {1})), -sin({2} * length({0} - {1})), sin({2} * length({0} - {1})), cos({2} * length({0} - {1}))) + {1} + {3}))",
                ins[0], ins[1], ins[2], ins[3]
            ),
            SgNodeKind::Spherize => format!(
                "({1} + ({0} - {1}) * (1.0 + {2} * (sqrt(max(0.0, 1.0 - dot({0} - {1}, {0} - {1}))) - 1.0)) + {3})",
                ins[0], ins[1], ins[2], ins[3]
            ),
            // Флипбук: GLSL-mod для номера колонки (WGSL-% — trunc-базный,
            // ушёл бы в минус на кадрах ≥ tiles.x); invert — ряды сверху.
            SgNodeKind::Flipbook => format!(
                "(({} + vec2f({} - {}.x * floor({} / {}.x), select(floor({} / {}.x), {}.y - 1.0 - floor({} / {}.x), {}))) / {})",
                ins[0],
                ins[2],
                ins[1],
                ins[2],
                ins[1],
                ins[2],
                ins[1],
                ins[1],
                ins[2],
                ins[1],
                ins[3],
                ins[1]
            ),
            // Прочие (SG26c). IsInfinite: x·0 ≠ 0 ловит и NaN — поэтому
            // дополнительно x = x; ноль сплатится до доминанты (сравнения
            // WGSL не сплатят скаляр сами). & — компонентно, как у Compare.
            SgNodeKind::Refract => format!("refract({}, {}, {})", ins[0], ins[1], ins[2]),
            SgNodeKind::IsNaN => format!("({0} != {0})", ins[0]),
            SgNodeKind::IsInfinite => format!(
                "(({} * 0.0 != {}) & ({} == {}))",
                ins[0],
                splat("0.0", SgType::Scalar, dom),
                ins[0],
                ins[0]
            ),
            // Случайность (SG26c): 4 канала hash12 с разными сдвигами seed —
            // целочисленный хэш без sin, стабилен между GPU; развёртка в
            // диапазон — аффинное преобразование канала.
            SgNodeKind::RandomRange => format!(
                "(vec4f(hash12({0}), hash12({0} + vec2f(1.0, 0.0)), hash12({0} + vec2f(0.0, 1.0)), hash12({0} + vec2f(1.0, 1.0))) * ({2} - {1}) + {1})",
                ins[0], ins[1], ins[2]
            ),
            SgNodeKind::SawtoothWave => format!("fract({})", ins[0]),
            SgNodeKind::SquareWave => {
                format!(
                    "step(fract({}), {})",
                    ins[0],
                    splat("0.5", SgType::Scalar, dom)
                )
            }
            SgNodeKind::TriangleWave => format!("abs(2.0 * fract({}) - 1.0)", ins[0]),
            SgNodeKind::ParallaxOffset => {
                format!("({} + {}.xy * {} * {})", ins[0], ins[1], ins[2], ins[3])
            }
            // Нормали (SG43): strength — renormalize после растяжения xy;
            // blend — whiteout (xy складываются, z перемножается).
            SgNodeKind::NormalStrength => format!(
                "normalize(vec3f(({}).xy * {}, ({}).z))",
                ins[0], ins[1], ins[0]
            ),
            SgNodeKind::NormalBlend => format!(
                "normalize(vec3f(({}).xy + ({}).xy, ({}).z * ({}).z))",
                ins[0], ins[1], ins[0], ins[1]
            ),
            // Цвет (SG44). BlendColor: формула режима на RGB, альфа — от
            // base; Divide/Overlay семейства клампятся против NaN (деление
            // на 0, гладкий выбор ветки WGSL select компонентный).
            SgNodeKind::BlendColor { mode } => {
                let (b, t) = (&ins[0], &ins[1]);
                let rgb = match mode {
                    SgColorBlendMode::Multiply => format!("({b}.rgb * {t}.rgb)"),
                    SgColorBlendMode::Screen => {
                        format!("({b}.rgb + {t}.rgb - {b}.rgb * {t}.rgb)")
                    }
                    SgColorBlendMode::Overlay => format!(
                        "select(2.0 * {b}.rgb * {t}.rgb, 1.0 - 2.0 * (1.0 - {b}.rgb) * (1.0 - {t}.rgb), {b}.rgb <= vec3f(0.5))"
                    ),
                    SgColorBlendMode::HardLight => format!(
                        "select(2.0 * {b}.rgb * {t}.rgb, 1.0 - 2.0 * (1.0 - {b}.rgb) * (1.0 - {t}.rgb), {t}.rgb <= vec3f(0.5))"
                    ),
                    SgColorBlendMode::SoftLight => format!(
                        "((1.0 - 2.0 * {t}.rgb) * {b}.rgb * {b}.rgb + 2.0 * {t}.rgb * {b}.rgb)"
                    ),
                    SgColorBlendMode::Difference => format!("abs({b}.rgb - {t}.rgb)"),
                    SgColorBlendMode::Exclusion => {
                        format!("({b}.rgb + {t}.rgb - 2.0 * {b}.rgb * {t}.rgb)")
                    }
                    SgColorBlendMode::Lighten => format!("max({b}.rgb, {t}.rgb)"),
                    SgColorBlendMode::Darken => format!("min({b}.rgb, {t}.rgb)"),
                    SgColorBlendMode::Add => format!("({b}.rgb + {t}.rgb)"),
                    SgColorBlendMode::Subtract => format!("({b}.rgb - {t}.rgb)"),
                    SgColorBlendMode::Divide => {
                        format!("({b}.rgb / max({t}.rgb, vec3f(1e-5)))")
                    }
                };
                format!("vec4f({rgb}, {b}.a)")
            }
            // Оттенок: вращение Родригеса вокруг серой оси; offset в
            // градусах → радианы литералом π/180.
            SgNodeKind::Hue => {
                let a = format!("({} * 0.017453292519943295)", ins[1]);
                let k = "vec3f(0.5773502691896258)";
                format!(
                    "(({} * cos({a})) + (cross({k}, {}) * sin({a})) + ({k} * dot({k}, {}) * (1.0 - cos({a}))))",
                    ins[0], ins[0], ins[0]
                )
            }
            SgNodeKind::Saturation => format!(
                "mix(vec3f(dot({}, vec3f(0.2126, 0.7152, 0.0722))), {}, {})",
                ins[0], ins[0], ins[1]
            ),
            SgNodeKind::InvertColors => {
                format!("mix({}, (vec4f(1.0) - {}), {})", ins[0], ins[0], ins[1])
            }
            // Маска цвета: расстояние Чебышёва по каналам; smoothstep с
            // edge0 < edge1 (WGSL не определяет обратный порядок), край —
            // fuzziness с клампом снизу.
            SgNodeKind::ColorMask => {
                let d = format!("abs({} - {})", ins[0], ins[1]);
                format!(
                    "(1.0 - smoothstep({r}, ({r}) + max({f}, 1e-5), max(max({d}.x, {d}.y), max({d}.z, {d}.w))))",
                    r = ins[2],
                    f = ins[3],
                    d = d
                )
            }
            // Дизеринг: hash-шум по экранным пикселям (uv [0,1] × размер
            // вьюпорта), ± amount/2 к каналу.
            SgNodeKind::BlueNoiseScreen => format!("sg_blue_noise_screen({}, {})", ins[0], ins[1]),
            SgNodeKind::BlueNoisePosition => format!("sg_blue_noise_position({}, {}, {})", ins[0], ins[1], ins[2]),
            SgNodeKind::DitherCoverage => format!("sg_dither_coverage({})", ins[0]),
            SgNodeKind::Dither => format!(
                "(({} + (hash12(({}) * frame.viewport.zw) - 0.5) * {}))",
                ins[0], ins[1], ins[2]
            ),
            // Формы (SG45): SDF-маски с fwidth-антиалиасингом (кламп
            // ширины края снизу — smoothstep с равными краями не определён).
            // Эллипс: нормированное расстояние, радиусы клампятся снизу.
            SgNodeKind::Ellipse => {
                let d = format!(
                    "length((({}) - vec2f(0.5)) / max(vec2f({}, {}), vec2f(1e-5)))",
                    ins[0], ins[1], ins[2]
                );
                let aa = format!("max(fwidth({d}), 1e-5)");
                format!("(1.0 - smoothstep(0.5 - {aa}, 0.5 + {aa}, {d}))")
            }
            // Скруглённый прямоугольник: box-SDF, width/height — полные
            // размеры, roundness клампится в [0, min(w,h)/2].
            SgNodeKind::RoundedRect => {
                let p = format!(
                    "(({}) - vec2f(0.5)) * vec2f({}, {})",
                    ins[0], ins[1], ins[2]
                );
                let r = format!(
                    "max(0.0, min({}, min({}, {}) * 0.5))",
                    ins[3], ins[1], ins[2]
                );
                let q = format!("(abs({p}) - (vec2f({}, {}) * 0.5 - {r}))", ins[1], ins[2]);
                let d =
                    format!("(length(max({q}, vec2f(0.0))) + min(max({q}.x, {q}.y), 0.0) - {r})");
                let aa = format!("max(fwidth({d}), 1e-5)");
                format!("(1.0 - smoothstep(-{aa}, {aa}, {d}))")
            }
            // Многоугольник: SDF в хелпере common.wgsl (sg_poly_sdf),
            // здесь — маска с fwidth-краем.
            SgNodeKind::Polygon => {
                let d = format!(
                    "sg_poly_sdf(({}) - vec2f(0.5), {}, {}, {})",
                    ins[0], ins[1], ins[2], ins[3]
                );
                let aa = format!("max(fwidth({d}), 1e-5)");
                format!("(1.0 - smoothstep(-{aa}, {aa}, {d}))")
            }
            // Шахматка: GLSL-mod суммы клеток (WGSL-% trunc-базный —
            // ушёл бы в минус на отрицательных UV).
            SgNodeKind::Checkerboard => format!(
                "mix({}, {}, ((floor(({}).x * ({}).x) + floor(({}).y * ({}).y)) % 2.0 + 2.0) % 2.0)",
                ins[1], ins[2], ins[0], ins[3], ins[0], ins[3]
            ),
            // Градиент (SG26d): ключи сортируются по t и добиваются до 4
            // повтором последнего (вырожденные сегменты дают mix(x, x) = x);
            // селекция сегмента — вложенными select, кламп знаменателя
            // защищает от NaN на совпадающих позициях ключей. Валидация
            // ключей (число/конечность) — в Codegen::check_reachable.
            SgNodeKind::Gradient { keys } => {
                let mut ks: Vec<[f32; 5]> = keys.clone();
                ks.sort_by(|a, b| a[4].total_cmp(&b[4]));
                while ks.len() < crate::shader_graph::MAX_GRADIENT_KEYS {
                    let last = *ks.last().unwrap_or(&[1.0; 5]);
                    ks.push(last);
                }
                let lit = |k: &[f32; 5]| {
                    format!(
                        "vec4f({}, {}, {}, {})",
                        fmt_f32(k[0]),
                        fmt_f32(k[1]),
                        fmt_f32(k[2]),
                        fmt_f32(k[3])
                    )
                };
                let (k0, k1, k2, k3) = (&ks[0], &ks[1], &ks[2], &ks[3]);
                let (t0, t1, t2, t3) = (
                    fmt_f32(k0[4]),
                    fmt_f32(k1[4]),
                    fmt_f32(k2[4]),
                    fmt_f32(k3[4]),
                );
                let xc = format!("clamp({}, {}, {})", ins[0], t0, t3);
                let f = |a: &str, b: &str| {
                    format!("saturate(({} - {}) / max({} - {}, 1e-5))", xc, a, b, a)
                };
                format!(
                    "(select(select(mix({k0}, {k1}, {f0}), mix({k1}, {k2}, {f1}), {xc} > {t1}), mix({k2}, {k3}, {f2}), {xc} > {t2}))",
                    k0 = lit(k0),
                    k1 = lit(k1),
                    k2 = lit(k2),
                    k3 = lit(k3),
                    f0 = f(&t0, &t1),
                    f1 = f(&t1, &t2),
                    f2 = f(&t2, &t3),
                    xc = xc,
                    t1 = t1,
                    t2 = t2,
                )
            }
            // Каст свободного графа (SG20c): дословный вызов приведения.
            SgNodeKind::Cast { ty } => format!("{ty}({})", ins[0]),
            // Биткаст (SG24d): реинтерпретация битов.
            SgNodeKind::Bitcast { ty } => format!("bitcast<{ty}>({})", ins[0]),
            // Матричные функции (SG24d).
            SgNodeKind::MatTranspose => format!("transpose({})", ins[0]),
            SgNodeKind::MatDeterminant => format!("determinant({})", ins[0]),
            // Вызов/доступ свободного графа (SG20d).
            SgNodeKind::FreeCall { name, .. } => {
                format!("{name}({})", ins.join(", "))
            }
            SgNodeKind::FreeAccess { path } => {
                let mut out = path.clone();
                for (i, arg) in ins.iter().enumerate() {
                    out = out.replace(&format!("{{{i}}}"), arg);
                }
                out
            }
            // Атомик Store — стейтмент (эмитится в emit_node_lines), тут пусто.
            SgNodeKind::Atomic { op, path } => {
                let holes = path.matches('{').count();
                let mut addr = path.clone();
                for (i, arg) in ins.iter().take(holes).enumerate() {
                    addr = addr.replace(&format!("{{{i}}}"), arg);
                }
                match op {
                    crate::shader_graph::AtomicOp::Load => format!("atomicLoad(&{addr})"),
                    crate::shader_graph::AtomicOp::Add => {
                        format!("atomicAdd(&{addr}, {})", ins[holes])
                    }
                    crate::shader_graph::AtomicOp::Exchange => {
                        format!("atomicExchange(&{addr}, {})", ins[holes])
                    }
                    crate::shader_graph::AtomicOp::Store => String::new(),
                }
            }
            SgNodeKind::Dpdx => format!("dpdx({})", ins[0]),
            SgNodeKind::Dpdy => format!("dpdy({})", ins[0]),
            SgNodeKind::Fwidth => format!("fwidth({})", ins[0]),
            _ => return None,
        })
    }

    /// Сборка/разбор векторов и тангент-фрейм.
    fn expr_vector(&self, ins: &[String], out: usize) -> Option<String> {
        Some(match self {
            SgNodeKind::TangentNormalToWorld => {
                format!("surface_normal_to_world(sg_frame, {})", ins[0])
            }
            SgNodeKind::SplitVec2 => format!("{}.{}", ins[0], ["x", "y"][out]),
            SgNodeKind::SplitVec3 => format!("{}.{}", ins[0], ["x", "y", "z"][out]),
            SgNodeKind::SplitVec4 => format!("{}.{}", ins[0], ["x", "y", "z", "w"][out]),
            SgNodeKind::CombineVec2 => format!("vec2f({}, {})", ins[0], ins[1]),
            SgNodeKind::CombineVec3 => format!("vec3f({}, {}, {})", ins[0], ins[1], ins[2]),
            SgNodeKind::Luminance => {
                format!("dot({}, vec3f(0.2126, 0.7152, 0.0722))", ins[0])
            }
            SgNodeKind::CombineVec4 => {
                format!("vec4f({}, {}, {}, {})", ins[0], ins[1], ins[2], ins[3])
            }
            _ => return None,
        })
    }

    /// Освещение (SG12): значения кадра (Frame-uniform) и хелперы
    /// mesh.wgsl. PointLightByIndex — динамическая индексация
    /// uniform-массива, как в light.wgsl; отрицательный index клампим.
    fn expr_frame(&self, ins: &[String], out: usize) -> Option<String> {
        Some(match self {
            SgNodeKind::SunDirection => "frame.sun_dir.xyz".into(),
            SgNodeKind::SunColor => "(frame.sun_color.rgb * frame.sun_dir.w)".into(),
            SgNodeKind::AmbientSky => "frame.ambient_sky.rgb".into(),
            SgNodeKind::AmbientGround => "frame.ambient_ground.rgb".into(),
            SgNodeKind::CameraPos => "frame.camera_pos.xyz".into(),
            SgNodeKind::FovTan => "frame.fog.z".into(),
            SgNodeKind::CameraAspect => "frame.misc.z".into(),
            SgNodeKind::NumPointLights => "frame.params.w".into(),
            SgNodeKind::ContactShadowAtten => format!("sg_contact_shadow({}, {})", ins[0], ins[1]),
            SgNodeKind::RawShadowAtten => format!("sg_vgsf_raw({})", ins[0]),
            SgNodeKind::ShadowVariance => format!("sg_vgsf_variance({})", ins[0]),
            SgNodeKind::ShadowPenumbra => format!("sg_vgsf_penumbra({})", ins[0]),
            SgNodeKind::ShadowHitDistance => format!("sg_vgsf_hit_distance({})", ins[0]),
            SgNodeKind::ShadowHistoryConfidence => format!("sg_vgsf_confidence({})", ins[0]),
            SgNodeKind::ShadowAtten => format!("sg_custom_shadow({}, {})", ins[0], ins[1]),
            SgNodeKind::SpotAtten => {
                let idx = format!("u32(max({}, 0.0))", ins[0]);
                format!("spot_factor(point_lights[{idx}], {})", ins[1])
            }
            SgNodeKind::PointShadowAtten => {
                let idx = format!("u32(max({}, 0.0))", ins[0]);
                format!(
                    "sg_point_shadow({}, {}, point_lights[{idx}], material_sampler)",
                    ins[1], ins[2]
                )
            }
            SgNodeKind::SampleIrradiance => {
                format!("sg_sample_irradiance({}, {})", ins[0], ins[1])
            }
            SgNodeKind::SampleReflectionProbe => format!(
                "sg_sample_reflection_probe({}, {}, {}, {}, sg_reflection_probe_code(object.params6.w))",
                ins[0], ins[1], ins[2], ins[3]
            ),
            SgNodeKind::SampleDirectionalGi => format!("sg_sample_directional_gi({}, {})", ins[0], ins[1]),
            SgNodeKind::GiDominantDirection => format!("sg_gi_dominant_direction({})", ins[0]),
            SgNodeKind::GiDirectionality => format!("sg_gi_directionality({})", ins[0]),
            SgNodeKind::GiConfidence => format!("sg_gi_confidence({})", ins[0]),
            SgNodeKind::SampleApvGi => format!("sg_sample_apv_gi({}, {})", ins[0], ins[1]),
            SgNodeKind::SampleScreenGi => format!("sg_sample_screen_gi({})", ins[0]),
            SgNodeKind::SampleSsr => format!("sg_sample_ssr({})", ins[0]),
            SgNodeKind::PointLightByIndex => {
                let idx = format!("u32(max({}, 0.0))", ins[0]);
                match out {
                    0 => format!("point_lights[{idx}].pos_radius.xyz"),
                    1 => format!("point_lights[{idx}].pos_radius.w"),
                    2 => format!("point_lights[{idx}].color.rgb"),
                    3 => format!("point_lights[{idx}].dir_kind.xyz"),
                    4 => format!("point_lights[{idx}].dir_kind.w"),
                    _ => format!("point_lights[{idx}].cone.xy"),
                }
            }
            _ => return None,
        })
    }

    /// Хелперы движка (SG13e): вызовы готовых функций common.wgsl — ноль
    /// нового WGSL, единая семантика с рукописными пассами.
    fn expr_engine(&self, ins: &[String]) -> Option<String> {
        Some(match self {
            SgNodeKind::WorldFromDepth => format!("world_pos({}, {})", ins[0], ins[1]),
            SgNodeKind::ViewFromDepth => format!("view_pos({}, {})", ins[0], ins[1]),
            SgNodeKind::ProjectToUv => format!("project_to_uv({})", ins[0]),
            SgNodeKind::EdgeFade => format!("edge_fade({}, {})", ins[0], ins[1]),
            SgNodeKind::Hash12 => format!("hash12({})", ins[0]),
            SgNodeKind::LinearDepth => format!("linear_depth({})", ins[0]),
            SgNodeKind::SkyRadiance => format!("sky_radiance({}, {})", ins[0], ins[1]),
            SgNodeKind::SkyDir => "sg_sky_dir".into(),
            SgNodeKind::OctDecode => format!("oct_decode({})", ins[0]),
            SgNodeKind::OctNormalWorld => format!("oct_normal_world({})", ins[0]),
            SgNodeKind::PointLightFalloff => {
                format!("point_light_falloff({}, {})", ins[0], ins[1])
            }
            SgNodeKind::FresnelSchlickVec => {
                format!("fresnel_schlick({}, {})", ins[0], ins[1])
            }
            SgNodeKind::AcesTonemap => format!("tonemap_aces({})", ins[0]),
            SgNodeKind::Grade => format!("apply_grade({})", ins[0]),
            SgNodeKind::Vignette => format!("apply_vignette({}, {})", ins[0], ins[1]),
            _ => return None,
        })
    }
}

/// Конструктор ноды для палитры: ноды с данными (путь текстуры, маска
/// свизла) создаются с дефолтными полями при клике.
pub type NodeMaker = fn() -> SgNodeKind;

/// Каталог палитры (R3): категория → конструкторы статических нод для меню
/// «Добавить ноду». Единственный источник списка; заголовки — `title()`,
/// фильтры класса (fragment_only/compute_only/vertex_only) применяет панель.
/// Динамические пункты панель дорисовывает сама: кастомные параметры
/// (42a/42b), .gsf (SG19), переключатели (SG11b), параметры (SG8), выходы
/// стадии (SG18b).
pub const NODE_MENU: &[(&str, &[NodeMaker])] = &[
    // Компоновка: точка перенаправления (Reroute в Blender) — разводит
    // провода, кодогену почти прозрачна (один let pass-through).
    ("Компоновка", &[|| SgNodeKind::Reroute]),
    (
        "Входы",
        &[
            || SgNodeKind::Uv,
            || SgNodeKind::ParticleColor,
            || SgNodeKind::ParticleLifetime,
            // Этап 6: particle-онли UV/flow/normal (фильтр kind_allowed).
            || SgNodeKind::ParticleUv,
            || SgNodeKind::ParticleFlow,
            || SgNodeKind::ParticleWorldNormal,
            || SgNodeKind::VolumePosition,
            || SgNodeKind::VolumeUVW,
            || SgNodeKind::WorldPos,
            || SgNodeKind::Normal,
            || SgNodeKind::LocalPosition,
            || SgNodeKind::TangentWorld,
            || SgNodeKind::Time,
            || SgNodeKind::ObjectAlbedo,
            || SgNodeKind::ObjectRoughness,
            || SgNodeKind::ObjectMetalness,
            || SgNodeKind::ObjectEmissive,
            // Глобальный параметр (42e): слово Frame uniform, все классы.
            || SgNodeKind::ParamGlobal {
                name: String::new(),
            },
            // Элемент массива (42f): имя выбирается в «Детали».
            || SgNodeKind::ParamArray {
                name: String::new(),
            },
            // Vertex-стадия (SG18b): входы vs-функции, только surface
            // (фильтр в pick).
            || SgNodeKind::VertexPosition,
            || SgNodeKind::VertexNormal,
            || SgNodeKind::VertexTangent,
            // Цвет вершины (П4): в обеих стадиях — varying VsOut.color.
            || SgNodeKind::VertexColor,
            // Кастомные интерполяторы (SG27g): пишет/читает varying'и
            // поверхности (только surface, фильтр kind_allowed).
            || SgNodeKind::VaryingOut {
                name: "tint".to_string(),
                ty: crate::shader_graph::SgType::Vec3,
            },
            || SgNodeKind::VaryingIn {
                name: "tint".to_string(),
                ty: crate::shader_graph::SgType::Vec3,
            },
            // Направление неба (класс Sky): фильтр kind_allowed — только
            // sky-графам, у остальных шаблон не определяет sg_sky_dir.
            || SgNodeKind::SkyDir,
            // Экранная геометрия (SG26b): экранные UV, взгляд, битангент.
            || SgNodeKind::ScreenPosition,
            // Чтение цели MaterialPass (имя выбирается в «Деталях»).
            || SgNodeKind::PassTargetRead {
                name: String::new(),
                access: SgPassReadAccess::Sample,
            },
            || SgNodeKind::ViewDirection,
            || SgNodeKind::BitangentWorld,
            // Проба экрана (SG52): свои пробы стекла — только glass-графы
            // (kind_allowed скрывает остальным классам).
            || SgNodeKind::ScreenProbe {
                mode: SgProbeMode::Refract,
            },
            || SgNodeKind::ScreenProbe {
                mode: SgProbeMode::Reflect,
            },
            // Градиент (SG26d): функция от t — рядом с Time/Uv.
            || SgNodeKind::Gradient {
                keys: vec![[0.0, 0.0, 0.0, 1.0, 0.0], [1.0, 1.0, 1.0, 1.0, 1.0]],
            },
        ],
    ),
    (
        "Текстуры и экран",
        &[
            || SgNodeKind::SampleTexture {
                mip: SgMipMode::default(),
                ty: SgTexType::default(),
                space: SgNormalSpace::default(),
            },
            || SgNodeKind::SampleTextureLayer {
                mip: SgMipMode::Lod,
            },
            || SgNodeKind::SampleTextureArray {
                mip: SgMipMode::default(),
            },
            || SgNodeKind::TextureArrayAsset {
                path: String::new(),
                role: SgTextureObj::MaterialData,
            },
            || SgNodeKind::TextureAsset2D {
                path: String::new(),
                role: SgTextureObj::MaterialColor,
            },
            || SgNodeKind::ConstantTexture {
                path: String::new(),
                clamp: false,
                mip: SgMipMode::default(),
                sampler: None,
                ty: SgTexType::default(),
                space: SgNormalSpace::default(),
            },
            || SgNodeKind::SamplerState {
                filter: SgSmpFilter::default(),
                wrap: SgSmpWrap::default(),
                aniso: SgSmpAniso::default(),
            },
            // Текстура-объект (волна «Texture2D-пины»): хэндл массива
            // материала — источник текстурных fn-пинов.
            || SgNodeKind::TextureObject {
                obj: SgTextureObj::default(),
            },
            || SgNodeKind::SampleNormal {
                mip: SgMipMode::default(),
            },
            || SgNodeKind::SampleCubemap {
                path: String::new(),
            },
            || SgNodeKind::TriplanarTexture {
                path: String::new(),
                clamp: false,
                mip: SgMipMode::default(),
                sampler: None,
            },
            || SgNodeKind::SceneColor,
            || SgNodeKind::SampleTextureLevel,
            || SgNodeKind::SceneDepth,
            // Затухание по глубине — glass- и particle-графы (гейт кодогена).
            || SgNodeKind::DepthFade,
            || SgNodeKind::GlassFresnel,
            || SgNodeKind::DepthSafeScreenUv,
            || SgNodeKind::GlassTransmittance,
            || SgNodeKind::GlassTransmission,
            || SgNodeKind::GlassCameraTransmittance,
            || SgNodeKind::GlassReflectionTransmittance,
            || SgNodeKind::GlassEntering,
            || SgNodeKind::TextureLoad,
            || SgNodeKind::TextureDimensions,
            || SgNodeKind::LinearDepth,
        ],
    ),
    // UV-трансформы (SG26a): чистая математика над vec2 — любой стадии.
    (
        "UV",
        &[
            || SgNodeKind::TilingAndOffset,
            || SgNodeKind::Rotate,
            || SgNodeKind::PolarCoordinates,
            || SgNodeKind::Twirl,
            || SgNodeKind::Spherize,
            || SgNodeKind::Flipbook,
            || SgNodeKind::ParallaxOffset,
            || SgNodeKind::Spom,
        ],
    ),
    // Семейство нормалей (SG43): усиление / из высоты / смешение
    // тангенс-нормалей.
    (
        "Нормали",
        &[
            || SgNodeKind::NormalStrength,
            || SgNodeKind::NormalFromHeight {
                mip: SgMipMode::default(),
            },
            || SgNodeKind::NormalBlend,
        ],
    ),
    // Цвет (SG44): наложение/оттенок/насыщенность/инверсия/маска/дизеринг.
    (
        "Цвет",
        &[
            || SgNodeKind::BlendColor {
                mode: SgColorBlendMode::default(),
            },
            || SgNodeKind::Hue,
            || SgNodeKind::Saturation,
            || SgNodeKind::InvertColors,
            || SgNodeKind::ColorMask,
            || SgNodeKind::Dither,
            || SgNodeKind::BlueNoiseScreen,
            || SgNodeKind::BlueNoisePosition,
            || SgNodeKind::DitherCoverage,
        ],
    ),
    // Процедуры (SG45): маски-формы по UV.
    (
        "Процедуры",
        &[
            || SgNodeKind::Ellipse,
            || SgNodeKind::RoundedRect,
            || SgNodeKind::Polygon,
            || SgNodeKind::Checkerboard,
        ],
    ),
    // Compute-ноды (SG15b): чтения фиксированных биндингов
    // compute_graph.wgsl — предлагаются только compute-графу
    // (фильтр в pick), категория дублирует это в названии.
    (
        "Compute",
        &[
            || SgNodeKind::PixelCoord,
            || SgNodeKind::DepthLoad,
            || SgNodeKind::Gbuffer1Load,
            || SgNodeKind::PyramidLoad,
            || SgNodeKind::TextureLevels,
            || SgNodeKind::ChainLoad,
        ],
    ),
    (
        "Математика",
        &[
            || SgNodeKind::Add,
            || SgNodeKind::Subtract,
            || SgNodeKind::Multiply,
            || SgNodeKind::Divide,
            || SgNodeKind::Min,
            || SgNodeKind::Max,
            || SgNodeKind::Power,
            || SgNodeKind::Lerp,
            || SgNodeKind::SmoothStep,
            || SgNodeKind::Remap,
            || SgNodeKind::Clamp,
            || SgNodeKind::Step,
            || SgNodeKind::Dot,
            || SgNodeKind::Distance,
            || SgNodeKind::Cross,
            || SgNodeKind::Normalize,
            || SgNodeKind::Length,
            || SgNodeKind::Reflect,
            || SgNodeKind::Refract,
            || SgNodeKind::Fresnel,
            || SgNodeKind::Sqrt,
            || SgNodeKind::InverseSqrt,
            || SgNodeKind::Exp,
            || SgNodeKind::Exp2,
            || SgNodeKind::Log,
            || SgNodeKind::Log2,
            || SgNodeKind::Mod,
            || SgNodeKind::Sign,
            || SgNodeKind::Ceil,
            || SgNodeKind::Round,
            || SgNodeKind::Trunc,
            || SgNodeKind::Atan,
            || SgNodeKind::Atan2,
            || SgNodeKind::Asin,
            || SgNodeKind::Acos,
            // Матричные функции (SG24d): матрицы текут скалярами-заглушками,
            // реальные типы проверяет naga (inverse во фронте naga 30 нет).
            || SgNodeKind::MatTranspose,
            || SgNodeKind::MatDeterminant,
            // Прочие (SG26c): детекторы нечисел, случайность, волны.
            || SgNodeKind::IsNaN,
            || SgNodeKind::IsInfinite,
            || SgNodeKind::RandomRange,
            || SgNodeKind::SawtoothWave,
            || SgNodeKind::SquareWave,
            || SgNodeKind::TriangleWave,
        ],
    ),
    // Хелперы движка (SG13e): вызовы функций common.wgsl — та же
    // семантика, что у рукописных пассов (реконструкция позиций, небо,
    // хэш, ACES/грейд/виньетка композита).
    (
        "Движок",
        &[
            || SgNodeKind::WorldFromDepth,
            || SgNodeKind::ViewFromDepth,
            || SgNodeKind::ProjectToUv,
            || SgNodeKind::EdgeFade,
            || SgNodeKind::Hash12,
            || SgNodeKind::SkyRadiance,
            || SgNodeKind::OctDecode,
            || SgNodeKind::OctNormalWorld,
            || SgNodeKind::PointLightFalloff,
            || SgNodeKind::FresnelSchlickVec,
            || SgNodeKind::AcesTonemap,
            || SgNodeKind::Grade,
            || SgNodeKind::Vignette,
        ],
    ),
    // Логика (SG13b): сравнения и select для ветвлений, any/all —
    // сведе́ние bool-вектора к скаляру (NaN-guard `any(p != p)`).
    (
        "Логика",
        &[
            || SgNodeKind::Compare { op: SgCmp::Less },
            || SgNodeKind::Select,
            || SgNodeKind::Branch,
            || SgNodeKind::And,
            || SgNodeKind::Or,
            || SgNodeKind::Not,
            || SgNodeKind::Any,
            || SgNodeKind::All,
        ],
    ),
    (
        "Функции",
        &[
            || SgNodeKind::OneMinus,
            || SgNodeKind::Saturate,
            || SgNodeKind::Abs,
            || SgNodeKind::Fract,
            || SgNodeKind::Floor,
            || SgNodeKind::Sin,
            || SgNodeKind::Cos,
            || SgNodeKind::Tan,
            || SgNodeKind::TangentNormalToWorld,
            || SgNodeKind::SplitVec2,
            || SgNodeKind::SplitVec3,
            || SgNodeKind::SplitVec4,
            || SgNodeKind::CombineVec2,
            || SgNodeKind::CombineVec3,
            || SgNodeKind::CombineVec4,
            || SgNodeKind::Swizzle {
                mask: "xyz".to_string(),
            },
            || SgNodeKind::Dpdx,
            || SgNodeKind::Dpdy,
            || SgNodeKind::Fwidth,
            || SgNodeKind::Luminance,
        ],
    ),
    (
        "Константы",
        &[
            || SgNodeKind::ConstantScalar { value: 0.5 },
            || SgNodeKind::ConstantColor {
                value: [1.0, 1.0, 1.0],
            },
            || SgNodeKind::ConstantVec2 { value: [0.0, 0.0] },
        ],
    ),
    // Освещение (SG12): данные света кадра + аттенюация тени. Ноды
    // читают те же uniform, что и deferred-пасс; точечные — через тело
    // цикла (PointLightByIndex живёт внутри Loop).
    (
        "Освещение",
        &[
            || SgNodeKind::SunDirection,
            || SgNodeKind::SunColor,
            || SgNodeKind::AmbientSky,
            || SgNodeKind::AmbientGround,
            || SgNodeKind::CameraPos,
            || SgNodeKind::FovTan,
            || SgNodeKind::CameraAspect,
            || SgNodeKind::NumPointLights,
            || SgNodeKind::PointLightByIndex,
            || SgNodeKind::ShadowAtten,
            || SgNodeKind::ContactShadowAtten,
            || SgNodeKind::RawShadowAtten,
            || SgNodeKind::ShadowVariance,
            || SgNodeKind::ShadowPenumbra,
            || SgNodeKind::ShadowHitDistance,
            || SgNodeKind::ShadowHistoryConfidence,
            || SgNodeKind::SpotAtten,
            || SgNodeKind::PointShadowAtten,
            || SgNodeKind::SampleIrradiance,
            || SgNodeKind::SampleReflectionProbe,
            || SgNodeKind::SampleScreenGi,
            || SgNodeKind::SampleDirectionalGi,
            || SgNodeKind::GiDominantDirection,
            || SgNodeKind::GiDirectionality,
            || SgNodeKind::GiConfidence,
            || SgNodeKind::SampleApvGi,
            || SgNodeKind::SampleSsr,
        ],
    ),
    // Единственная пользовательская форма цикла — Repeat-зона из двух нод.
    (
        "Циклы",
        &[|| SgNodeKind::RepeatInput {
            zone: 0,
            accs: 1,
            breakable: false,
        }],
    ),
    // Целые/битовые (SG23c): остались от импорта рукописных шейдеров
    // (хэши, маски); на f32-значениях бессмысленны — типы проверяет naga.
    (
        "Биты",
        &[
            || SgNodeKind::Rem,
            || SgNodeKind::BitAnd,
            || SgNodeKind::BitOr,
            || SgNodeKind::BitXor,
            || SgNodeKind::ShiftLeft,
            || SgNodeKind::ShiftRight,
            || SgNodeKind::BitwiseNot,
            // Биткаст (SG24d): реинтерпретация битов той же ширины.
            || SgNodeKind::Bitcast {
                ty: "i32".to_string(),
            },
        ],
    ),
    // Свободные (SG24b): структурные ноды Free-класса — поля входа,
    // ресурсы, вызовы, индексируемые доступы и записи. Остальным классам
    // не показываются (free_only, фильтр в pick).
    (
        "Свободные",
        &[
            || SgNodeKind::FreeIn {
                name: "uv".to_string(),
                ty: "vec2f".to_string(),
            },
            || SgNodeKind::FreeGlobal {
                path: String::new(),
                ty: "vec3f".to_string(),
            },
            || SgNodeKind::FreeCall {
                name: String::new(),
                args: 1,
            },
            || SgNodeKind::FreeAccess {
                path: String::new(),
            },
            || SgNodeKind::FreeStore {
                path: String::new(),
                texture: false,
            },
            // Discard (SG24d): условный отказ фрагмента.
            || SgNodeKind::Discard,
        ],
    ),
    // Оформление (SG27a): заметки-стикеры на холсте — всех классов
    // (кодоген не трогают).
    (
        "Оформление",
        &[|| SgNodeKind::StickyNote {
            title: String::new(),
            text: String::new(),
            color: crate::shader_graph::default_note_color(),
        }],
    ),
];
