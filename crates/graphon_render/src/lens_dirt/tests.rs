use super::*;
#[path = "fixture.rs"]
mod fixture;
use fixture::Fixture;

#[test]
fn dirt_mask_contract() {
    assert!(!LensDirtSettings::default().active());
    for strength in [f32::NAN, 0., -1., f32::INFINITY] {
        assert!(!LensDirtSettings {
            enabled: true,
            intensity: strength
        }
        .active());
    }
    for (w, h, p) in [
        (0, 1, vec![]),
        (1, 0, vec![]),
        (3, 2, vec![0; 4]),
        (4097, 1, vec![0; 4097]),
    ] {
        assert!(LensDirtMask::from_luma8(w, h, p).is_err());
    }
    let a = LensDirtMask::from_luma8(2, 1, vec![0, 255]).unwrap();
    let b = LensDirtMask::from_luma8(1, 2, vec![0, 255]).unwrap();
    let c = LensDirtMask::from_luma8(2, 1, vec![255, 0]).unwrap();
    assert_ne!(a.key(), b.key());
    assert_ne!(a.key(), c.key());
    assert_eq!(a.luma8(), &[0, 255]);
    let mask = LensDirtMask::builtin();
    assert!(Arc::ptr_eq(&mask, &LensDirtMask::builtin()));
    assert_eq!(mask.dimensions(), (256, 256));
    assert!(mask.luma8().iter().any(|v| *v > 100) && mask.luma8().contains(&0));
}
fn render(g: &Fixture, dirt: Option<&LensDirtGpu>) -> Vec<[f32; 4]> {
    let v = g.dst.create_view(&Default::default());
    let mut enc = g.d.create_command_encoder(&Default::default());
    if let Some(d) = dirt {
        d.draw(&mut enc, &g.g0, &g.g1, &v, None);
    } else {
        g.stock_draw(&mut enc, &v, None);
    }
    g.q.submit([enc.finish()]);
    g.read()
}

#[test]
#[ignore = "requires hardware Vulkan readback"]
fn dirt_dark_bright_mask_reload_and_resize_gpu() {
    let mut compared = 0usize;
    for (w, h) in [(17, 11), (31, 19), (1, 1)] {
        let g = Fixture::new(w, h, TextureFormat::Rgba16Float, false);
        let mut pixels = vec![0; (w * h) as usize];
        for (i, p) in pixels.iter_mut().enumerate() {
            if i as u32 % w >= w / 2 {
                *p = 255;
            }
        }
        let m = LensDirtMask::from_luma8(w, h, pixels.clone()).unwrap();
        let mut d = LensDirtGpu::for_pipeline(&g.d, &g.q, &g.stock, g.dst.format(), &m, 2.);
        g.fill(&g.low, [0.; 4]);
        g.fill(&g.same, [0.; 4]);
        let clean_dark = render(&g, None);
        assert!(clean_dark.iter().all(|p| *p == [0., 0., 0., 1.]));
        assert_eq!(
            render(&g, Some(&d)),
            clean_dark,
            "dark optical layer must stay black"
        );
        g.fill(&g.low, [1., 0.5, 0.25, 1.]);
        g.fill(&g.same, [0.5, 0.25, 0.125, 1.]);
        let clean = render(&g, None);
        assert!(clean.iter().all(|p| *p == [1.5, 0.75, 0.375, 1.]));
        let lit = render(&g, Some(&d));
        for (i, p) in lit.iter().enumerate() {
            let want = if pixels[i] == 0 {
                clean[i]
            } else {
                [4.5, 2.25, 1.125, 1.]
            };
            assert_eq!(*p, want);
        }
        for p in &mut pixels {
            *p = 255 - *p;
        }
        let swapped = LensDirtMask::from_luma8(w, h, pixels.clone()).unwrap();
        d.update(&g.d, &g.q, &swapped, 2.);
        let hot = render(&g, Some(&d));
        for (i, p) in hot.iter().enumerate() {
            assert_ne!(p, &lit[i]);
            assert_eq!(
                *p,
                if pixels[i] == 0 {
                    clean[i]
                } else {
                    [4.5, 2.25, 1.125, 1.]
                }
            );
        }
        d.update(&g.d, &g.q, &swapped, 0.);
        assert_eq!(render(&g, Some(&d)), clean);
        compared += clean.len() * 4;
    }
    println!("{compared} HDR pixel comparisons; dark, exact stock on clean mask, illuminated dirty mask, replacement, zero and odd/1x1 targets.");
}

#[test]
#[ignore = "requires hardware Vulkan renderable packed HDR"]
fn dirt_finite_and_aspect_correct_gpu() {
    let g = Fixture::new(32, 16, TextureFormat::Rg11b10Ufloat, false);
    g.fill(&g.low, [0.; 4]);
    g.fill(&g.same, [59904., 60000., 60000., 1.]);
    let white = LensDirtMask::from_luma8(1, 1, vec![255]).unwrap();
    let mut d = LensDirtGpu::for_pipeline(&g.d, &g.q, &g.stock, g.dst.format(), &white, 4.);
    let hot = render(&g, Some(&d));
    assert!(hot.iter().all(|p| *p == [65024., 65024., 64512., 1.]));
    g.fill(&g.same, [1.; 4]);
    let mut pixels = vec![0; 32 * 32];
    for y in 7..25 {
        for x in 7..25 {
            if (x as f32 - 15.5).hypot(y as f32 - 15.5) <= 6.0 {
                pixels[y * 32 + x] = 255;
            }
        }
    }
    let round = LensDirtMask::from_luma8(32, 32, pixels).unwrap();
    d.update(&g.d, &g.q, &round, 1.);
    let out = render(&g, Some(&d));
    let wx = (0..32).filter(|x| out[8 * 32 + x][0] > 1.5).count();
    let wy = (0..16).filter(|y| out[y * 32 + 16][0] > 1.5).count();
    assert_eq!(wx, 12);
    assert_eq!(wy, wx, "round mask spots cannot stretch on wide outputs");
    println!(
        "packed highlight finite on {} pixels; cover-cropped spot {wx}x{wy}",
        hot.len()
    );
}

#[test]
#[ignore = "requires hardware Vulkan GPU timestamps"]
fn dirt_fused_1440p_gpu() {
    // Primary resolution 2560x1440; the stock highest bloom level is half-resolution.
    let g = Fixture::new(1280, 720, TextureFormat::Rg11b10Ufloat, true);
    g.fill(&g.low, [1., 0.5, 0.25, 1.]);
    g.fill(&g.same, [0.5, 0.25, 0.125, 1.]);
    let d = LensDirtGpu::for_pipeline(
        &g.d,
        &g.q,
        &g.stock,
        g.dst.format(),
        &LensDirtMask::builtin(),
        1.,
    );
    let v = g.dst.create_view(&Default::default());
    let mut warm = g.d.create_command_encoder(&Default::default());
    for _ in 0..8 {
        g.stock_draw(&mut warm, &v, None);
        d.draw(&mut warm, &g.g0, &g.g1, &v, None);
    }
    g.q.submit([warm.finish()]);
    g.d.poll(PollType::wait_indefinitely()).unwrap();
    const N: u32 = 64;
    let qs = g.d.create_query_set(&QuerySetDescriptor {
        label: None,
        ty: QueryType::Timestamp,
        count: N * 4,
    });
    let size = u64::from(N) * 4 * 8;
    let resolve = g.buffer(size, BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
    let read = g.buffer(size, BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    let mut e = g.d.create_command_encoder(&Default::default());
    let stamp = |i| {
        Some(RenderPassTimestampWrites {
            query_set: &qs,
            beginning_of_pass_write_index: Some(i * 2),
            end_of_pass_write_index: Some(i * 2 + 1),
        })
    };
    for i in 0..N {
        if i % 2 == 0 {
            g.stock_draw(&mut e, &v, stamp(i * 2));
            d.draw(&mut e, &g.g0, &g.g1, &v, stamp(i * 2 + 1));
        } else {
            d.draw(&mut e, &g.g0, &g.g1, &v, stamp(i * 2 + 1));
            g.stock_draw(&mut e, &v, stamp(i * 2));
        }
    }
    e.resolve_query_set(&qs, 0..N * 4, &resolve, 0);
    e.copy_buffer_to_buffer(&resolve, 0, &read, 0, size);
    g.q.submit([e.finish()]);
    let ticks = g
        .bytes(&read)
        .chunks_exact(8)
        .map(|p| u64::from_le_bytes(p.try_into().unwrap()))
        .collect::<Vec<_>>();
    let ms = g.q.get_timestamp_period() as f64 / 1e6;
    for (tag, ofs) in [("stock", 0), ("stock + dirt", 2)] {
        let mut ts = ticks
            .chunks_exact(4)
            .map(|p| (p[ofs + 1] - p[ofs]) as f64 * ms)
            .collect::<Vec<_>>();
        ts.sort_by(f64::total_cmp);
        assert!(ts[0] > 0.);
        println!(
            "2560x1440 final bloom upsample {tag}: n=64 p50={:.6} p95={:.6} p99={:.6} ms",
            ts[31], ts[60], ts[63]
        );
    }
}

#[test]
#[ignore = "requires hardware Vulkan"]
fn local_profile_weighted_optical_masks_gpu() {
    let g = Fixture::new(17, 11, TextureFormat::Rgba16Float, false);
    g.fill(&g.low, [1., 0.5, 0.25, 1.]);
    g.fill(&g.same, [0.5, 0.25, 0.125, 1.]);
    let masks = [0u8, 85, 170, 255].map(|code| LensDirtMask::from_luma8(1, 1, vec![code]).unwrap());
    let mut gpu = LensDirtGpu::for_pipeline(&g.d, &g.q, &g.stock, g.dst.format(), &masks[0], 1.);
    for weights in [[0.25; 4], [0.5, 0., 0., 0.5], [0., 0., 0., 0.25]] {
        let active = Samples::from_pairs(masks.iter().zip(weights));
        gpu.update_mix(&g.d, &g.q, &active, 1.);
        let scatter = weights[1] / 3. + weights[2] * 2. / 3. + weights[3];
        for p in render(&g, Some(&gpu)) {
            for (c, light) in [1.5, 0.75, 0.375].into_iter().enumerate() {
                assert!((p[c] - light * (1. + scatter)).abs() < 0.003);
            }
        }
    }
}
