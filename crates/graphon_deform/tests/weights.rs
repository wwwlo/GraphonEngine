use graphon_deform::solver::weights::*;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn manifest() -> Vec<u8> {
    std::fs::read(root().join(V3_MANIFEST)).unwrap()
}

#[test]
fn original_models_and_conversion() {
    let a = ModelWeights::load(&root(), WeightPrecision::Fp16).unwrap();
    let b = ModelWeights::load(&root(), WeightPrecision::Fp32).unwrap();
    assert_eq!(a.manifest().total_elements, 13384);
    assert_eq!(a.manifest().tensors.len(), 28);
    assert_eq!(a.bytes().len(), 26768);
    assert_eq!(b.bytes().len(), 53536);
    let compact = convert_weights(b.bytes(), WeightPrecision::Fp32, WeightPrecision::Fp16).unwrap();
    assert_eq!(compact, a.bytes());
    let expanded =
        convert_weights(a.bytes(), WeightPrecision::Fp16, WeightPrecision::Fp32).unwrap();
    assert_eq!(
        convert_weights(&expanded, WeightPrecision::Fp32, WeightPrecision::Fp16).unwrap(),
        a.bytes()
    );
    assert_eq!(WeightPrecision::for_device(false), WeightPrecision::Fp32);
    assert_eq!(WeightPrecision::for_device(true), WeightPrecision::Fp16);
}

#[test]
fn rejects_invalid_models() {
    let manifest = manifest();
    let mut bytes = std::fs::read(root().join(V3_FP16)).unwrap();
    bytes[0] ^= 1;
    assert!(matches!(
        ModelWeights::from_bytes(&manifest, bytes.clone(), WeightPrecision::Fp16),
        Err(WeightError::Checksum)
    ));
    bytes.pop();
    assert!(matches!(
        ModelWeights::from_bytes(&manifest, bytes, WeightPrecision::Fp16),
        Err(WeightError::Size { .. })
    ));
    let mut m: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    m["tensors"]["w1"]["offset"] = 1.into();
    assert!(WeightManifest::parse(&serde_json::to_vec(&m).unwrap()).is_err());
    m = serde_json::from_slice(&manifest).unwrap();
    m["format"] = "v4".into();
    assert!(WeightManifest::parse(&serde_json::to_vec(&m).unwrap()).is_err());
    let mut b = vec![0; V3_FP32_BYTES];
    b[..4].copy_from_slice(&f32::INFINITY.to_le_bytes());
    assert!(convert_weights(&b, WeightPrecision::Fp32, WeightPrecision::Fp16).is_err());
    b[..4].copy_from_slice(&f32::MAX.to_le_bytes());
    assert!(convert_weights(&b, WeightPrecision::Fp32, WeightPrecision::Fp16).is_err());
}

#[test]
fn missing_file_fallback_but_not_corruption() {
    let temp = std::env::temp_dir().join(format!("graphon-weights-test-{}", std::process::id()));
    std::fs::create_dir_all(temp.join("vendor/tinynedo/weights")).unwrap();
    std::fs::copy(root().join(V3_MANIFEST), temp.join(V3_MANIFEST)).unwrap();
    std::fs::copy(root().join(V3_FP32), temp.join(V3_FP32)).unwrap();
    let a = ModelWeights::load(&temp, WeightPrecision::Fp16).unwrap();
    assert_eq!(a.source_precision(), WeightPrecision::Fp32);
    assert_eq!(a.bytes(), std::fs::read(root().join(V3_FP16)).unwrap());
    std::fs::write(temp.join(V3_FP16), [0u8; 16]).unwrap();
    assert!(matches!(
        ModelWeights::load(&temp, WeightPrecision::Fp16),
        Err(WeightError::Size { .. })
    ));
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
#[ignore = "requires GPU"]
fn shared_gpu_weights() {
    use graphon_deform::DeformableGpuState;
    use std::sync::Arc;
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let features = adapter.features() & wgpu::Features::SHADER_F16;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let a = gpu.shared_weights(&root()).unwrap();
    let b = gpu.shared_weights(&root()).unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    assert_eq!(a.buffer().size(), a.precision().byte_len() as u64);
    assert!(!a.buffer().usage().contains(wgpu::BufferUsages::COPY_DST));
    let full = gpu
        .shared_weights_for(&root(), WeightPrecision::Fp32)
        .unwrap();
    assert_eq!(full.buffer().size(), 53536);
    assert!(Arc::ptr_eq(
        &full,
        &gpu.shared_weights_for(&root(), WeightPrecision::Fp32)
            .unwrap()
    ));
    if features.contains(wgpu::Features::SHADER_F16) {
        assert_eq!(a.precision(), WeightPrecision::Fp16);
        assert!(!Arc::ptr_eq(&a, &full));
    } else {
        assert!(Arc::ptr_eq(&a, &full));
    }
    println!(
        "adapter: {:?}; selected {:?}",
        adapter.get_info(),
        a.precision()
    );
}
