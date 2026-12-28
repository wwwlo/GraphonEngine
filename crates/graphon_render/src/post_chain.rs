//! Scene-owned order of HDR filters and side-input producers. Temporal resolve,
//! display conversion and LDR stages are deliberately outside this domain.

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PostEffect {
    ShaderGraphs,
    DepthOfField,
    Bloom,
    Exposure,
    LensFlares,
}

use PostEffect::*;

const DEFAULT: [PostEffect; 5] = [ShaderGraphs, DepthOfField, Bloom, Exposure, LensFlares];

impl PostEffect {
    pub fn key(self) -> &'static str {
        match self {
            ShaderGraphs => "shader_post",
            DepthOfField => "dof",
            Bloom => "bloom",
            Exposure => "exposure",
            LensFlares => "lens_flares",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        DEFAULT.into_iter().find(|effect| effect.key() == key)
    }

    fn stages(self) -> &'static [&'static str] {
        match self {
            ShaderGraphs => &["shader_post"],
            DepthOfField => &["dof"],
            Bloom => &["bloom_down", "bloom_up"],
            Exposure => &["exposure"],
            LensFlares => &["lens_flares"],
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct PostEffectOrder([PostEffect; 5]);

impl Default for PostEffectOrder {
    fn default() -> Self {
        Self(DEFAULT)
    }
}

impl PostEffectOrder {
    pub fn effects(&self) -> &[PostEffect; 5] {
        &self.0
    }

    /// Keep the first occurrence; append missing stages in their legacy order.
    pub fn from_effects(input: impl IntoIterator<Item = PostEffect>) -> Self {
        let mut order = DEFAULT;
        let mut len = 0;
        for effect in input.into_iter().chain(DEFAULT) {
            if !order[..len].contains(&effect) {
                order[len] = effect;
                len += 1;
                if len == order.len() {
                    break;
                }
            }
        }
        Self(order)
    }

    pub fn move_by(&mut self, index: usize, delta: isize) -> bool {
        let Some(to) = index.checked_add_signed(delta) else {
            return false;
        };
        if index >= self.0.len() || to >= self.0.len() || index == to {
            return false;
        }
        if to < index {
            self.0[to..=index].rotate_right(1);
        } else {
            self.0[index..=to].rotate_left(1);
        }
        true
    }
}

/// A working source may start at temporal resolve, but writes can never return there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HdrColor {
    #[default]
    Resolved,
    A,
    B,
}

impl HdrColor {
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Resolved | Self::B => Self::A,
            Self::A => Self::B,
        }
    }

    pub(crate) fn next_target(self, rt: &crate::resources::RenderTargets) -> &wgpu::TextureView {
        match self {
            Self::Resolved | Self::B => &rt.post_a,
            Self::A => &rt.post_b,
        }
    }

    pub(crate) fn binding(self, frame: u64) -> usize {
        match self {
            Self::Resolved => (frame % 2) as usize,
            Self::A => 2,
            Self::B => 3,
        }
    }

    pub(crate) fn composite_slot(self) -> usize {
        match self {
            Self::Resolved => 0,
            Self::A => 1,
            Self::B => 2,
        }
    }
}

/// Bind-group slots 0..=4 are the legacy HDR/sky layout. Extra views share
/// the exact same immutable SceneColor interface; no new color textures.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PostSource {
    A = 2,
    B = 3,
    Fogged = 5,
    Display = 6,
    DisplayScratch = 7,
}

impl PostSource {
    pub(crate) fn view(self, rt: &crate::resources::RenderTargets) -> &wgpu::TextureView {
        match self {
            Self::A => &rt.post_a,
            Self::B => &rt.post_b,
            Self::Fogged => &rt.fogged,
            Self::Display => &rt.intermediate,
            Self::DisplayScratch => &rt.sharpened,
        }
    }

    /// The last pass always feeds A to both TAA implementations without a copy.
    pub(crate) fn before_taa(index: usize, count: usize) -> (Self, Self) {
        let dst = if (count - index) % 2 == 1 {
            Self::A
        } else {
            Self::B
        };
        let src = if index == 0 {
            Self::Fogged
        } else if dst == Self::A {
            Self::B
        } else {
            Self::A
        };
        (src, dst)
    }

    /// Start on the alternate output only for odd counts, end on Display.
    pub(crate) fn composite_target(count: usize) -> Self {
        if count % 2 == 0 {
            Self::Display
        } else {
            Self::DisplayScratch
        }
    }

    pub(crate) fn next_ldr(self) -> Self {
        match self {
            Self::Display => Self::DisplayScratch,
            Self::DisplayScratch => Self::Display,
            _ => unreachable!("not a display target"),
        }
    }
}

/// Physical execution slots are permuted only inside the contiguous HDR tail.
/// Stable stage IDs remain the keys for skip masks, timers and profiler reports.
pub(crate) struct PostStageSlots {
    first: usize,
    ids: [usize; 6],
}

impl PostStageSlots {
    pub(crate) const CANONICAL: [&'static str; 6] = [
        "shader_post",
        "dof",
        "bloom_down",
        "bloom_up",
        "exposure",
        "lens_flares",
    ];

    fn new(names: &[crate::stage::Stage], order: PostEffectOrder) -> Self {
        let Some(first) = names
            .windows(6)
            .position(|stages| stages.iter().map(|stage| stage.name).eq(Self::CANONICAL))
        else {
            // Custom/test stage list: preserve its physical order.
            return Self {
                first: usize::MAX,
                ids: [0; 6],
            };
        };
        let mut ids = [0; 6];
        for (out, name) in ids
            .iter_mut()
            .zip(order.0.into_iter().flat_map(PostEffect::stages))
        {
            *out = first + Self::CANONICAL.iter().position(|key| key == name).unwrap();
        }
        Self { first, ids }
    }

    fn effective_order(
        &self,
        stages: &[crate::stage::Stage],
        requested: PostEffectOrder,
    ) -> PostEffectOrder {
        if self.first != usize::MAX {
            return requested;
        }
        PostEffectOrder::from_effects(stages.iter().filter_map(|s| match s.name {
            "bloom_down" => Some(Bloom),
            name => PostEffect::from_key(name),
        }))
    }

    pub(crate) fn stage(&self, slot: usize) -> usize {
        slot.checked_sub(self.first)
            .and_then(|i| self.ids.get(i))
            .copied()
            .unwrap_or(slot)
    }
}

fn stage_of(graph: &crate::snapshot::SgFrameGraph) -> crate::shader_graph::PostStage {
    if graph.code.is_some() {
        Default::default()
    } else {
        graph.graph.post_stage
    }
}

/// Resolve the small upstream subset *before* temporal uniforms are uploaded.
/// Invalid shaders never become inputs, even when their authored contents change.
/// Downstream variants are prepared as usual; cache hits do not compile twice.
/// Time, camera motion and later effects deliberately do not reset TAA.
/// No per-frame graph serialization or scanning of material uniform pages.
pub(crate) fn prepare_pre_taa_signature(
    device: &wgpu::Device,
    resources: &mut crate::resources::FrameResources,
    snapshot: &crate::RenderSnapshot,
    stages: &[crate::stage::Stage],
    skips: &[Option<&'static str>],
) -> u64 {
    use std::hash::{Hash, Hasher};
    if snapshot
        .local_post
        .graph_weights
        .iter()
        .enumerate()
        .take(snapshot.post_graphs.len())
        .any(|(i, _)| {
            let w = snapshot.local_post.graph_weight(i);
            w > 0.0 && w < 1.0
        })
        && resources.local_graph_mix.is_none()
    {
        resources.local_graph_mix =
            Some(crate::passes::post::LocalGraphMix::new(device, resources));
    }
    if snapshot.post_graphs.is_empty()
        || snapshot.debug_view != crate::DebugView::Final
        || !["taa", "shader_post"].into_iter().all(|name| {
            stages
                .iter()
                .zip(skips)
                .any(|(s, skip)| s.name == name && skip.is_none())
        })
    {
        return 0;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut any = false;
    let mut samples_materials = false;
    for fg in snapshot
        .post_graphs
        .iter()
        .take(crate::resources::SG_POST_PARAM_PAGES)
        .enumerate()
        .filter(|(i, fg)| {
            snapshot.local_post.graph_weight(*i) > 0.0
                && stage_of(fg) == crate::shader_graph::PostStage::BeforeTaa
        })
        .map(|(_, fg)| fg)
    {
        resources.ensure_surface_variants(
            device,
            &[fg],
            &snapshot.fn_graphs,
            &snapshot.custom_params.layout,
        );
        let Some(v) = valid_variant(resources, fg) else {
            continue;
        };
        samples_materials |= resources.surface_variants[v]
            .post
            .as_ref()
            .is_some_and(|(_, reads)| *reads);
        any = true;
        (
            fg.uid,
            fg.identity_hash,
            fg.params_key,
            crate::ShaderGraph::static_hash_of(&fg.statics),
        )
            .hash(&mut h);
    }
    if any {
        snapshot.custom_params.layout.layout_hash().hash(&mut h);
        if samples_materials {
            (
                snapshot.textures.gpu_change_sequence(),
                snapshot.textures_data.gpu_change_sequence(),
            )
                .hash(&mut h);
        }
        h.finish()
    } else {
        0
    }
}

fn valid_variant(
    resources: &crate::resources::FrameResources,
    fg: &crate::snapshot::SgFrameGraph,
) -> Option<usize> {
    let key = if fg.code.is_some() {
        0
    } else {
        crate::ShaderGraph::static_hash_of(&fg.statics)
    };
    let &index = resources.surface_variant_of.get(&(fg.uid, key))?;
    let variant = &resources.surface_variants[index];
    (variant.post.is_some() && variant.error.is_none()).then_some(index)
}

/// Immutable dataflow, resolved *after* graph variants have been prepared and prior
/// to recording any encoder range. A skipped or invalid producer never flips color.
pub(crate) struct PostFramePlan {
    pub(crate) slots: PostStageSlots,
    pub(crate) graphs: Vec<(usize, usize)>,
    pub(crate) before_taa: Vec<(usize, usize)>,
    pub(crate) invalidate_pre_history: bool,
    pub(crate) before_final_aa: Vec<(usize, usize)>,
    /// All current-frame SMAA producers precede the CAS input read.
    pub(crate) smaa_valid: bool,
    /// None means no current display producer; true bypasses an absent/non-published CAS pass.
    pub(crate) bypass_cas: Option<bool>,
    inputs: [HdrColor; 5],
    pub(crate) local_input: HdrColor,
    pub(crate) final_color: HdrColor,
    pub(crate) order: PostEffectOrder,
}

impl PostFramePlan {
    pub(crate) fn new(
        stages: &[crate::stage::Stage],
        skips: &[Option<&'static str>],
        snapshot: &crate::RenderSnapshot,
        resources: &crate::resources::FrameResources,
        invalidate_pre_history: bool,
    ) -> Self {
        let slots = PostStageSlots::new(stages, snapshot.post.order);
        let stage_runs = |name| {
            stages
                .iter()
                .zip(skips)
                .any(|(s, skip)| s.name == name && skip.is_none())
        };
        use crate::shader_graph::PostStage;
        let mut graphs = Vec::new();
        let mut before_taa = Vec::new();
        let mut before_final_aa = Vec::new();
        if stage_runs("shader_post") {
            let final_view = snapshot.debug_view == crate::DebugView::Final;
            let pre = final_view && stage_runs("taa");
            let display = final_view && stage_runs("post_composite");
            for (page, fg) in snapshot
                .post_graphs
                .iter()
                .take(crate::resources::SG_POST_PARAM_PAGES)
                .enumerate()
            {
                if snapshot.local_post.graph_weight(page) == 0.0 {
                    continue;
                }
                let Some(v) = valid_variant(resources, fg) else {
                    continue;
                };
                match stage_of(fg) {
                    PostStage::HdrStack => graphs.push((page, v)),
                    PostStage::BeforeTaa if pre => before_taa.push((page, v)),
                    PostStage::BeforeFinalAa if display => before_final_aa.push((page, v)),
                    _ => {}
                }
            }
        }
        let ordered = |names: &[&str]| {
            let mut last = None;
            names.iter().all(|&name| {
                let current = stages
                    .iter()
                    .zip(skips)
                    .position(|(stage, skip)| stage.name == name && skip.is_none());
                let valid = current.is_some_and(|i| last.is_none_or(|previous| previous < i));
                last = current;
                valid
            })
        };
        let smaa_valid = snapshot.post.smaa_threshold != 0.
            && snapshot.debug_view.transparency_producers().is_none()
            && resources.smaa_weights_group().is_some()
            && ordered(&[
                "post_composite",
                "smaa_edge",
                "smaa_weights",
                "smaa_blend",
                "cas_sharpen",
            ]);
        let bypass_cas = if snapshot.debug_view != crate::DebugView::Final {
            Some(false) // diagnostic stages have their own production/clear contracts
        } else {
            ordered(&["post_composite", "blit_to_swapchain"])
                .then(|| !ordered(&["post_composite", "cas_sharpen", "blit_to_swapchain"]))
        };
        let advanced = &resources.advanced_post;
        let dof = stage_runs("dof")
            && if snapshot.post.bokeh_dof.enabled {
                advanced.bokeh.is_some()
            } else {
                snapshot.post.dof_max_coc > 0.0
            };
        let order = slots.effective_order(stages, snapshot.post.order);
        let start = if advanced.motion_valid {
            HdrColor::A
        } else {
            HdrColor::Resolved
        };
        let (inputs, local_input) = Self::routes_from(start, order, graphs.len(), dof);
        let final_color = if advanced.local.is_some() {
            local_input.next()
        } else {
            local_input
        };
        Self {
            slots,
            graphs,
            before_taa,
            invalidate_pre_history,
            before_final_aa,
            smaa_valid,
            bypass_cas,
            inputs,
            local_input,
            final_color,
            order,
        }
    }

    #[cfg(test)]
    fn routes(order: PostEffectOrder, graph_count: usize, dof: bool) -> ([HdrColor; 5], HdrColor) {
        Self::routes_from(HdrColor::Resolved, order, graph_count, dof)
    }

    fn routes_from(
        mut current: HdrColor,
        order: PostEffectOrder,
        graph_count: usize,
        dof: bool,
    ) -> ([HdrColor; 5], HdrColor) {
        let mut inputs = [current; 5];
        for effect in order.0 {
            inputs[effect as usize] = current;
            let writes = match effect {
                ShaderGraphs => graph_count,
                DepthOfField => usize::from(dof),
                _ => 0,
            };
            for _ in 0..writes {
                current = current.next();
            }
        }
        (inputs, current)
    }

    pub(crate) fn input(&self, effect: PostEffect) -> HdrColor {
        self.inputs[effect as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn anchored_routes_never_read_the_destination_and_need_no_copy() {
        for count in 0..=crate::resources::SG_POST_PARAM_PAGES {
            let mut pre = PostSource::Fogged;
            let mut ldr = PostSource::composite_target(count);
            for i in 0..count {
                let (src, dst) = PostSource::before_taa(i, count);
                assert_eq!(src, pre);
                assert_ne!(src, dst);
                pre = dst;
                let dst = ldr.next_ldr();
                assert_ne!(ldr, dst);
                ldr = dst;
            }
            assert_eq!(
                pre,
                if count == 0 {
                    PostSource::Fogged
                } else {
                    PostSource::A
                }
            );
            assert_eq!(ldr, PostSource::Display);
        }
    }

    #[test]
    fn pre_history_tracks_only_reachable_material_inputs_not_scene_color() {
        let template = r#"
          @group(1) @binding(0) var scene: texture_2d<f32>;
          @group(1) @binding(7) var material: texture_2d<f32>;
          fn nested() -> vec4f { return textureLoad(material, vec2i(0), 0); }
          @fragment fn fs_post() -> @location(0) vec4f { return RESULT; }
        "#;
        for (result, expected) in [
            ("nested()", true),
            ("textureLoad(scene, vec2i(0), 0)", false),
            ("vec4f(0.0)", false),
        ] {
            let code = template.replace("RESULT", result);
            assert_eq!(
                crate::passes::sky::SkyDependencies::of_entry(&code, "fs_post").textures,
                expected
            );
        }
    }

    #[test]
    fn legacy_defaults_and_repair_are_stable() {
        assert_eq!(PostEffectOrder::default().effects(), &DEFAULT);
        let mut order = PostEffectOrder::from_effects([Exposure, Exposure, DepthOfField]);
        assert_eq!(
            order.effects(),
            &[Exposure, DepthOfField, ShaderGraphs, Bloom, LensFlares]
        );
        assert!(!order.move_by(0, -1));
        assert!(order.move_by(4, -3));
        assert_eq!(
            order.effects(),
            &[Exposure, LensFlares, DepthOfField, ShaderGraphs, Bloom]
        );
        assert!(!order.move_by(5, -1));
        for effect in DEFAULT {
            assert_eq!(PostEffect::from_key(effect.key()), Some(effect));
        }
    }
    #[test]
    fn taps_read_the_last_valid_hdr_writer_in_scene_order() {
        use HdrColor::*;
        let order = PostEffectOrder::from_effects([
            Bloom,
            DepthOfField,
            Exposure,
            ShaderGraphs,
            LensFlares,
        ]);
        for graphs in 0..=3 {
            for dof in [false, true] {
                let (taps, final_color) = PostFramePlan::routes(order, graphs, dof);
                let mut expected = Resolved;
                assert_eq!(taps[Bloom as usize], expected);
                if dof {
                    expected = expected.next();
                }
                assert_eq!(taps[Exposure as usize], expected);
                assert_eq!(taps[ShaderGraphs as usize], expected);
                for _ in 0..graphs {
                    expected = expected.next();
                }
                assert_eq!(taps[LensFlares as usize], expected);
                assert_eq!(final_color, expected);
            }
        }
    }
    #[test]
    fn all_120_orders_bind_the_right_hdr_at_each_tap() {
        let stages = crate::default_stages();
        let start = stages.iter().position(|s| s.name == "shader_post").unwrap();
        let mut tested = 0;
        // Factoradic decoding visits each permutation of the five effects once.
        for mut code in 0..120 {
            let mut candidates = DEFAULT.to_vec();
            let order = PostEffectOrder::from_effects(std::iter::from_fn(|| {
                if candidates.is_empty() {
                    return None;
                }
                let index = code % candidates.len();
                code /= candidates.len();
                Some(candidates.remove(index))
            }));
            let slots = PostStageSlots::new(&stages, order);
            let graph_position = order.0.iter().position(|&e| e == ShaderGraphs).unwrap();
            let dof_position = order.0.iter().position(|&e| e == DepthOfField).unwrap();
            for graph_count in 0..=3 {
                for dof in [false, true] {
                    let (inputs, output) = PostFramePlan::routes(order, graph_count, dof);
                    for i in 0..=5 {
                        let writes = usize::from(graph_position < i) * graph_count
                            + usize::from(dof && dof_position < i);
                        let expected = match writes {
                            0 => HdrColor::Resolved,
                            n if n % 2 == 1 => HdrColor::A,
                            _ => HdrColor::B,
                        };
                        let actual = order.0.get(i).map_or(output, |e| inputs[*e as usize]);
                        assert_eq!(actual, expected, "{order:?} {graph_count} {dof} at {i}");
                    }
                    // Start after an optional Motion Blur writer and end with the optional
                    // Local Exposure writer. A/B must never alias temporal history or source.
                    let (motion_inputs, last) =
                        PostFramePlan::routes_from(HdrColor::A, order, graph_count, dof);
                    for i in 0..=5 {
                        let writes = 1
                            + usize::from(graph_position < i) * graph_count
                            + usize::from(dof && dof_position < i);
                        let expected = if writes % 2 == 1 {
                            HdrColor::A
                        } else {
                            HdrColor::B
                        };
                        assert_eq!(
                            order.0.get(i).map_or(last, |e| motion_inputs[*e as usize]),
                            expected
                        );
                    }
                    assert_ne!(last, last.next());
                    tested += 1;
                }
            }
            let emitted: Vec<_> = (start..start + 6)
                .map(|p| stages[slots.stage(p)].name)
                .collect();
            // The producer and reconstruction of bloom may never be separated.
            assert!(emitted.windows(2).any(|p| p == ["bloom_down", "bloom_up"]));
            let mut stable = (start..start + 6)
                .map(|p| slots.stage(p))
                .collect::<Vec<_>>();
            stable.sort_unstable();
            assert!(stable.into_iter().eq(start..start + 6));
        }
        assert_eq!(tested, 960);
    }

    #[test]
    fn custom_stage_list_uses_observed_order_not_requested_slots() {
        let mut stages = crate::default_stages();
        let graphs = stages.iter().position(|s| s.name == "shader_post").unwrap();
        let dof = stages.iter().position(|s| s.name == "dof").unwrap();
        stages.swap(graphs, dof);
        let requested = PostEffectOrder::default();
        let slots = PostStageSlots::new(&stages, requested);
        assert_eq!(slots.stage(graphs), graphs);
        let actual = slots.effective_order(&stages, requested);
        assert_eq!(actual.effects()[..2], [DepthOfField, ShaderGraphs]);
        let (taps, _) = PostFramePlan::routes(actual, 1, true);
        assert_eq!(taps[ShaderGraphs as usize], HdrColor::A);
    }

    #[test]
    fn global_and_camera_post_pages_end_before_first_compute_page() {
        use crate::resources::*;
        let first_compute = MAX_GRAPH_DRAWS + SG_POST_PARAM_PAGES;
        let last_camera = MAX_GRAPH_DRAWS + 16 + 15;
        assert!(
            last_camera < first_compute,
            "last camera uniform overlaps compute"
        );
    }

    #[test]
    fn sky_page_is_not_an_addressable_post_graph_or_compute_page() {
        use crate::resources::*;
        assert!(SG_SKY_PARAM_PAGE >= MAX_GRAPH_DRAWS + SG_POST_PARAM_PAGES + MAX_SG_COMPUTE_STACK);
        assert!(SG_SKY_PARAM_PAGE < SG_SHADOW_PARAM_BASE);
    }

    #[test]
    fn legal_orders_expand_bloom_as_a_single_pair_and_preserve_non_post_slots() {
        let stages = crate::default_stages();
        let start = stages.iter().position(|s| s.name == "shader_post").unwrap();
        let order = PostEffectOrder::from_effects([
            DepthOfField,
            Bloom,
            LensFlares,
            ShaderGraphs,
            Exposure,
        ]);
        let slots = PostStageSlots::new(&stages, order);
        assert_eq!(
            (start..start + 6)
                .map(|p| stages[slots.stage(p)].name)
                .collect::<Vec<_>>(),
            [
                "dof",
                "bloom_down",
                "bloom_up",
                "lens_flares",
                "shader_post",
                "exposure"
            ]
        );
        for p in (0..start).chain(start + 6..stages.len()) {
            assert_eq!(slots.stage(p), p);
        }
    }
}
