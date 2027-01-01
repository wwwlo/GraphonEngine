use super::*;

fn state(prefs: &Overrides, overrides: &[(&str, &str)]) -> RuntimeConfig {
    RuntimeConfig::with_env(prefs, |name| {
        overrides
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, raw)| raw.into())
    })
}

#[test]
fn pipeline_compile_threads_defaults_to_four_and_offers_serial_after_restart() {
    let mut prefs = Overrides::default();
    let config = state(&prefs, &[]);
    let key = Key::PipelineCompileThreads;
    assert_eq!(config.current(key).value, Value::Integer(4));
    prefs.set(key, Value::Integer(1)).unwrap();
    assert!(config.is_pending(key, &prefs));
    assert!(!config.apply_live(key, &prefs));
    assert_eq!(state(&prefs, &[]).current(key).value, Value::Integer(1));
    assert_eq!(
        state(&prefs, &[("GRAPHON_PIPELINE_COMPILE_THREADS", "2")])
            .current(key)
            .value,
        Value::Integer(2)
    );
}

#[test]
fn encoding_changes_at_frame_boundary_and_persists_but_device_changes_wait() {
    let mut prefs = Overrides::default();
    let config = state(&prefs, &[]);
    assert_eq!(config.encoding_policy(), (1, false));
    prefs.set(Key::ParallelEncode, Value::Bool(true)).unwrap();
    config.apply_live(Key::ParallelEncode, &prefs);
    for n in [2, 4] {
        prefs.set(Key::EncodeThreads, Value::Integer(n)).unwrap();
        assert!(config.apply_live(Key::EncodeThreads, &prefs));
        assert_eq!(config.encoding_policy(), (n as usize, true));
        assert_eq!(state(&prefs, &[]).encoding_policy(), (n as usize, true));
    }
    prefs.set(Key::HardwareRt, Value::Bool(true)).unwrap();
    assert!(!config.apply_live(Key::HardwareRt, &prefs));
    assert!(config.is_pending(Key::HardwareRt, &prefs));
    assert_eq!(
        state(&prefs, &[]).current(Key::HardwareRt).value,
        Value::Bool(true)
    );
}

#[test]
fn ssr_indirect_is_default_with_direct_opt_out_at_startup() {
    let mut prefs = Overrides::default();
    let default = state(&prefs, &[]);
    assert_eq!(
        default.current(Key::SsrIndirect),
        Effective::default_for(Key::SsrIndirect)
    );
    assert_eq!(Key::SsrIndirect.spec().default, Value::Bool(true));

    prefs.set(Key::SsrIndirect, Value::Bool(false)).unwrap();
    assert!(default.is_pending(Key::SsrIndirect, &prefs));
    assert!(!default.apply_live(Key::SsrIndirect, &prefs));
    assert_eq!(
        state(&prefs, &[]).current(Key::SsrIndirect).value,
        Value::Bool(false)
    );
    let launch = state(&prefs, &[("GRAPHON_SSR_INDIRECT", "1")]);
    assert_eq!(launch.current(Key::SsrIndirect).source, Source::Environment);
    assert_eq!(launch.current(Key::SsrIndirect).value, Value::Bool(true));
}

#[test]
fn external_launch_is_visible_and_blocks_live_changes_without_overwriting_saved() {
    let mut prefs = Overrides::default();
    prefs.set(Key::EncodeThreads, Value::Integer(2)).unwrap();
    let config = state(
        &prefs,
        &[
            ("GRAPHON_ENCODE_THREADS", " 4 "),
            ("GRAPHON_INPUT_TRACE", "0"),
        ],
    );
    let current = config.current(Key::EncodeThreads);
    assert_eq!(current.source, Source::Environment);
    assert_eq!(current.value, Value::Integer(4));
    assert_eq!(prefs.get(Key::EncodeThreads), Some(Value::Integer(2)));
    assert!(!config.is_pending(Key::EncodeThreads, &prefs));
    prefs.set(Key::InputTrace, Value::Bool(true)).unwrap();
    assert!(!config.apply_live(Key::InputTrace, &prefs));
    assert_eq!(config.current(Key::InputTrace).value, Value::Bool(false));
}

#[test]
fn malformed_env_and_prefs_do_not_hide_valid_config_or_enable_features() {
    let prefs: Overrides = serde_yaml_ng::from_str(
        "GRAPHON_ENCODE_THREADS: 999\nGRAPHON_FOLIAGE_DENSITY_MIN: .nan\nGRAPHON_PARALLEL_ENCODE: {bad: true}\nGRAPHON_DUMP_RAW: false\nFUTURE_KEY: [4, 5]\n",
    ).unwrap();
    let config = state(&prefs, &[("GRAPHON_ENCODE_THREADS", "several")]);
    assert!(config.invalid_environment(Key::EncodeThreads));
    assert_eq!(config.current(Key::EncodeThreads).value, Value::Integer(8));
    assert_eq!(
        config.current(Key::FoliageDensityMin),
        Effective::default_for(Key::FoliageDensityMin)
    );
    assert_eq!(config.current(Key::ParallelEncode).source, Source::Default);
    assert_eq!(config.current(Key::RawDump).value, Value::Bool(false));
    let saved = serde_yaml_ng::to_string(&prefs).unwrap();
    assert!(saved.contains("GRAPHON_ENCODE_THREADS: 8"));
    assert!(!saved.contains("GRAPHON_PARALLEL_ENCODE"));
    assert!(!saved.contains("FUTURE_KEY"));
}

#[test]
fn live_settings_apply_per_key_and_reset_without_restart() {
    let mut prefs = Overrides::default();
    let config = state(&prefs, &[]);
    prefs
        .set(Key::CullProfileDetail, Value::Bool(true))
        .unwrap();
    assert!(config.apply_live(Key::CullProfileDetail, &prefs));
    assert_eq!(config.current(Key::CullProfileDetail).source, Source::Saved);
    assert!(!config.is_pending(Key::CullProfileDetail, &prefs));
    prefs.reset(Key::CullProfileDetail);
    assert!(config.apply_live(Key::CullProfileDetail, &prefs));
    assert_eq!(
        config.current(Key::CullProfileDetail),
        Effective::default_for(Key::CullProfileDetail)
    );
}

#[test]
fn incompatible_proxy_modes_cannot_panic_on_restart() {
    let mut prefs = Overrides::default();
    prefs.set(Key::ProxyNearFirst, Value::Bool(true)).unwrap();
    prefs.set(Key::ProxyThreaded, Value::Bool(true)).unwrap();
    let config = state(&prefs, &[]);
    assert_eq!(
        config.current(Key::ProxyNearFirst).source,
        Source::Constrained
    );
    assert_eq!(
        config.current(Key::ProxyNearFirst).value,
        Value::Bool(false)
    );
    assert_eq!(config.current(Key::ProxyThreaded).value, Value::Bool(true));
    let env = state(&prefs, &[("GRAPHON_PROXY_BVH_NEAR_FIRST", "1")]);
    assert_eq!(env.current(Key::ProxyNearFirst).value, Value::Bool(true));
    assert_eq!(env.current(Key::ProxyThreaded).value, Value::Bool(false));
    assert_eq!(env.current(Key::ProxyThreaded).source, Source::Constrained);
}

#[test]
fn affinity_has_no_unchecked_shift_or_empty_ranges() {
    assert_eq!(parse_affinity("0-2,63"), Some(0b111 | 1 << 63));
    for raw in ["64", "7-2", "7, ", "-2", "x", "1,,2"] {
        assert_eq!(parse_affinity(raw), None, "{raw}");
    }
}

#[test]
fn forward_fill_matched_depth_is_opt_in_at_launch() {
    let key = Key::ALL
        .iter()
        .copied()
        .find(|key| key.spec().env == "GRAPHON_FORWARD_EXACT_DEPTH")
        .expect("Forward exact depth must be an explicit opt-in, not the default path");
    assert_eq!(key.spec().default, Value::Bool(false));
    assert_eq!(key.spec().apply, Apply::Restart);
    let mut prefs = Overrides::default();
    let running = state(&prefs, &[]);
    assert_eq!(running.current(key).value, Value::Bool(false));
    prefs.set(key, Value::Bool(true)).unwrap();
    assert!(running.is_pending(key, &prefs));
    assert!(!running.apply_live(key, &prefs));
    assert_eq!(running.current(key).value, Value::Bool(false));
    assert_eq!(state(&prefs, &[]).current(key).value, Value::Bool(true));
    let launch = state(&prefs, &[("GRAPHON_FORWARD_EXACT_DEPTH", "0")]);
    assert_eq!(launch.current(key).source, Source::Environment);
    assert_eq!(launch.current(key).value, Value::Bool(false));
}

#[test]
fn oit_hdr_mip_deferral_is_an_explicit_restart_toggle() {
    let key = Key::OitDeferHdrMips;
    assert_eq!(key.spec().env, "GRAPHON_OIT_DEFER_HDR_MIPS");
    assert_eq!(key.spec().apply, Apply::Restart);
    assert_eq!(key.spec().default, Value::Bool(true));
    let mut prefs = Overrides::default();
    let running = state(&prefs, &[]);
    prefs.set(key, Value::Bool(false)).unwrap();
    assert!(running.is_pending(key, &prefs));
    assert!(!running.apply_live(key, &prefs));
    let launch = state(&prefs, &[("GRAPHON_OIT_DEFER_HDR_MIPS", "1")]);
    assert_eq!(launch.current(key).value, Value::Bool(true));
}

#[test]
fn proxy_segment_masks_are_independent_from_triangle_masks_and_require_restart() {
    let key = Key::ALL
        .iter()
        .copied()
        .find(|key| key.spec().env == "GRAPHON_PROXY_SEGMENT_MASKS")
        .expect("Proxy segment masks should be available in editor settings");
    assert_eq!(key.spec().category, Category::Ray);
    assert_eq!(key.spec().apply, Apply::Restart);
    assert_eq!(key.spec().default, Value::Bool(false));

    let mut prefs = Overrides::default();
    let running = state(&prefs, &[("GRAPHON_RT_SEGMENT_MASKS", "1")]);
    assert_eq!(running.current(key).value, Value::Bool(false));
    prefs.set(key, Value::Bool(true)).unwrap();
    assert!(running.is_pending(key, &prefs));
    assert!(!running.apply_live(key, &prefs));
    let restarted = state(&prefs, &[]);
    assert_eq!(restarted.current(key).value, Value::Bool(true));
    assert_eq!(
        restarted.current(Key::RtSegmentMasks).value,
        Value::Bool(false)
    );
    let launch = state(&prefs, &[("GRAPHON_PROXY_SEGMENT_MASKS", "0")]);
    assert_eq!(launch.current(key).source, Source::Environment);
    assert_eq!(launch.current(key).value, Value::Bool(false));
}

#[test]
fn proxy_segment_group_persists_without_enabling_masks_and_only_applies_at_launch() {
    let key = Key::ProxySegmentGroup;
    let group = |size| Value::Text(Cow::Borrowed(size));
    let env = key.spec().env;
    assert_eq!(env, "GRAPHON_PROXY_SEGMENT_GROUP");
    assert_eq!(key.spec().category, Category::Ray);
    assert_eq!(key.spec().apply, Apply::Restart);
    let mut prefs = Overrides::default();
    let running = state(&prefs, &[]);
    assert_eq!(running.current(key).value, group("4"));

    for size in ["16", "32"] {
        prefs.set(key, group(size)).unwrap();
        assert!(running.is_pending(key, &prefs));
        assert!(!running.apply_live(key, &prefs));
        assert_eq!(running.current(key).value, group("4"));

        let saved = serde_yaml_ng::to_string(&prefs).unwrap();
        let restored = serde_yaml_ng::from_str(&saved).unwrap();
        let restarted = state(&restored, &[]);
        assert_eq!(restarted.current(key).source, Source::Saved);
        assert_eq!(restarted.current(key).value, group(size));
        assert_eq!(
            restarted.current(Key::ProxySegmentMasks).value,
            Value::Bool(false)
        );
        assert_eq!(
            restarted.current(Key::RtSegmentMasks).value,
            Value::Bool(false)
        );
    }

    assert!(prefs.set(key, group("8")).is_err());
    let invalid = state(&prefs, &[(env, "8")]);
    assert!(invalid.invalid_environment(key));
    assert_eq!(invalid.current(key).value, group("32"));
    let launch = state(&prefs, &[(env, "16"), ("GRAPHON_PROXY_SEGMENT_MASKS", "1")]);
    assert_eq!(launch.current(key).source, Source::Environment);
    assert_eq!(launch.current(key).value, group("16"));
    assert_eq!(
        launch.current(Key::ProxySegmentMasks).value,
        Value::Bool(true)
    );
    prefs.set(key, group("4")).unwrap();
    assert!(prefs.get(key).is_none());
}

#[test]
fn planar_capture_settings_are_hot_validated_and_persisted() {
    let budget = Key::PlanarCaptureBudget;
    let dirty = Key::PlanarDirtyReuse;
    let cull = Key::PlanarGpuCull;
    let mut prefs = Overrides::default();
    let running = state(&prefs, &[]);
    assert_eq!(running.current(budget).value, Value::Integer(4));
    assert_eq!(running.current(dirty).value, Value::Bool(true));
    assert_eq!(running.current(cull).value, Value::Bool(true));
    for key in [budget, dirty, cull] {
        assert_eq!(key.spec().apply, Apply::Hot);
        assert_eq!(key.spec().category, Category::Light);
    }
    prefs.set(budget, Value::Integer(0)).unwrap();
    assert_eq!(prefs.get(budget), Some(Value::Integer(1)));
    prefs.set(budget, Value::Integer(5)).unwrap();
    assert!(prefs.get(budget).is_none());
    prefs.set(budget, Value::Integer(1)).unwrap();
    prefs.set(dirty, Value::Bool(false)).unwrap();
    prefs.set(cull, Value::Bool(false)).unwrap();
    for key in [budget, dirty, cull] {
        assert!(running.apply_live(key, &prefs));
    }
    assert_eq!(running.current(budget).value, Value::Integer(1));
    assert_eq!(running.current(dirty).value, Value::Bool(false));
    assert_eq!(running.current(cull).value, Value::Bool(false));
    let restored = serde_yaml_ng::from_str(&serde_yaml_ng::to_string(&prefs).unwrap()).unwrap();
    let launch = state(&restored, &[(budget.spec().env, "3")]);
    assert_eq!(launch.current(budget).value, Value::Integer(3));
    assert_eq!(launch.current(budget).source, Source::Environment);
    assert_eq!(launch.current(dirty).value, Value::Bool(false));
}

#[test]
fn ssr_ray_distance_is_hot_validated_and_persisted() {
    let env = "GRAPHON_SSR_RAY_DISTANCE";
    let key = Key::ALL
        .iter()
        .copied()
        .find(|k| k.spec().env == env)
        .expect("SSR geometric ray range must be a configurable setting");
    let mut prefs = Overrides::default();
    let running = state(&prefs, &[]);
    assert_eq!(key.spec().category, Category::Light);
    assert_eq!(key.spec().apply, Apply::Hot);
    assert_eq!(running.current(key).value, Value::Float(0.0));

    prefs.set(key, Value::Float(7.5)).unwrap();
    assert!(running.apply_live(key, &prefs));
    assert_eq!(running.current(key).value, Value::Float(7.5));
    let yaml = serde_yaml_ng::to_string(&prefs).unwrap();
    let reloaded = serde_yaml_ng::from_str(&yaml).unwrap();
    assert_eq!(state(&reloaded, &[]).current(key).value, Value::Float(7.5));
    let locked = state(&reloaded, &[(env, "4.25")]);
    assert_eq!(locked.current(key).source, Source::Environment);
    assert!(!locked.apply_live(key, &prefs));
    assert_eq!(locked.current(key).value, Value::Float(4.25));
    assert!(state(&reloaded, &[(env, "NaN")]).invalid_environment(key));

    assert!(prefs.set(key, Value::Float(f32::INFINITY)).is_err());
    prefs.set(key, Value::Float(30000.0)).unwrap();
    assert_eq!(prefs.get(key), Some(Value::Float(10000.0)));
    prefs.set(key, Value::Float(-1.0)).unwrap();
    assert!(prefs.get(key).is_none());
    assert!(running.apply_live(key, &prefs));
    assert_eq!(running.current(key).value, Value::Float(0.0));
}
