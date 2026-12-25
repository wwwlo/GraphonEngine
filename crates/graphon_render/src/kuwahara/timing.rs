use super::*;

/// Real pass boundaries, not CPU submit timestamps. Measures both the compute filter
/// and the format-independent resolve, including the dependency between them.
#[test]
#[ignore = "requires physical Vulkan GPU with timestamp queries"]
fn kuwahara_qhd_gpu() {
    let (d, q) = adapter(true);
    let (w, h) = (2560u32, 1440u32);
    const N: u32 = 48;
    for f in [TextureFormat::Bgra8Unorm, TextureFormat::Rgb10a2Unorm] {
        let src = texture(&d, w, h, f);
        let sv = src.create_view(&Default::default());
        let dst = texture(&d, w, h, f);
        let dv = dst.create_view(&Default::default());
        // A nonuniform, defined image rather than relying on implicit zero initialization.
        let row: Vec<_> = (0..w)
            .flat_map(|x| {
                let v = (x * 37) % quant(f)[0];
                pack([v, v / 3, v / 7, quant(f)[3]], f)
            })
            .collect();
        q.write_texture(
            src.as_image_copy(),
            &row.repeat(h as usize),
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: None,
            },
            src.size(),
        );
        let mut gpu = KuwaharaGpu::for_views(&d, [&sv, &sv], f, (w, h));
        let query = d.create_query_set(&QuerySetDescriptor {
            label: None,
            ty: QueryType::Timestamp,
            count: N * 4,
        });
        let size = N as u64 * 32;
        let resolve = d.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage: BufferUsages::COPY_SRC | BufferUsages::QUERY_RESOLVE,
            mapped_at_creation: false,
        });
        let out = transfer_buffer(&d, size);
        for radius in [1, 4, 8] {
            gpu.prepare(
                &q,
                KuwaharaSettings {
                    enabled: true,
                    radius,
                    strength: 1.,
                },
            );
            let mut e = d.create_command_encoder(&Default::default());
            for i in 0..N {
                gpu.draw(
                    &mut e,
                    0,
                    &dv,
                    Some(ComputePassTimestampWrites {
                        query_set: &query,
                        beginning_of_pass_write_index: Some(i * 4),
                        end_of_pass_write_index: Some(i * 4 + 1),
                    }),
                    Some(RenderPassTimestampWrites {
                        query_set: &query,
                        beginning_of_pass_write_index: Some(i * 4 + 2),
                        end_of_pass_write_index: Some(i * 4 + 3),
                    }),
                );
            }
            e.resolve_query_set(&query, 0..4 * N, &resolve, 0);
            e.copy_buffer_to_buffer(&resolve, 0, &out, 0, size);
            q.submit([e.finish()]);
            let data = read(&d, &out);
            let mut times = [Vec::new(), Vec::new(), Vec::new()];
            for ts in data.chunks_exact(32).skip(8) {
                let s: Vec<_> = ts
                    .chunks_exact(8)
                    .map(|p| u64::from_le_bytes(p.try_into().unwrap()))
                    .collect();
                for (i, (a, b)) in [(0, 1), (2, 3), (0, 3)].into_iter().enumerate() {
                    assert!(s[b] > s[a]);
                    times[i].push((s[b] - s[a]) as f64 * q.get_timestamp_period() as f64 * 1e-6);
                }
            }
            for v in &mut times {
                v.sort_by(f64::total_cmp);
            }
            eprintln!(
                "Kuwahara 2560x1440 {f:?} r={radius} n=40 (+8 warm) filter={:.4} resolve={:.4} total p50={:.4} p95={:.4} p99={:.4} ms",
                times[0][19], times[1][19], times[2][19], times[2][37], times[2][39]
            );
        }
    }
}
