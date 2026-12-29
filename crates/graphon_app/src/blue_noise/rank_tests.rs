//! Independent, exhaustive selection oracle: deliberately no priority queue or spatial table.
use super::super::Algorithm;
use super::*;
use std::cell::RefCell;

fn oracle(p: &Parameters, seed: u64) -> Vec<u16> {
    let n = p.size as usize;
    let count = n * n;
    let (radius, weights) = gaussian_kernel(p);
    let jitter = initial_jitter(count, seed);
    let mut density = vec![0.0; count];
    let mut alive = vec![true; count];
    let mut ranks = vec![0; count];
    for step in 0..count {
        let i = (0..count)
            .filter(|&i| alive[i])
            .min_by_key(|&i| (energy_score(density[i], jitter[i]), i))
            .unwrap();
        alive[i] = false;
        ranks[i] = ((step as u64 * 65535) / (count as u64 - 1)) as u16;
        let width = (2 * radius + 1) as usize;
        for (k, &weight) in weights.iter().enumerate() {
            let x = (i % n + k % width) as i32 - radius;
            let y = (i / n + k / width) as i32 - radius;
            if !p.tileable && !(0..n as i32).contains(&x) {
                continue;
            }
            if !p.tileable && !(0..n as i32).contains(&y) {
                continue;
            }
            let target = y.rem_euclid(n as i32) as usize * n + x.rem_euclid(n as i32) as usize;
            if alive[target] {
                density[target] += weight;
            }
        }
    }
    ranks
}

#[test]
fn matches_exhaustive_rank_oracle_for_recipes_modes_and_duplicate_taps() {
    for version in [1, 2] {
        for size in [16, 32] {
            for tileable in [false, true] {
                for (i, algorithm) in [
                    Algorithm::Classic,
                    Algorithm::Optimized,
                    Algorithm::Perceptual,
                    Algorithm::Multiscale,
                    Algorithm::Spatiotemporal,
                    Algorithm::Anisotropic,
                ]
                .into_iter()
                .enumerate()
                {
                    let p = Parameters {
                        generation_version: version,
                        size,
                        tileable,
                        algorithm,
                        spectrum: super::super::Spectrum {
                            // Radius 8 on size 16 wraps two taps onto the same cell.
                            low_frequency_suppression: 1.5,
                            peak_frequency: 0.02,
                            anisotropy_direction: 72.0,
                            ..Default::default()
                        },
                        ..Parameters::default()
                    };
                    let seed = [0, u64::MAX, 993071][i % 3];
                    let ranks = progressive_rank(&p, seed, &|_| {}, &|| false).unwrap();
                    assert_eq!(
                        ranks,
                        oracle(&p, seed),
                        "{algorithm:?} v{version} {size} {tileable}"
                    );
                    let mut histogram = ranks;
                    histogram.sort_unstable();
                    for (step, rank) in histogram.iter().enumerate() {
                        assert_eq!(
                            *rank as u64,
                            step as u64 * 65535 / (histogram.len() as u64 - 1)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn rank_cancellation_preserves_progress_cadence() {
    let p = Parameters {
        size: 32,
        ..Parameters::default()
    };
    let stages = RefCell::new(Vec::new());
    let result = progressive_rank(&p, 111, &|s| stages.borrow_mut().push(s), &|| {
        stages.borrow().len() == 3
    });
    assert_eq!(result.unwrap_err(), "Generation cancelled");
    assert_eq!(*stages.borrow(), [0., 0.125, 0.25]);
}

#[test]
fn rank_minimum_tree_has_fixed_memory_and_tie_order() {
    for n in [16, 64, 512] {
        let count = n * n;
        let mut tree = MinTree::new(count, |_| 0);
        // Same allocated key table before/after any number of changes.
        assert_eq!(tree.nodes.len() * std::mem::size_of::<u64>(), count * 16);
        let base = tree.nodes.as_ptr();
        for index in (0..count).step_by(2) {
            tree.set(index, packed_key(3, index));
            tree.set(index, packed_key(3, index));
        }
        for index in (1..count).step_by(2).chain((0..count).step_by(2)) {
            assert_eq!(tree.pop_min(), Some(index));
        }
        assert_eq!(tree.pop_min(), None);
        assert_eq!(tree.nodes.as_ptr(), base);
    }
}

/// Golden FNV-1a hashes of little-endian u16 ranks from the unmodified
/// a3200159 Windows/MSVC x86_64 heap implementation. The independent
/// exhaustive oracle above also runs on other platforms (libm may differ).
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn frozen_rank_recipes_match_at_every_supported_size() {
    for (size, version, algorithm, seed, tileable, expected) in [
        (16, 1, Algorithm::Anisotropic, 0, false, 0xd950b0201c4369ed),
        (
            32,
            2,
            Algorithm::Optimized,
            u64::MAX,
            true,
            0x7977366f15e1c0ed,
        ),
        (
            64,
            1,
            Algorithm::Spatiotemporal,
            12345,
            true,
            0xe8678ee30e177e9d,
        ),
        (
            128,
            2,
            Algorithm::Perceptual,
            666,
            false,
            0x77ceb1c92ac24559,
        ),
        (
            256,
            1,
            Algorithm::Classic,
            442717911876,
            true,
            0xf10be6ba05e35bf9,
        ),
        (512, 2, Algorithm::Multiscale, 88, true, 0x03f4a2d46336f721),
    ] {
        let p = Parameters {
            size,
            generation_version: version,
            algorithm,
            tileable,
            spectrum: super::super::Spectrum {
                anisotropy_direction: 37.0,
                anisotropy_strength: 0.25,
                ..Default::default()
            },
            ..Parameters::default()
        };
        let ranks = progressive_rank(&p, seed, &|_| {}, &|| false).unwrap();
        let fingerprint = ranks
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .fold(0xcbf29ce484222325u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
            });
        assert_eq!(
            fingerprint, expected,
            "{algorithm:?} v{version} {size} seed={seed}"
        );
    }
}
