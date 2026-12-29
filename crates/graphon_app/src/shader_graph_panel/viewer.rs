//! SnarlViewer: GraphViewer + pin-хелперы, node_category, port_match (этап R9: механический вынос из shader_graph_panel.rs без изменения логики).
use super::*;

pub(crate) fn node_id(snarl: &Snarl<SgNode>, idx: egui_snarl::NodeId) -> u64 {
    snarl.get_node(idx).map(|n| n.id).unwrap_or(0)
}

/// Цвет пина по типу (скаляр — серый, векторы — теплее, булевы — фиолетовые).
/// Палитра общая с визуальным скриптом — theme::PIN_*.
pub(crate) fn pin_color(t: SgType) -> egui::Color32 {
    match t {
        SgType::Scalar => crate::theme::PIN_SCALAR,
        SgType::Vec2 => crate::theme::PIN_VEC2,
        SgType::Vec3 => crate::theme::PIN_VEC3,
        SgType::Vec4 => crate::theme::PIN_VEC4,
        SgType::Bool => crate::theme::PIN_BOOLV,
        SgType::BoolVec2 => crate::theme::PIN_BOOLV2,
        SgType::BoolVec3 => crate::theme::PIN_BOOLV3,
        SgType::BoolVec4 => crate::theme::PIN_BOOLV4,
        SgType::SamplerState => crate::theme::PIN_SAMPLER,
        SgType::Matrix4 => crate::theme::PIN_MATRIX,
        SgType::Texture2DArray
        | SgType::Image(_)
        | SgType::TextureAsset2D
        | SgType::TextureArrayRef => crate::theme::PIN_TEXTURE,
    }
}

pub(crate) fn pin_info(t: SgType) -> PinInfo {
    PinInfo::circle().with_fill(pin_color(t))
}

/// Пин ноды графа: обычный круг либо пин рерута (кольцо на конце провода).
/// Обёртка нужна, потому что `show_input`/`show_output` возвращают один
/// конкретный тип `impl SnarlPin`.
pub(crate) enum SgPin {
    Info(PinInfo),
    Reroute(ReroutePin),
}

impl SnarlPin for SgPin {
    fn draw(
        self,
        snarl_style: &SnarlStyle,
        style: &egui::Style,
        rect: egui::Rect,
        painter: &egui::Painter,
    ) -> PinWireInfo {
        match self {
            SgPin::Info(info) => info.draw(snarl_style, style, rect, painter),
            SgPin::Reroute(dot) => dot.draw(rect, painter),
        }
    }
}

/// Пин рерута Unity-стиля: тёмное кольцо со светлой точкой на конце
/// провода (цвет типа несёт сам провод). Хит-зоны пинов — левая (вход)
/// и правая (выход) половины ноды и не пересекаются: бросок провода на
/// капсулу ловит вход, перетаскивание от неё — выход.
pub(crate) struct ReroutePin {
    pub(crate) color: egui::Color32,
    /// Сторона ноды: вход слева — +1, выход справа — −1. Выход ещё и
    /// подмалёвывает светлую правую половину капсулы (рисование пинов идёт
    /// поверх рамки ноды). Центр пина — центр ячейки: ±SNARL_PIN_SIZE/2 от
    /// середины ноды (шаг колонок = пин, зазор между колонками ужат до нуля).
    pub(crate) side: f32,
}

impl ReroutePin {
    fn draw(self, rect: egui::Rect, painter: &egui::Painter) -> PinWireInfo {
        // snarl подсвечивает пин, растягивая хит-рект в 1.2 раза — по этому
        // и ловим наведение (в спокойном состоянии он равен SNARL_PIN_SIZE).
        let hovered = rect.width() > crate::theme::SNARL_PIN_SIZE as f32 + 0.5;
        let pin = crate::theme::SNARL_PIN_SIZE as f32;
        let center = rect.center();
        if self.side < 0.0 {
            // Правая половина капсулы: квадрат пина, прижатый к выходу
            // (скруглён справа, как рамка ноды). Центр ячейки не зависит от
            // hover-растяжения хит-ректа.
            painter.add(egui::Shape::Rect(egui::epaint::RectShape::filled(
                egui::Rect::from_center_size(center, egui::vec2(pin, pin)),
                egui::CornerRadius {
                    ne: 5,
                    se: 5,
                    ..Default::default()
                },
                crate::theme::REROUTE_RIGHT,
            )));
        }
        let (ring, radius, dot) = if hovered {
            (crate::theme::ACCENT, 3.8, 1.4)
        } else {
            (crate::theme::REROUTE_RING, 3.2, 1.1)
        };
        painter.circle(
            center,
            radius,
            crate::theme::REROUTE_PIN_FILL,
            egui::Stroke::new(1.1, ring),
        );
        painter.circle_filled(center, dot, crate::theme::REROUTE_DOT);
        PinWireInfo {
            color: self.color,
            style: WireStyle::default(),
        }
    }
}

pub(crate) fn reroute_pin(color: egui::Color32, side: f32) -> SgPin {
    SgPin::Reroute(ReroutePin { color, side })
}

/// Тип, текущий на входе рерута: определяет ребро (источник может быть
/// рерутом — рекурсия по цепочке); без ребра — скаляр-заглушка.
pub(crate) fn reroute_in_type(snarl: &Snarl<SgNode>, node: egui_snarl::NodeId) -> SgType {
    let Some(src) = snarl
        .in_pin(InPinId { node, input: 0 })
        .remotes
        .iter()
        .next()
        .copied()
    else {
        return SgType::Scalar;
    };
    match snarl.get_node(src.node).map(|n| &n.kind) {
        Some(SgNodeKind::Reroute) => reroute_in_type(snarl, src.node),
        Some(_) => out_type(&snarl[src.node], src.output as u32),
        None => SgType::Scalar,
    }
}

pub(crate) fn is_reroute(snarl: &Snarl<SgNode>, node: egui_snarl::NodeId) -> bool {
    snarl
        .get_node(node)
        .is_some_and(|n| matches!(n.kind, SgNodeKind::Reroute))
}

/// Подпись выходного пина: snarl в RTL-строке выхода ставит виджет так, что
/// он вылезает за правое ребро ноды и обрезается («ou» вместо «out»). Позиция
/// привязана к правому краю строки явно (запас под пин — icon_width), размер
/// галлеи попадает в замер строки, чтобы колонка могла расти.
/// Якорь — min(max_rect, clip_rect): max_rect строки пина в snarl шире фрейма
/// ноды (регресс: подпись рисовалась за клипом и обрезалась), клип колонки
/// выходов сжат до payload_clip_rect = правый край ноды — берём ближайшую
/// границу, чтобы текст всегда оставался внутри.
pub(crate) fn pin_label(ui: &mut egui::Ui, name: &str) {
    let font_id = egui::TextStyle::Small.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(name.to_owned(), font_id, ui.visuals().text_color());
    let (rect, _) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    // Пин сидит у правого ребра (Inside-размещение, размер SNARL_PIN_SIZE);
    // подпись правым краем — за его диаметр плюс зазор.
    let inset = crate::theme::SNARL_PIN_SIZE + 3.0;
    let right = ui.max_rect().right().min(ui.clip_rect().right());
    let pos = egui::pos2(right - inset - galley.size().x, rect.top());
    ui.painter().galley(pos, galley, egui::Color32::TRANSPARENT);
}

/// Категория ноды для цвета шапки (стиль Amplify Shader Editor). Группы
/// повторяют разделы палитры «Ноды» (NODE_MENU) — цвет на холсте подсказывает,
/// где нода ищется в палитре. Полный match: новая нода не соберётся, пока не
/// получит цвет сознательно.
pub(crate) fn node_category(kind: &SgNodeKind) -> crate::theme::SnarlCat {
    use crate::theme::SnarlCat as C;
    match kind {
        // Выход (master-нода ASE — зелёная).
        SgNodeKind::SurfaceOutput
        | SgNodeKind::VolumeOutput
        | SgNodeKind::DecalOutput
        | SgNodeKind::MaterialPassOutput { .. }
        | SgNodeKind::PassTargetRead { .. }
        | SgNodeKind::GlassOutput
        | SgNodeKind::PostOutput
        | SgNodeKind::SkyOutput
        | SgNodeKind::ComputeOutput
        | SgNodeKind::ParticleOutput
        | SgNodeKind::VertexOutput
        | SgNodeKind::FreeVertexOutput
        | SgNodeKind::FunctionOutput { .. }
        | SgNodeKind::FreeOutput { .. } => C::Master,
        // Константы — фиолет.
        SgNodeKind::ConstantScalar { .. }
        | SgNodeKind::ConstantColor { .. }
        | SgNodeKind::ConstantVec2 { .. }
        | SgNodeKind::LiteralConstant { .. }
        | SgNodeKind::NamedConst { .. }
        | SgNodeKind::Gradient { .. } => C::Const,
        // Параметры (графа, материала, статические) — сирень.
        SgNodeKind::ParamScalar { .. }
        | SgNodeKind::ParamColor { .. }
        | SgNodeKind::ParamInt { .. }
        | SgNodeKind::ParamBool { .. }
        | SgNodeKind::ParamVec2 { .. }
        | SgNodeKind::ParamVec3 { .. }
        | SgNodeKind::ParamTexture { .. }
        | SgNodeKind::StaticSwitch { .. }
        | SgNodeKind::EnumSwitch { .. }
        | SgNodeKind::SurfaceParameters { .. }
        | SgNodeKind::MaterialParameters { .. }
        | SgNodeKind::ParamGlobal { .. }
        | SgNodeKind::ParamArray { .. } => C::Param,
        // Текстуры и экран — охра.
        SgNodeKind::VolumeTexture
        | SgNodeKind::SampleTexture { .. }
        | SgNodeKind::SampleTextureLayer { .. }
        | SgNodeKind::MaterialLayer
        | SgNodeKind::ConstantTexture { .. }
        | SgNodeKind::BakedTexture { .. }
        | SgNodeKind::SampleCubemap { .. }
        | SgNodeKind::BakedCubemap { .. }
        | SgNodeKind::Spom
        | SgNodeKind::SampleNormal { .. }
        | SgNodeKind::NormalFromHeight { .. }
        | SgNodeKind::TriplanarTexture { .. }
        | SgNodeKind::TriplanarBaked { .. }
        | SgNodeKind::SamplerState { .. }
        | SgNodeKind::SampleTextureLevel
        | SgNodeKind::TextureLoad
        | SgNodeKind::TextureDimensions => C::Texture,
        // Логика — кирпич.
        SgNodeKind::Compare { .. }
        | SgNodeKind::Select
        | SgNodeKind::Branch
        | SgNodeKind::And
        | SgNodeKind::Or
        | SgNodeKind::Not
        | SgNodeKind::Any
        | SgNodeKind::All
        | SgNodeKind::Discard => C::Logic,
        // Циклы, функции, свободные вызовы/записи, подграфы — олива.
        SgNodeKind::RepeatCore { .. }
        | SgNodeKind::RepeatInput { .. }
        | SgNodeKind::RepeatOutput { .. }
        | SgNodeKind::FunctionCall { .. }
        | SgNodeKind::FreeCall { .. }
        | SgNodeKind::FreeAccess { .. }
        | SgNodeKind::FreeStore { .. }
        | SgNodeKind::Atomic { .. }
        | SgNodeKind::WorkgroupBarrier
        | SgNodeKind::WorkgroupVar { .. }
        | SgNodeKind::Subgraph { .. }
        | SgNodeKind::SubIn { .. }
        | SgNodeKind::SubOut { .. } => C::Flow,
        // Рерут — служебная нода компоновки, шапки не имеет (серый).
        SgNodeKind::Reroute => C::Default,
        // Заметка (SG27a): шапка красится цветом самой ноды — категория
        // только для палитры/пикера.
        SgNodeKind::StickyNote { .. } => C::Note,
        // Входы, освещение, хелперы движка, compute-чтения — бирюза.
        SgNodeKind::Uv
        | SgNodeKind::ParticleColor
        | SgNodeKind::ParticleLifetime
        | SgNodeKind::ParticleUv
        | SgNodeKind::ParticleFlow
        | SgNodeKind::ParticleWorldNormal
        | SgNodeKind::VolumePosition
        | SgNodeKind::VolumeUVW
        | SgNodeKind::WorldPos
        | SgNodeKind::Normal
        | SgNodeKind::LocalPosition
        | SgNodeKind::TangentWorld
        | SgNodeKind::ScreenPosition
        | SgNodeKind::ViewDirection
        | SgNodeKind::BitangentWorld
        | SgNodeKind::ScreenProbe { .. }
        | SgNodeKind::PlanarReflection
        | SgNodeKind::Time
        | SgNodeKind::ObjectAlbedo
        | SgNodeKind::ObjectRoughness
        | SgNodeKind::ObjectMetalness
        | SgNodeKind::ObjectEmissive
        | SgNodeKind::VertexPosition
        | SgNodeKind::VertexNormal
        | SgNodeKind::VertexTangent
        | SgNodeKind::VertexColor
        | SgNodeKind::VaryingOut { .. }
        | SgNodeKind::VaryingIn { .. }
        | SgNodeKind::SkyDir
        | SgNodeKind::SceneColor
        | SgNodeKind::SceneDepth
        | SgNodeKind::DepthFade
        | SgNodeKind::GlassFresnel
        | SgNodeKind::GlassTransmittance
        | SgNodeKind::GlassTransmission
        | SgNodeKind::GlassCameraTransmittance
        | SgNodeKind::GlassReflectionTransmittance
        | SgNodeKind::DepthSafeScreenUv
        | SgNodeKind::GlassEntering
        | SgNodeKind::SunDirection
        | SgNodeKind::SunColor
        | SgNodeKind::AmbientSky
        | SgNodeKind::AmbientGround
        | SgNodeKind::CameraPos
        | SgNodeKind::FovTan
        | SgNodeKind::CameraAspect
        | SgNodeKind::LinearDepth
        | SgNodeKind::NumPointLights
        | SgNodeKind::PointLightByIndex
        | SgNodeKind::ShadowAtten
        | SgNodeKind::ContactShadowAtten
        | SgNodeKind::RawShadowAtten
        | SgNodeKind::ShadowVariance
        | SgNodeKind::ShadowPenumbra
        | SgNodeKind::ShadowHitDistance
        | SgNodeKind::ShadowHistoryConfidence
        | SgNodeKind::SpotAtten
        | SgNodeKind::PointShadowAtten
        | SgNodeKind::SampleIrradiance
        | SgNodeKind::SampleReflectionProbe
        | SgNodeKind::SampleDirectionalGi
        | SgNodeKind::GiDominantDirection
        | SgNodeKind::GiDirectionality
        | SgNodeKind::GiConfidence
        | SgNodeKind::SampleApvGi
        | SgNodeKind::SampleScreenGi
        | SgNodeKind::SampleSsr
        | SgNodeKind::WorldFromDepth
        | SgNodeKind::ViewFromDepth
        | SgNodeKind::ProjectToUv
        | SgNodeKind::EdgeFade
        | SgNodeKind::Hash12
        | SgNodeKind::SkyRadiance
        | SgNodeKind::OctDecode
        | SgNodeKind::OctNormalWorld
        | SgNodeKind::PointLightFalloff
        | SgNodeKind::FresnelSchlickVec
        | SgNodeKind::AcesTonemap
        | SgNodeKind::Grade
        | SgNodeKind::Vignette
        | SgNodeKind::PixelCoord
        | SgNodeKind::DepthLoad
        | SgNodeKind::Gbuffer1Load
        | SgNodeKind::PyramidLoad
        | SgNodeKind::TextureLevels
        | SgNodeKind::ChainLoad
        | SgNodeKind::FreeIn { .. }
        | SgNodeKind::FreeGlobal { .. }
        | SgNodeKind::FunctionInput { .. }
        // Custom WGSL (волна 5.2) — нода тела функции, к входам.
        | SgNodeKind::CustomExpr { .. }
        // Текстура-объект и её сэмпл (волна «Texture2D-пины»).
        | SgNodeKind::TextureObject { .. }
        | SgNodeKind::SampleObject
        | SgNodeKind::TextureAsset2D { .. }
        | SgNodeKind::BakedTextureAsset2D { .. }
        | SgNodeKind::TextureArrayAsset { .. }
        | SgNodeKind::BakedTextureArrayAsset { .. }
        | SgNodeKind::TextureArrayParameter { .. }
        | SgNodeKind::SampleTextureArray { .. }
        | SgNodeKind::SampleImage { .. }
        | SgNodeKind::TextureAssetParameter { .. } => C::Texture,
        // Математика и векторная сборка — синяя.
        SgNodeKind::Add
        | SgNodeKind::Subtract
        | SgNodeKind::Multiply
        | SgNodeKind::Divide
        | SgNodeKind::Min
        | SgNodeKind::Max
        | SgNodeKind::Power
        | SgNodeKind::Lerp
        | SgNodeKind::SmoothStep
        | SgNodeKind::Remap
        | SgNodeKind::Clamp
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
        | SgNodeKind::Mod
        | SgNodeKind::Atan
        | SgNodeKind::Atan2
        | SgNodeKind::Asin
        | SgNodeKind::Acos
        | SgNodeKind::Distance
        | SgNodeKind::Rem
        | SgNodeKind::BitAnd
        | SgNodeKind::BitOr
        | SgNodeKind::BitXor
        | SgNodeKind::ShiftLeft
        | SgNodeKind::ShiftRight
        | SgNodeKind::BitwiseNot
        | SgNodeKind::Dpdx
        | SgNodeKind::Dpdy
        | SgNodeKind::Fwidth
        | SgNodeKind::Luminance
        | SgNodeKind::OneMinus
        | SgNodeKind::Saturate
        | SgNodeKind::Abs
        | SgNodeKind::Fract
        | SgNodeKind::Floor
        | SgNodeKind::Sin
        | SgNodeKind::Cos
        | SgNodeKind::Tan
        | SgNodeKind::Normalize
        | SgNodeKind::Length
        | SgNodeKind::Step
        | SgNodeKind::Dot
        | SgNodeKind::Cross
        | SgNodeKind::Reflect
        | SgNodeKind::Fresnel
        | SgNodeKind::TangentNormalToWorld
        | SgNodeKind::SplitVec2
        | SgNodeKind::SplitVec3
        | SgNodeKind::SplitVec4
        | SgNodeKind::CombineVec2
        | SgNodeKind::CombineVec3
        | SgNodeKind::CombineVec4
        | SgNodeKind::Swizzle { .. }
        | SgNodeKind::Cast { .. }
        | SgNodeKind::Bitcast { .. }
        | SgNodeKind::MatTranspose
        | SgNodeKind::MatDeterminant
        // UV-трансформы и прочие (SG26): математика — UV-семья в палитре
        // выделена своей категорией, но отдельного цвета нет (синяя).
        | SgNodeKind::TilingAndOffset
        | SgNodeKind::Rotate
        | SgNodeKind::PolarCoordinates
        | SgNodeKind::Twirl
        | SgNodeKind::Spherize
        | SgNodeKind::Flipbook
        | SgNodeKind::Refract
        | SgNodeKind::IsNaN
        | SgNodeKind::IsInfinite
        | SgNodeKind::RandomRange
        | SgNodeKind::SawtoothWave
        | SgNodeKind::SquareWave
        | SgNodeKind::TriangleWave
        | SgNodeKind::ParallaxOffset
        // Нормали/цвет/процедуры (SG43-45): та же математика — синие.
        | SgNodeKind::NormalStrength
        | SgNodeKind::NormalBlend
        | SgNodeKind::BlendColor { .. }
        | SgNodeKind::Hue
        | SgNodeKind::Saturation
        | SgNodeKind::InvertColors
        | SgNodeKind::ColorMask
        | SgNodeKind::Dither
        | SgNodeKind::BlueNoiseScreen
        | SgNodeKind::BlueNoisePosition
        | SgNodeKind::DitherCoverage
        | SgNodeKind::Ellipse
        | SgNodeKind::RoundedRect
        | SgNodeKind::Polygon
        | SgNodeKind::Checkerboard => C::Math,
    }
}

/// Тип выхода ноды (для окраски пина; полиморфные — скаляр).
pub(crate) fn out_type(node: &SgNode, port: u32) -> SgType {
    match &node.kind {
        SgNodeKind::ConstantScalar { .. } => SgType::Scalar,
        SgNodeKind::ConstantColor { .. } => SgType::Vec3,
        SgNodeKind::ConstantVec2 { .. } => SgType::Vec2,
        // Ширина выхода свизла = длина маски (валидность — на кодогене).
        SgNodeKind::Swizzle { mask } => SgType::from_width(
            mask.chars()
                .filter(|c| c.is_ascii_alphabetic())
                .count()
                .max(1),
        ),
        _ => node
            .kind
            .outputs()
            .get(port as usize)
            .copied()
            .unwrap_or(SgType::Scalar),
    }
}

pub(crate) fn is_polymorphic(kind: &SgNodeKind) -> bool {
    matches!(
        kind,
        SgNodeKind::Add
            | SgNodeKind::Subtract
            | SgNodeKind::Multiply
            | SgNodeKind::Divide
            | SgNodeKind::Min
            | SgNodeKind::Max
            | SgNodeKind::Power
            | SgNodeKind::Lerp
            | SgNodeKind::SmoothStep
            | SgNodeKind::Remap
            | SgNodeKind::Clamp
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
            | SgNodeKind::Mod
            | SgNodeKind::Atan
            | SgNodeKind::Atan2
            | SgNodeKind::Asin
            | SgNodeKind::Acos
            | SgNodeKind::Dpdx
            | SgNodeKind::Dpdy
            | SgNodeKind::Fwidth
            | SgNodeKind::Distance
            | SgNodeKind::OneMinus
            | SgNodeKind::Saturate
            | SgNodeKind::Abs
            | SgNodeKind::Fract
            | SgNodeKind::Floor
            | SgNodeKind::Sin
            | SgNodeKind::Cos
            | SgNodeKind::Tan
            | SgNodeKind::Normalize
            | SgNodeKind::Length
            | SgNodeKind::Step
            | SgNodeKind::Dot
            | SgNodeKind::Reflect
            | SgNodeKind::Fresnel
            // Рерут принимает любой тип на вход (проводит как есть).
            | SgNodeKind::Reroute
    )
}

/// Вьюер snarl: пины из портовой таблицы, палитра в контекстном меню.
/// `textures` — имена слоёв библиотеки (подсказка ConstantTexture, SG7a).
pub(crate) struct GraphViewer<'a> {
    pub(crate) events: &'a mut Events,
    pub(crate) kind: SgKind,
    pub(crate) mip_stages: crate::sg_details::FreeMipStages,
    pub(crate) textures: &'a [String],
    pub(crate) params: &'a [shader_graph::SgParam],
    /// Кастомные параметры проекта (42a): снапшот пинов ноды
    /// «Параметры поверхности» на момент создания (из layout'а «Мира»).
    pub(crate) custom: Vec<shader_graph::SgFnPin>,
    /// Материальный набор (42b) — для «Параметров материала».
    pub(crate) custom_material: Vec<shader_graph::SgFnPin>,
    /// Библиотека функций .gsf (SG19b): меню нод спавнит FunctionCall сразу
    /// с сигнатурой — тот же список, что у колонки «Ноды» (sg_palette).
    pub(crate) fns: &'a [crate::sg_palette::FnEntry],
    /// Избранные ноды (EditorSettings.favorite_nodes): секция «★ Избранное»
    /// в меню добавления; сталые виды отфильтрует favorite_kinds.
    pub(crate) favorites: &'a [SgNodeKind],
    /// Текущая трансформация холста (SG22c): снarl сообщает её вьюеру
    /// после pan/zoom — переводит точку дропа из экрана в координаты графа.
    pub(crate) transform: egui::emath::TSTransform,
    /// Persistent id snarl: размеры нод прошлого кадра для рамок Repeat.
    pub(crate) snarl_id: egui::Id,
    /// Сдвиг вьюпорта холста с прошлого кадра: to_global хранится в
    /// экранных координатах — при переносе окна или смене раскладки колонок
    /// холст уезжает, а трансформ оставался бы на месте экрана (ноды
    /// «отрывались» от окна). current_transform добавляет дельту к
    /// трансформу до его сохранения и отрисовки.
    pub(crate) viewport_shift: egui::Vec2,
    /// Следующий свободный id ноды (SG10c): глобальный по base+записям —
    /// спавн внутри подграфа не должен коллидировать с основным списком.
    pub(crate) next_id: u64,
    /// Выделение снarla в id нод (SG10c): «Свернуть в подграф» из меню.
    pub(crate) selected: Vec<u64>,
    /// Только чтение (SG17c-хвост): холст в режиме инстанса — правки
    /// (рёбра, меню, спавн) игнорируются, граф правится в своём окне.
    pub(crate) read_only: bool,
    /// Колесо без Ctrl над холстом (snarl_ui съедает скролл): (фактор,
    /// курсор) — current_transform зумит к курсору после pan/zoom snarl.
    pub(crate) pending_zoom: Option<(f32, egui::Pos2)>,
    /// Кэш превью нод (панельный; обновляется в snarl_ui до show).
    pub(crate) previews: &'a mut crate::sg_node_preview::NodePreviews,
    /// Пан СКМ этого кадра (экранные px; применяется в current_transform).
    pub(crate) pending_pan: egui::Vec2,
    /// Превью включены (тулбар панели).
    pub(crate) previews_on: bool,
    /// Позиции пинов этого кадра (экран): (выход?, id ноды, порт) → центр
    /// ячейки пина. Концы проводов snarl — центры тех же ячеек (ui.rs:
    /// PinResponse.pos = r.rect.center()) — хит-тест даблклика по проводу.
    pub(crate) pin_pos: HashMap<(bool, u64, u32), egui::Pos2>,
    /// Итоговые rect'ы нод кадра (final_node_rect, переведены в ЭКРАНные) —
    /// отсечка даблклика по ноде от даблклика по проводу под ней, гейт
    /// открытия меню холста, точки минимапы.
    pub(crate) node_rects: HashMap<u64, egui::Rect>,
}

/// Рамки Repeat в координатах графа. Тело определяется проводами от Next /
/// Continue к Input, а не попаданием ноды в прямоугольник; рамка — только
/// визуализация и на семантику не влияет.
pub(crate) fn repeat_zone_rects(
    snarl: &Snarl<SgNode>,
    ctx: &egui::Context,
    snarl_id: egui::Id,
) -> Vec<egui::Rect> {
    let mut rects = Vec::new();
    for (input, _, input_node) in snarl.nodes_pos_ids() {
        let SgNodeKind::RepeatInput { zone, .. } = &input_node.kind else {
            continue;
        };
        let Some((output, _, _)) = snarl.nodes_pos_ids().find(|(_, _, node)| {
            matches!(node.kind, SgNodeKind::RepeatOutput { zone: z, .. } if z == *zone)
        }) else {
            continue;
        };
        let mut downstream = std::collections::HashSet::from([input]);
        let mut stack = vec![input];
        while let Some(current) = stack.pop() {
            for (_, to) in snarl.wires().filter(|(from, _)| from.node == current) {
                if downstream.insert(to.node) {
                    stack.push(to.node);
                }
            }
        }
        let mut members = std::collections::HashSet::from([input, output]);
        let mut stack = vec![output];
        while let Some(current) = stack.pop() {
            for (from, _) in snarl.wires().filter(|(_, to)| to.node == current) {
                // Loop-invariant узлы (например, общий TextureSample) не
                // лежат на пути Input → … → Output и остаются снаружи.
                if !downstream.contains(&from.node) || !members.insert(from.node) {
                    continue;
                }
                // Initial/Iterations внутренней зоны не входят во внешнюю
                // рамку; её собственное тело начинается после Input.
                if !matches!(snarl[from.node].kind, SgNodeKind::RepeatInput { .. }) {
                    stack.push(from.node);
                }
            }
        }
        let mut bounds: Option<egui::Rect> = None;
        for node in members {
            let Some(info) = snarl.get_node_info(node) else {
                continue;
            };
            let size = egui_snarl::ui::stored_node_size(ctx, snarl_id.with(("snarl-node", node)))
                .unwrap_or_else(|| {
                    let rows = snarl[node]
                        .kind
                        .inputs()
                        .len()
                        .max(snarl[node].kind.output_count())
                        .max(1);
                    egui::vec2(
                        crate::theme::SNARL_NODE_MIN_WIDTH + 16.0,
                        46.0 + rows as f32 * 18.0,
                    )
                });
            let rect = egui::Rect::from_min_size(info.pos, size);
            bounds = Some(bounds.map_or(rect, |old| old.union(rect)));
        }
        if let Some(bounds) = bounds {
            rects.push(bounds.expand(18.0));
        }
    }
    rects
}

impl<'a> GraphViewer<'a> {
    /// Запомнить центр ячейки пина (экран): у пустых ячеек рерута —
    /// позиция мини-ноды (трансформ прошлого кадра, для хит-теста хватит).
    pub(crate) fn record_pin_pos(
        &mut self,
        snarl: &Snarl<SgNode>,
        pin_node: egui_snarl::NodeId,
        is_out: bool,
        port: u32,
        ui: &egui::Ui,
    ) {
        let Some(sg) = snarl.get_node(pin_node).map(|n| n.id) else {
            return;
        };
        let center = if ui.min_rect().is_positive() {
            ui.min_rect().center()
        } else {
            snarl
                .get_node_info(pin_node)
                .map(|n| self.transform * (n.pos + egui::vec2(10.0, 5.0)))
                .unwrap_or(egui::Pos2::ZERO)
        };
        self.pin_pos.insert((is_out, sg, port), center);
    }

    /// Общее тело меню добавления ноды (ПКМ по холсту и брошенный провод):
    /// поиск, «★ Избранное», категории с тултипами. Список общий с палитрой
    /// «Ноды» (sg_palette): класс-фильтр внутри билдера — меню и колонка
    /// не разъезжаются. Возвращает вид, выбранный для спавна.
    pub(crate) fn spawn_menu_body(&mut self, ui: &mut egui::Ui) -> Option<SgNodeKind> {
        ui.set_min_width(180.0);
        // Состояние поиска — egui-data по глобальному ключу: id-путь popup
        // меню нестабилен между открытиями, make_persistent_id не годится.
        let search_key = egui::Id::new("sg_spawn_menu_search");
        // Свежее открытие — разрыв кадров: меню рендерится каждый кадр, пока
        // открыто, и молчит, пока закрыто. Без сброса текст прошлого
        // открытия фильтровал бы список вчерашним запросом.
        let frame_key = egui::Id::new("sg_spawn_menu_open_frame");
        let frame = ui.ctx().cumulative_frame_nr();
        let prev_frame: Option<u64> = ui.ctx().data(|d| d.get_temp(frame_key));
        let fresh_open = prev_frame.map_or(true, |prev| frame > prev + 1);
        let mut search: String = ui
            .ctx()
            .data(|d| d.get_temp(search_key).unwrap_or_default());
        if fresh_open {
            search.clear();
        }
        let search_resp = ui.add_sized(
            [ui.available_width(), 18.0],
            egui::TextEdit::singleline(&mut search).hint_text("поиск…"),
        );
        // Фокус захватываем при открытии: корневой попап закрывается ЛЮБЫМ
        // кликом (PopupCloseBehavior::CloseOnClick — дефолт egui), клик в
        // поле убил бы меню. Печать сразу без клика — как в Unity/Blender.
        if fresh_open {
            search_resp.request_focus();
        }
        ui.ctx().data_mut(|d| {
            d.insert_temp(search_key, search.clone());
            d.insert_temp(frame_key, frame);
        });
        let cats = crate::sg_palette::spawnable_categories(
            self.kind,
            self.params,
            &self.custom,
            &self.custom_material,
            self.fns,
        );
        let search_lc = search.trim().to_lowercase();
        let mut spawn: Option<SgNodeKind> = None;
        if search_lc.is_empty() {
            let favorites = crate::sg_palette::favorite_kinds(self.favorites, &cats);
            if !favorites.is_empty() {
                ui.weak(egui::RichText::new("★ Избранное").small().weak());
                for k in &favorites {
                    if Self::menu_node_button(ui, k) {
                        spawn = Some(k.clone());
                    }
                }
                ui.separator();
            }
            for (category, kinds) in &cats {
                ui.menu_button(category.as_str(), |ui| {
                    for k in kinds {
                        if Self::menu_node_button(ui, k) {
                            spawn = Some(k.clone());
                        }
                    }
                });
            }
        } else {
            // Поиск — плоский список совпадений с подписью категории над
            // группой (как в колонке «Ноды»). ScrollArea: попап без него
            // вылезает за экран, нижние совпадения недостижимы.
            egui::ScrollArea::vertical()
                .max_height(ui.input(|i| i.viewport_rect().height()) * 0.5)
                .show(ui, |ui| {
                    for (category, kinds) in &cats {
                        let matched: Vec<&SgNodeKind> = kinds
                            .iter()
                            .filter(|k| crate::sg_palette::matches_node_search(k, &search_lc))
                            .collect();
                        if matched.is_empty() {
                            continue;
                        }
                        ui.weak(egui::RichText::new(category.as_str()).small().weak());
                        for k in matched {
                            if Self::menu_node_button(ui, k) {
                                spawn = Some(k.clone());
                            }
                        }
                    }
                });
        }
        spawn
    }

    /// Строка ноды меню: кнопка + тултип-описание.
    fn menu_node_button(ui: &mut egui::Ui, kind: &SgNodeKind) -> bool {
        let resp = ui.button(kind.title());
        let resp = match kind.description() {
            Some(d) => resp.on_hover_text(d),
            None => resp,
        };
        resp.clicked()
    }
}

impl<'a> SnarlViewer<SgNode> for GraphViewer<'a> {
    fn title(&mut self, node: &SgNode) -> String {
        // Параметры (SG8/SG22a) — с именем: узлов-параметров может быть много.
        match &node.kind {
            SgNodeKind::ParamScalar { name }
            | SgNodeKind::ParamInt { name }
            | SgNodeKind::ParamBool { name }
            | SgNodeKind::ParamVec2 { name }
            | SgNodeKind::ParamVec3 { name }
            | SgNodeKind::ParamColor { name }
            | SgNodeKind::ParamTexture { name, .. } => return format!("№ {name}"),
            SgNodeKind::TextureAssetParameter { name, .. } => return format!("Texture 2D: {name}"),
            SgNodeKind::TextureArrayParameter { name } => {
                return format!("Texture 2D Array: {name}")
            }
            SgNodeKind::StaticSwitch { name } => return format!("? {name}"),
            SgNodeKind::EnumSwitch { name, cases } => {
                return format!("≡ {name} ({} вариантов)", cases.len());
            }
            _ => {}
        }
        node.kind.title().to_string()
    }

    // SG22c: снarl сообщает актуальную трансформацию (после pan/zoom) —
    // она переводит точку дропа из Blackboard в координаты графа.
    fn draw_background(
        &mut self,
        background: Option<&egui_snarl::ui::BackgroundPattern>,
        viewport: &egui::Rect,
        snarl_style: &SnarlStyle,
        style: &egui::Style,
        painter: &egui::Painter,
        snarl: &Snarl<SgNode>,
    ) {
        if let Some(background) = background {
            background.draw(viewport, snarl_style, style, painter);
        }
        let flow = crate::theme::snarl_header_fill(crate::theme::SnarlCat::Flow);
        let fill = egui::Color32::from_rgba_unmultiplied(flow.r(), flow.g(), flow.b(), 12);
        let stroke = egui::Color32::from_rgba_unmultiplied(flow.r(), flow.g(), flow.b(), 120);
        for rect in repeat_zone_rects(snarl, painter.ctx(), self.snarl_id) {
            painter.rect(
                rect,
                6.0,
                fill,
                egui::Stroke::new(1.2, stroke),
                egui::StrokeKind::Inside,
            );
            painter.text(
                egui::pos2(rect.left() + 8.0, rect.top() + 4.0),
                egui::Align2::LEFT_TOP,
                "Repeat",
                egui::FontId::proportional(11.0),
                stroke,
            );
        }
    }

    fn current_transform(
        &mut self,
        to_global: &mut egui::emath::TSTransform,
        _snarl: &mut Snarl<SgNode>,
    ) {
        // Компенсация сдвига вьюпорта (перенос окна, ресайз дока, колонки):
        // egui-snarl зовёт это ДО set_to_global — патч попадает и в
        // хранимый трансформ, и в отрисовку этого кадра.
        to_global.translation += self.viewport_shift + self.pending_pan;
        // Колесо без Ctrl — зум к курсору: тот же приём, что в
        // Scene::register_pan_and_zoom (перехваченный в snarl_ui скролл
        // pan уже не сдвинет). Кламп — дефолт snarl (стиль не задаёт).
        if let Some((factor, pointer)) = self.pending_zoom.take() {
            let pointer_in_scene = to_global.inverse() * pointer;
            *to_global = *to_global
                * egui::emath::TSTransform::from_translation(pointer_in_scene.to_vec2())
                * egui::emath::TSTransform::from_scaling(factor)
                * egui::emath::TSTransform::from_translation(-pointer_in_scene.to_vec2());
            to_global.scaling = to_global.scaling.clamp(0.2, 2.0);
        }
        self.transform = *to_global;
    }

    // ASE-стиль: шапка — цветная полоса по категории ноды (theme::SnarlCat),
    // скругление только сверху — низ стыкуется с телом ноды.
    // Рерут (капсула Unity) шапки не имеет.
    fn header_frame(
        &mut self,
        default: egui::Frame,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        snarl: &Snarl<SgNode>,
    ) -> egui::Frame {
        if is_reroute(snarl, node) {
            return egui::Frame::NONE;
        }
        // Заметка (SG27a): шапка — приглушённый цвет самого стикера.
        if let Some(SgNodeKind::StickyNote { color, .. }) = snarl.get_node(node).map(|n| &n.kind) {
            let base = egui::Color32::from_rgba_unmultiplied(color[0], color[1], color[2], 0xFF);
            let dim = |c: u8| (c as f32 * 0.72) as u8;
            return default
                .fill(egui::Color32::from_rgb(
                    dim(base.r()),
                    dim(base.g()),
                    dim(base.b()),
                ))
                .corner_radius(egui::CornerRadius {
                    nw: 6,
                    ne: 6,
                    sw: 0,
                    se: 0,
                });
        }
        let cat = snarl
            .get_node(node)
            .map(|n| node_category(&n.kind))
            .unwrap_or(crate::theme::SnarlCat::Default);
        default
            .fill(crate::theme::snarl_header_fill(cat))
            .corner_radius(egui::CornerRadius {
                nw: 6,
                ne: 6,
                sw: 0,
                se: 0,
            })
    }

    // Рерут Unity-стиля: рамка = тёмная левая половина капсулы (правую
    // подмалёвывает выходной пин), радиус 5 при высоте ноды в один пин
    // (10px) даёт форму капсулы.
    fn node_frame(
        &mut self,
        default: egui::Frame,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        snarl: &Snarl<SgNode>,
    ) -> egui::Frame {
        if is_reroute(snarl, node) {
            return egui::Frame::NONE
                .fill(crate::theme::REROUTE_LEFT)
                .corner_radius(5);
        }
        // Заметка (SG27a): подложка — цвет стикера, скругление со всех
        // сторон (шапка стыкуется тем же радиусом сверху).
        if let Some(SgNodeKind::StickyNote { color, .. }) = snarl.get_node(node).map(|n| &n.kind) {
            let base = egui::Color32::from_rgba_unmultiplied(color[0], color[1], color[2], 0xFF);
            return default
                .fill(egui::Color32::from_rgb(base.r(), base.g(), base.b()))
                .corner_radius(6);
        }
        default
    }

    // Рерут: сжимаем зазор между колонками пинов до нуля, чтобы точки
    // входа/выхода стояли вплотную к центру (круг точки накрывает оба
    // конца провода).
    fn has_node_style(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        snarl: &Snarl<SgNode>,
    ) -> bool {
        is_reroute(snarl, node)
    }

    fn apply_node_style(
        &mut self,
        style: &mut egui::Style,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        snarl: &Snarl<SgNode>,
    ) {
        if is_reroute(snarl, node) {
            style.spacing.item_spacing.x = 0.0;
        }
    }

    // Заголовок — белый жирный (ASE); шапка задаёт минимальную ширину ноды
    // (как в Blender — узлы примерно одной ширины). При наведении светлеет
    // именно полоса шапки: короткий сдержанный отклик (принципы
    // transitions-dev — ~0.1с, малая амплитуда; аниматор egui сам просит
    // репейнт до завершения).
    fn show_header(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) {
        // Рерут — точка без шапки: ни заголовка, ни треугольника сворачивания.
        if is_reroute(snarl, node) {
            return;
        }
        ui.set_min_width(crate::theme::SNARL_NODE_MIN_WIDTH);
        let title = self.title(&snarl[node]);
        ui.label(
            egui::RichText::new(title)
                .strong()
                .color(egui::Color32::WHITE),
        );
        // Занятая полоса (min_rect), не весь max_rect ноды.
        let band = ui.min_rect();
        // Шеврон сворачивания тела — в правом углу шапки (как в Unity).
        // Состояние — SgNode.collapsed (едет в .gsg), не snarl.open:
        // раскладка нод переживает перезагрузку. Шеврон ПОСЛЕ заголовка:
        // allocate_rect продвигает курсор egui — до label он сдвигал
        // заголовок вправо, и у крайних узких нод заголовок вылетал за
        // клип (regress chain_out, пойман смоком free_example). Клик —
        // сворачивание; драг шапки (перенос ноды) мимо шеврона не глотается.
        let chev_rect = egui::Rect::from_min_size(
            egui::pos2(band.right() - 15.0, band.top() + 1.0),
            egui::vec2(14.0, 15.0),
        );
        let resp = ui.allocate_rect(chev_rect, egui::Sense::click());
        if resp.clicked() {
            if let Some(n) = snarl.get_node_mut(node) {
                n.collapsed = !n.collapsed;
            }
        }
        let collapsed = snarl[node].collapsed;
        let cx = chev_rect.center().x;
        let cy = chev_rect.center().y;
        let pts = if collapsed {
            // ► (свёрнуто — развернуть)
            vec![
                egui::pos2(cx - 2.0, cy - 3.5),
                egui::pos2(cx + 2.0, cy - 3.5),
                egui::pos2(cx, cy + 3.5),
            ]
        } else {
            // ▼ (развёрнуто — свернуть)
            vec![
                egui::pos2(cx - 3.5, cy - 2.0),
                egui::pos2(cx + 3.5, cy - 2.0),
                egui::pos2(cx, cy + 2.0),
            ]
        };
        let tri_color = if resp.hovered() {
            egui::Color32::WHITE
        } else {
            egui::Color32::from_white_alpha(190)
        };
        ui.painter().add(egui::Shape::convex_polygon(
            pts,
            tri_color,
            egui::Stroke::NONE,
        ));
        let hovered = ui.rect_contains_pointer(band);
        let t =
            ui.ctx()
                .animate_value_with_time(ui.id().with("hover"), u8::from(hovered) as f32, 0.1);
        if t > 0.01 {
            ui.painter()
                .rect_filled(band, 0.0, egui::Color32::from_white_alpha((t * 12.0) as u8));
        }
    }

    fn inputs(&mut self, node: &SgNode) -> usize {
        node.kind.inputs().len()
    }

    fn outputs(&mut self, node: &SgNode) -> usize {
        node.kind.output_count()
    }

    fn show_input(
        &mut self,
        pin: &InPin,
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) -> impl SnarlPin + 'static {
        // Рерут: без подписи, кольцо на конце провода (цвет типа несёт провод).
        if is_reroute(snarl, pin.id.node) {
            let ty = reroute_in_type(snarl, pin.id.node);
            self.record_pin_pos(snarl, pin.id.node, false, pin.id.input as u32, ui);
            return reroute_pin(pin_color(ty), 1.0);
        }
        let node_kind = snarl.get_node(pin.id.node).map(|n| n.kind.clone());
        let port = node_kind
            .as_ref()
            .and_then(|k| k.inputs().get(pin.id.input as usize).cloned());
        let ty = port.as_ref().map(|p| p.ty).unwrap_or(SgType::Scalar);
        let name = port.map(|p| p.name).unwrap_or_else(|| "?".to_string());
        let name = match &node_kind {
            Some(SgNodeKind::RepeatInput { .. }) if pin.id.input == 0 => "Iterations".into(),
            Some(SgNodeKind::RepeatInput { .. }) => {
                let k = pin.id.input - 1;
                if k == 0 {
                    "Initial".into()
                } else {
                    format!("Initial_{k}")
                }
            }
            Some(SgNodeKind::RepeatOutput {
                accs, breakable, ..
            }) if *breakable && pin.id.input == *accs as usize => "Continue".into(),
            Some(SgNodeKind::RepeatOutput { .. }) => {
                let k = pin.id.input;
                if k == 0 {
                    "Next".into()
                } else {
                    format!("Next_{k}")
                }
            }
            Some(SgNodeKind::TriplanarTexture { .. } | SgNodeKind::TriplanarBaked { .. })
                if ty == SgType::TextureAsset2D =>
            {
                "Текстура".into()
            }
            Some(SgNodeKind::SampleTextureArray { .. } | SgNodeKind::SampleImage { .. })
                if name == "index" || name == "array_index" =>
            {
                "Array Index".into()
            }
            _ => name,
        };
        ui.label(egui::RichText::new(name).small());
        self.record_pin_pos(snarl, pin.id.node, false, pin.id.input as u32, ui);
        SgPin::Info(pin_info(ty))
    }

    fn show_output(
        &mut self,
        pin: &OutPin,
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) -> impl SnarlPin + 'static {
        // Рерут: пин без подписи; цвет = тип на входе ноды (уйдёт в провод).
        if is_reroute(snarl, pin.id.node) {
            let ty = reroute_in_type(snarl, pin.id.node);
            self.record_pin_pos(snarl, pin.id.node, true, pin.id.output as u32, ui);
            return reroute_pin(pin_color(ty), -1.0);
        }
        let (name, ty) = match snarl.get_node(pin.id.node) {
            Some(node) => (
                match &node.kind {
                    // VolumeTexture сохраняет старый порт 0 = R/density;
                    // новые RGBA-пины append-only.
                    SgNodeKind::VolumeTexture => {
                        ["r", "rgb", "a", "rgba", "g", "b"][pin.id.output as usize % 6]
                    }
                    // Цветовые текстурники (SG46c): rgb, a, rgba, r, g, b
                    // (порядок пинов — как в TEX_OUTS).
                    SgNodeKind::SampleImage { .. } => "rgba",
                    SgNodeKind::SampleTexture { .. }
                    | SgNodeKind::SampleTextureArray { .. }
                    | SgNodeKind::ConstantTexture { .. }
                    | SgNodeKind::BakedTexture { .. }
                    | SgNodeKind::SampleTextureLayer { .. }
                    | SgNodeKind::ParamTexture { .. }
                    | SgNodeKind::TriplanarTexture { .. }
                    | SgNodeKind::TriplanarBaked { .. } => {
                        ["rgb", "a", "rgba", "r", "g", "b"][pin.id.output as usize % 6]
                    }
                    SgNodeKind::Spom => ["uv", "depth", "ray_offset", "coverage", "visibility"]
                        [pin.id.output.min(4)],
                    SgNodeKind::ScreenProbe { .. } => {
                        ["color", "uv", "hit", "distance"][pin.id.output.min(3)]
                    }
                    SgNodeKind::PlanarReflection => ["color", "weight"][pin.id.output.min(1)],
                    SgNodeKind::SplitVec2 => ["x", "y"][pin.id.output as usize % 2],
                    SgNodeKind::SplitVec3 => ["x", "y", "z"][pin.id.output as usize % 3],
                    SgNodeKind::SplitVec4 => ["x", "y", "z", "w"][pin.id.output as usize % 4],
                    SgNodeKind::RepeatInput { accs, .. } => {
                        const STATES: [&str; 8] = [
                            "state", "state_1", "state_2", "state_3", "state_4", "state_5",
                            "state_6", "state_7",
                        ];
                        let p = pin.id.output as usize;
                        if p == 0 {
                            "i"
                        } else {
                            STATES[(p - 1).min((*accs).clamp(1, 8) as usize - 1)]
                        }
                    }
                    SgNodeKind::RepeatOutput { .. } => {
                        const RESULTS: [&str; 8] = [
                            "result", "result_1", "result_2", "result_3", "result_4", "result_5",
                            "result_6", "result_7",
                        ];
                        RESULTS[pin.id.output.min(7)]
                    }
                    SgNodeKind::PointLightByIndex => {
                        ["pos", "radius", "color", "dir", "spot", "cone"]
                            [pin.id.output as usize % 6]
                    }
                    // Custom WGSL (волна 5.2): имена выходных пинов.
                    SgNodeKind::CustomExpr {
                        outputs, out_ty, ..
                    } => {
                        let fallback = if out_ty.is_empty() { "out" } else { "?" };
                        outputs
                            .get(pin.id.output as usize)
                            .map(|p| p.name.as_str())
                            .unwrap_or(fallback)
                    }
                    // Кастомные параметры (42a/42b): built-in слова, затем —
                    // имена параметров снапшота.
                    SgNodeKind::SurfaceParameters { params }
                    | SgNodeKind::MaterialParameters { params } => {
                        const BUILTINS: [&str; 4] =
                            ["object_id", "surface_index", "instance", "material_slot"];
                        BUILTINS
                            .get(pin.id.output as usize)
                            .copied()
                            .or_else(|| {
                                params
                                    .get(pin.id.output as usize - BUILTINS.len())
                                    .map(|p| p.name.as_str())
                            })
                            .unwrap_or("?")
                    }
                    _ => "out",
                },
                out_type(node, pin.id.output as u32),
            ),
            None => ("?", SgType::Scalar),
        };
        // Подпись выходного пина: рисуем только «говорящие» имена. Дефолтное
        // «out» на каждой арифметической ноде — визуальный мусор (прежнее
        // решение резало подписи целиком: надпись вечно упиралась в
        // кружок на узких нодах), но шесть одинаковых точек текстурника
        // без имён неотличимы друг от друга (SG46c) — вернули имена.
        // pin_label вместо ui.label: колонка выходов — right_to_left и
        // обычный label вылезает за правое ребро ноды и обрезается.
        if name != "out" && name != "?" {
            pin_label(ui, name);
        }
        self.record_pin_pos(snarl, pin.id.node, true, pin.id.output as u32, ui);
        SgPin::Info(pin_info(ty))
    }

    /// Прямоугольники нод кадра — отсечка даблклика по проводу под нодой.
    /// final_node_rect отдаёт rect в координатах ГРАФА (transform-слой
    /// snarl): переводим в экранные — все потребители (has_graph_menu,
    /// даблклики, минимапа) сравнивают с экранным interact_pos.
    fn final_node_rect(
        &mut self,
        node: egui_snarl::NodeId,
        rect: egui::Rect,
        _ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) {
        if let Some(n) = snarl.get_node(node) {
            self.node_rects.insert(n.id, self.transform * rect);
        }
    }

    fn has_body(&mut self, node: &SgNode) -> bool {
        // Шеврон шапки: тело свернуто целиком (инлайн-редакторы + превью).
        if node.collapsed {
            return false;
        }
        // Превью (Unreal/Unity): тело есть и у нод без инлайн-редактора;
        // при preview_hidden — строка возврата миниатюры.
        self.previews_on && crate::sg_node_preview::previewable(&node.kind)
            || matches!(
                node.kind,
                SgNodeKind::ConstantScalar { .. }
                    | SgNodeKind::ConstantColor { .. }
                    | SgNodeKind::ConstantTexture { .. }
                    | SgNodeKind::Compare { .. }
                    | SgNodeKind::Swizzle { .. }
                    | SgNodeKind::StickyNote { .. }
                    | SgNodeKind::VaryingOut { .. }
                    | SgNodeKind::VaryingIn { .. }
                    // Сэмплер (состояние): настройки пресета на теле ноды.
                    | SgNodeKind::SamplerState { .. }
                    // Текстурные сэмплы: мип-режим на теле ноды.
                    | SgNodeKind::SampleTexture { .. }
                    | SgNodeKind::SampleTextureLayer { .. }
                    | SgNodeKind::SampleNormal { .. }
                    | SgNodeKind::NormalFromHeight { .. }
                    | SgNodeKind::SampleTextureArray { .. }
                    | SgNodeKind::SampleImage { .. }
                    | SgNodeKind::ParamTexture { .. }
                    // Трипланар (SG46): мип-режим — generic-армом show_body.
                    | SgNodeKind::TriplanarTexture { .. }
            )
    }

    fn show_body(
        &mut self,
        node_id: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) {
        let Some(node) = snarl.get_node_mut(node_id) else {
            return;
        };
        let previous_mip = node.kind.mip_mode();
        let explicit_only = matches!(node.kind, SgNodeKind::SampleImage { .. })
            && self.mip_stages.explicit_only(node_id);
        match &mut node.kind {
            SgNodeKind::VaryingOut { name, ty } | SgNodeKind::VaryingIn { name, ty } => {
                // Кастомный интерполятор (SG27g): имя — ASCII-идентификатор
                // WGSL (поле sg_v_<имя> в VsOut), тип — float-семейство.
                let mut edited = false;
                ui.horizontal(|ui| {
                    edited |= ui
                        .add_sized(
                            [90.0, 18.0],
                            egui::TextEdit::singleline(name).hint_text("имя"),
                        )
                        .changed();
                    egui::ComboBox::from_id_salt(("sg_vty", node_id))
                        .selected_text(match *ty {
                            SgType::Scalar => "f32",
                            SgType::Vec2 => "vec2f",
                            SgType::Vec3 => "vec3f",
                            SgType::Vec4 => "vec4f",
                            other => other.wgsl_name(),
                        })
                        .show_ui(ui, |ui| {
                            for t in [SgType::Scalar, SgType::Vec2, SgType::Vec3, SgType::Vec4] {
                                edited |= ui
                                    .selectable_value(
                                        ty,
                                        t,
                                        match t {
                                            SgType::Scalar => "f32",
                                            SgType::Vec2 => "vec2f",
                                            SgType::Vec3 => "vec3f",
                                            SgType::Vec4 => "vec4f",
                                            _ => unreachable!(),
                                        },
                                    )
                                    .changed();
                            }
                        });
                });
                if edited {
                    self.events.changed = true;
                }
            }
            SgNodeKind::StickyNote { title, text, color } => {
                // Карточка фиксированной ширины: TextEdit в Ui ноды с
                // max_rect(EVERYTHING) тянул бы available_width бесконечно.
                let w = 240.0;
                let mut edited = false;
                ui.allocate_ui_with_layout(
                    egui::vec2(w, 0.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        edited |= ui
                            .add_sized(
                                [w, 20.0],
                                egui::TextEdit::singleline(title).hint_text("Заголовок"),
                            )
                            .changed();
                        edited |= ui
                            .add(
                                egui::TextEdit::multiline(text)
                                    .desired_rows(6)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("Текст заметки…"),
                            )
                            .changed();
                        let mut c = egui::Color32::from_rgba_unmultiplied(
                            color[0], color[1], color[2], 0xFF,
                        );
                        ui.horizontal(|ui| {
                            edited |= ui.color_edit_button_srgba(&mut c).changed();
                            ui.label(egui::RichText::new("цвет подложки").small());
                        });
                        *color = c.to_array();
                    },
                );
                if edited {
                    self.events.changed = true;
                }
            }
            SgNodeKind::ConstantScalar { value } => {
                ui.add(egui::DragValue::new(value).speed(0.05));
            }
            SgNodeKind::ConstantColor { value } => {
                // egui-пикер в u8; храним линейный f32 (как в Детали).
                let mut srgb = [
                    (value[0].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                    (value[1].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                    (value[2].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                ];
                if ui.color_edit_button_srgb(&mut srgb).changed() {
                    let lin = |b: u8| (b as f32 / 255.0).powf(2.2);
                    *value = [lin(srgb[0]), lin(srgb[1]), lin(srgb[2])];
                }
            }
            SgNodeKind::Swizzle { mask } => {
                // Маска свизла (SG13c): 1–4 символа xyzw; каждый индекс
                // обязан быть в пределах ширины входа — это кодоген знает
                // точнее, здесь только форма.
                ui.add_sized(
                    [72.0, 18.0],
                    egui::TextEdit::singleline(mask).hint_text("xyz"),
                );
                let ok = !mask.is_empty()
                    && mask.chars().count() <= 4
                    && mask.chars().all(|c| matches!(c, 'x' | 'y' | 'z' | 'w'));
                if !ok {
                    ui.colored_label(crate::sg_blackboard::WARN_AMBER, "маска: 1–4 символа xyzw");
                }
            }
            SgNodeKind::Compare { op } => {
                // Операция сравнения (SG13b).
                egui::ComboBox::from_id_salt(("sg_cmp", node_id))
                    .selected_text(op.op_label())
                    .show_ui(ui, |ui| {
                        for o in SgCmp::ALL {
                            ui.selectable_value(op, *o, o.op_label());
                        }
                    });
            }
            SgNodeKind::SamplerState {
                filter,
                wrap,
                aniso,
            } => {
                // Пресет сэмплера на теле ноды (как операция у Loop) —
                // без открытия «Деталей». Смена любого поля структурна:
                // пересобирает вариант. Анизо >1 — только Trilinear +
                // Repeat/Clamp; иной выбор отвергнет компиляция графа.
                // Тело ноды в snarl 0.12 — left_to_right: многорядный блок
                // выделяем с фиксированной шириной и вертикальным лэйаутом
                // (паттерн StickyNote).
                self.events.changed |= ui
                    .allocate_ui_with_layout(
                        egui::vec2(150.0, 0.0),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            crate::sg_details::sampler_rows_ui(
                                ui,
                                egui::Id::new(("sg_smp_body", node_id)),
                                filter,
                                wrap,
                                aniso,
                                true,
                            )
                        },
                    )
                    .inner;
            }
            SgNodeKind::ConstantTexture {
                path,
                mip,
                ty,
                space,
                ..
            } => {
                // Ключ библиотеки («assets/textures/x.png»); запекается в
                // слой при сборке кадра (SG7a; Normal — в DATA-библиотеку).
                // Нет в библиотеке — белый. Контролы — столбиком: тело ноды
                // в snarl — left_to_right, без вертикального блока вся строка
                // течёт в один ряд и раздувает ноду (паттерн SamplerState).
                ui.allocate_ui_with_layout(
                    egui::vec2(150.0, 0.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.add_sized(
                            [120.0, 18.0],
                            egui::TextEdit::singleline(path).hint_text("assets/textures/x.png"),
                        );
                        let key = path.trim();
                        let found = key.is_empty() || self.textures.iter().any(|n| n == key);
                        if !found && !crate::sg_texture_picker::loading(ui.ctx(), key) {
                            ui.colored_label(
                                crate::sg_blackboard::WARN_AMBER,
                                "нет в библиотеке — белый слой",
                            );
                        }
                        // Мип-режим на теле ноды (порты lod/bias/ddx/ddy
                        // появляются по выбору; LOD — единственный режим в
                        // vertex-стадии).
                        crate::sg_details::mip_mode_combo(
                            ui,
                            egui::Id::new(("sg_mip_body", node_id)),
                            mip,
                            explicit_only,
                        );
                        // Тип выборки и пространство нормали (SG46e, аналог
                        // Type/Space у Sample Texture 2D Unity). Space влияет
                        // только при Type=Normal — как в Unity, выпадашка
                        // видна всегда.
                        let before_ty = (*ty, *space);
                        ui.horizontal(|ui| {
                            ui.weak("Тип");
                            egui::ComboBox::from_id_salt(("sg_ty_body", node_id))
                                .selected_text(ty.label())
                                .show_ui(ui, |ui| {
                                    for t in SgTexType::ALL {
                                        ui.selectable_value(ty, *t, t.label());
                                    }
                                });
                        });
                        ui.horizontal(|ui| {
                            ui.weak("Пространство");
                            egui::ComboBox::from_id_salt(("sg_space_body", node_id))
                                .selected_text(space.label())
                                .show_ui(ui, |ui| {
                                    for s in SgNormalSpace::ALL {
                                        ui.selectable_value(space, *s, s.label());
                                    }
                                });
                        });
                        if (*ty, *space) != before_ty {
                            self.events.changed = true;
                        }
                    },
                );
            }
            _ => {
                // Мип-режим на теле ноды — у текстурных сэмплов без
                // собственного инлайн-редактора (образец, слой, нормаль,
                // параметр). Комбо живёт над превью, как у Loop над пустым
                // телом. Контролы — столбиком: тело ноды в snarl —
                // left_to_right, без вертикального блока строка раздувает
                // ноду (паттерн SamplerState).
                let any_controls =
                    node.kind.mip_mode_mut().is_some() || node.kind.tex_type_mut().is_some();
                if any_controls {
                    ui.allocate_ui_with_layout(
                        egui::vec2(150.0, 0.0),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            if let Some(mip) = node.kind.mip_mode_mut() {
                                ui.horizontal(|ui| {
                                    ui.weak("Мип");
                                    crate::sg_details::mip_mode_combo(
                                        ui,
                                        egui::Id::new(("sg_mip_body", node_id)),
                                        mip,
                                        explicit_only,
                                    );
                                });
                            }
                            // Тип/пространство (SG46e) — у образца и запечённой ноды.
                            if node.kind.tex_type_mut().is_some() {
                                let ty = node.kind.tex_type_mut().unwrap();
                                let before_ty = *ty;
                                ui.horizontal(|ui| {
                                    ui.weak("Тип");
                                    egui::ComboBox::from_id_salt(("sg_ty_body", node_id))
                                        .selected_text(ty.label())
                                        .show_ui(ui, |ui| {
                                            for t in SgTexType::ALL {
                                                ui.selectable_value(ty, *t, t.label());
                                            }
                                        });
                                });
                                if *ty != before_ty {
                                    self.events.changed = true;
                                }
                                let space = node.kind.normal_space_mut().unwrap();
                                let before_sp = *space;
                                ui.horizontal(|ui| {
                                    ui.weak("Пространство");
                                    egui::ComboBox::from_id_salt(("sg_space_body", node_id))
                                        .selected_text(space.label())
                                        .show_ui(ui, |ui| {
                                            for s in SgNormalSpace::ALL {
                                                ui.selectable_value(space, *s, s.label());
                                            }
                                        });
                                });
                                if *space != before_sp {
                                    self.events.changed = true;
                                }
                            }
                        },
                    );
                }
            }
        }
        // Превью ноды (Unreal/Unity): миниатюра выхода под инлайн-редактором.
        // Видимость — preview_shown: явный выбор пользователя (Some) либо
        // видовой дефолт (развёрнуты только текстуры и текстурные самплы).
        // Кнопка «▲» над ней скрывает превью ОТДЕЛЬНО от тела (едет в .gsg);
        // вместо скрытого — строка с «▼» возвращает миниатюру.
        if self.previews_on && crate::sg_node_preview::previewable(&node.kind) {
            if !crate::sg_node_preview::preview_shown(node) {
                // Размер строго фиксированный: тело ноды живёт в Ui с
                // max_rect(Rect::EVERYTHING) — available_width() бесконечен,
                // и строка «во всю ширину» раздувала ноду до бесконечности.
                let (btn, resp) =
                    ui.allocate_exact_size(egui::vec2(24.0, 12.0), egui::Sense::click());
                if resp.clicked() {
                    node.preview_hidden = Some(false);
                }
                paint_chevron(ui, btn, false, resp.hovered());
            } else {
                let prect = crate::sg_node_preview::draw(ui, self.previews, node.id);
                let btn = egui::Rect::from_center_size(
                    egui::pos2(prect.center().x, prect.top() + 6.0),
                    egui::vec2(22.0, 11.0),
                );
                // allocate ПОСЛЕ картинки — egui отдаёт клик верхнему виджету.
                let resp = ui.allocate_rect(btn, egui::Sense::click());
                if resp.hovered() {
                    ui.painter()
                        .rect_filled(btn, 3.0, egui::Color32::from_black_alpha(140));
                }
                if resp.clicked() {
                    node.preview_hidden = Some(true);
                }
                paint_chevron(ui, btn, true, resp.hovered());
            }
        }
        if node.kind.mip_mode() != previous_mip {
            self.events.changed = true;
            crate::sg_details::preserve_sample_mip_wires(snarl, node_id, previous_mip);
        }
    }

    /// Валидация коннекта: тип выхода — скаляр либо совпадает с типом входа;
    /// входы полиморфных нод принимают любой тип. Один вход — одно ребро
    /// (прежние вытесняются).
    fn connect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<SgNode>) {
        if self.read_only {
            return;
        }
        if !port_match(snarl, from, to) {
            return;
        }
        let old: Vec<OutPinId> = to.remotes.iter().copied().collect();
        for r in old {
            snarl.disconnect(r, to.id);
        }
        snarl.connect(from.id, to.id);
        self.events.changed = true;
    }
    fn disconnect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<SgNode>) {
        if self.read_only {
            return;
        }
        snarl.disconnect(from.id, to.id);
        self.events.changed = true;
    }

    /// ПКМ по фону холста включает меню добавления (show_graph_menu ниже):
    /// без этого хука egui-snarl меню не открывает. Над нодой не
    /// перехватываем — там своё меню (has_node_menu), иначе всплывут оба.
    /// Хук решает только ОТКРЫТИЕ: рендер уже открытого меню от позиции
    /// курсора не зависит (GE-патч vendor/egui-snarl, иначе курсор над
    /// нодой под попапом «гасил» меню на кадр и оно пропадало).
    /// pos здесь экранный (raw interact_pos), как и rect'ы нод из
    /// final_node_rect — сравниваем напрямую.
    fn has_graph_menu(&mut self, pos: egui::Pos2, _snarl: &mut Snarl<SgNode>) -> bool {
        if self.read_only {
            return false;
        }
        !self.node_rects.values().any(|r| r.contains(pos))
    }

    /// Палитра нод: правый клик по фону, категории.
    fn show_graph_menu(&mut self, pos: egui::Pos2, ui: &mut egui::Ui, snarl: &mut Snarl<SgNode>) {
        if self.read_only {
            return;
        }
        ui.label(egui::RichText::new("Добавить ноду").small());
        let next_id = self.next_id;
        let mut align_op: Option<AlignOp> = None;
        // Выравнивание/распределение выделенного (как в Unity SG).
        if self.selected.len() >= 2 {
            ui.menu_button("Выравнивание", |ui| {
                for (label, op) in AlignOp::ALL {
                    if ui.button(*label).clicked() {
                        align_op = Some(*op);
                        ui.close();
                    }
                }
            });
            ui.separator();
        }
        let spawn = self.spawn_menu_body(ui);
        if let Some(op) = align_op {
            let positions: Vec<(u64, egui::Pos2)> = self
                .selected
                .iter()
                .filter_map(|&id| {
                    snarl
                        .nodes_pos_ids()
                        .find(|(_, _, n)| n.id == id)
                        .map(|(_, p, _)| (id, p))
                })
                .collect();
            for (id, p) in align_positions(&positions, op) {
                if let Some((nid, _, _)) = snarl.nodes_pos_ids().find(|(_, _, n)| n.id == id) {
                    if let Some(info) = snarl.get_node_info_mut(nid) {
                        info.pos = p;
                    }
                }
            }
            self.events.changed = true;
        }
        if let Some(kind) = spawn {
            insert_node_kind(snarl, next_id, pos, kind);
            self.events.changed = true;
        }
    }

    /// Брошенный провод на пустом холсте (как в Unity SG): открываем меню
    /// добавления ноды.
    fn has_dropped_wire_menu(&mut self, _src_pins: AnyPins, _snarl: &mut Snarl<SgNode>) -> bool {
        !self.read_only
    }

    /// Новая нода из брошенного провода автоматически подключается к
    /// освобождённому пину: провод из выхода → первый совместимый вход
    /// новой ноды; провод из входа → первый совместимый выход.
    fn show_dropped_wire_menu(
        &mut self,
        pos: egui::Pos2,
        ui: &mut egui::Ui,
        src_pins: AnyPins,
        snarl: &mut Snarl<SgNode>,
    ) {
        if self.read_only {
            return;
        }
        ui.label(egui::RichText::new("Добавить ноду").small());
        let next_id = self.next_id;
        // Список общий с палитрой «Ноды» и ПКМ-меню (spawn_menu_body):
        // класс-фильтр внутри билдера — меню не разъезжаются.
        let Some(kind) = self.spawn_menu_body(ui) else {
            return;
        };
        let nodes = insert_node_kind(snarl, next_id, pos, kind);
        // Драг — один провод: берём первый пин источника. У Repeat для
        // входящего провода нужен Input, для исходящего — Result на Output.
        match src_pins {
            AnyPins::Out(src) => {
                let node = nodes[0];
                if let Some(&src) = src.first() {
                    if let Some(input) = first_compatible_input(snarl, node, src) {
                        let out_pin = snarl.out_pin(src);
                        let in_pin = snarl.in_pin(InPinId { node, input });
                        self.connect(&out_pin, &in_pin, snarl);
                    }
                }
            }
            AnyPins::In(src) => {
                let node = *nodes.last().expect("спавн вернул ноду");
                if let Some(&dst) = src.first() {
                    if let Some(output) = first_compatible_output(snarl, node, dst) {
                        let out_pin = snarl.out_pin(OutPinId { node, output });
                        let in_pin = snarl.in_pin(dst);
                        self.connect(&out_pin, &in_pin, snarl);
                    }
                }
            }
        }
        self.events.changed = true;
    }

    fn has_node_menu(&mut self, _node: &SgNode) -> bool {
        !self.read_only
    }

    fn show_node_menu(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut egui::Ui,
        snarl: &mut Snarl<SgNode>,
    ) {
        let node_id = snarl.get_node(node).map(|n| n.id);
        let kind = snarl.get_node(node).map(|n| n.kind.clone());
        match kind.as_ref() {
            // Нода-подграф: вход (просмотр внутренностей) и расформировать.
            Some(SgNodeKind::Subgraph { sub, .. }) => {
                if ui
                    .button("Раскрыть (войти)")
                    .on_hover_text("показать внутренности; правки пишутся в запись подграфа")
                    .clicked()
                {
                    ui.close();
                    self.events.action = Some(PendingAction::Expand { sub: *sub });
                }
                if ui
                    .button("Расформировать")
                    .on_hover_text("вернуть ноды в основной список и удалить подграф")
                    .clicked()
                {
                    ui.close();
                    self.events.action = Some(PendingAction::Dissolve { sub: *sub });
                }
            }
            _ => {
                // Свернуть выделение (+ эта нода) в подграф: границы —
                // перерезанные рёбра; проверка видов — как в collapse.
                let mut ids = self.selected.clone();
                if let Some(id) = node_id {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                ids.sort_unstable();
                ids.dedup();
                let ids = with_repeat_partners(snarl, &ids);
                let by_id = |id: u64| snarl.nodes().find(|n| n.id == id).map(|n| &n.kind);
                let ok = !ids.is_empty()
                    && ids
                        .iter()
                        .all(|id| by_id(*id).is_some_and(shader_graph::collapsible));
                let btn = ui.add_enabled(ok, egui::Button::new("Свернуть в подграф"));
                if ok && btn.clicked() {
                    ui.close();
                    let count = snarl
                        .nodes()
                        .filter(|n| matches!(n.kind, SgNodeKind::Subgraph { .. }))
                        .count();
                    self.events.action = Some(PendingAction::Collapse {
                        ids,
                        name: format!("Подграф {}", count + 1),
                    });
                } else if !ok {
                    btn.on_disabled_hover_text(
                        "выделение пусто либо содержит выходную ноду, вершинную стадию или подграф",
                    );
                }
            }
        }
        ui.separator();
        if ui.button("Удалить").clicked() {
            ui.close();
            remove_node_and_repeat_partner(snarl, node);
            self.events.changed = true;
        }
    }
}
