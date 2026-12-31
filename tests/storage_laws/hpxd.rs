//! Pixel-space reference independent of the encoder's floating point interpolation.
use super::config;
use cosmotiler::raster::hpxd::{Options, Version, encode, predict};
use proptest::prelude::*;

const W: usize = 16;
const N: usize = W * W;

fn field() -> impl Strategy<Value = Vec<f32>> {
    // Vary the period to include plateaus, sharp transitions and runs of missing samples.
    (prop::collection::vec(-80000i32..80000, 1..=N), 0..=8usize)
        .prop_map(|(values, missing)| values.iter().cycle().take(N).map(|&v| if (v as usize & 7) < missing { f32::NAN } else { v as f32 / 8.0 }).collect())
}

// Interleave the coordinates of a descendant, low bits first.
fn descendant(x: usize, y: usize) -> u32 {
    (0..4).map(|b| (((x >> b) & 1) << (2 * b)) | (((y >> b) & 1) << (2 * b + 1))).sum::<usize>() as u32
}

// Positions are in half-child-pixel units. Clamp each neighbour independently at the edge.
fn taps(i: usize, scale: usize) -> [(usize, i64); 2] {
    let pos = (2 * i + 1).saturating_sub(scale);
    let d = 2 * scale;
    let left = pos / d;
    [(left, (d - pos % d) as i64), ((left + 1).min(W - 1), (pos % d) as i64)]
}

fn weighted(parent: &[f32], x: usize, y: usize, scale: usize, unit: f32) -> f32 {
    let mut sum = 0i64;
    let mut weight = 0;
    for (row, wy) in taps(y, scale) {
        for (col, wx) in taps(x, scale) {
            let h = parent[row * W + col];
            if h.is_finite() {
                sum += (h / unit) as i64 * wx * wy;
                weight += wx * wy;
            }
        }
    }
    if weight == 0 { f32::NAN } else { (2 * sum + weight).div_euclid(2 * weight) as f32 * unit }
}

proptest! {
    #![proptest_config(config(1024))]
    #[test]
    fn predictions_match_integer_weights(
        field in field(), gap in 1u8..=4, x in 0usize..16, y in 0usize..16, exp in -4i32..=6
    ) {
        let unit = 2f32.powi(exp);
        let scale = 1 << gap;
        let (x, y) = (x % scale, y % scale);
        let parent: Vec<_> = field.iter().map(|h| h.round() * unit).collect();
        let got = predict(&parent, descendant(x, y), gap, W as u32, f64::from(unit));
        prop_assert_eq!(got.len(), N);
        for (i, h) in got.into_iter().enumerate() {
            let want = weighted(&parent, x * W + i % W, y * W + i / W, scale, unit);
            prop_assert!(h == want || (h.is_nan() && want.is_nan()), "pixel {}: {} vs {}", i, h, want);
        }
    }

    #[test]
    fn heights_respect_the_mask_and_error_budget(
        heights in field(), parent in field(), exp in -4i8..=6, gap in 1u8..=4,
        tolerance in prop_oneof![Just(0u8), any::<u8>()], sub in any::<u8>(), use_parent in any::<bool>()
    ) {
        let unit = 2f64.powi(exp.into());
        let predicted = use_parent.then(|| predict(&parent, u32::from(sub) % (1 << (2 * gap)), gap, W as u32, unit));
        for version in Version::ALL {
            let options = Options {
                version,
                exponent: exp,
                tolerance,
                gap,
            };
            options.check(W as u32).unwrap();
            let encoded = encode(&heights, predicted.as_deref(), W as u32, &options).unwrap();
            prop_assert_eq!(encoded.is_none(), heights.iter().all(|h| h.is_nan()));
            let Some((bytes, decoded)) = encoded else { continue };
            let masked = heights.iter().any(|h| h.is_nan());
            let tag = if version == Version::V3 { 3 } else { 4 };
            prop_assert_eq!(
                &bytes[..9],
                &[b'H', b'D', tag, masked as u8, tolerance, W as u8, 0, exp as u8, gap]
            );
            prop_assert_eq!(decoded.len(), N);
            for (i, &h) in heights.iter().enumerate() {
                if masked {
                    prop_assert_eq!((bytes[9 + i / 8] >> (i % 8)) & 1, u8::from(h.is_finite()));
                }
                let got = f64::from(decoded[i]);
                prop_assert_eq!(got.is_nan(), h.is_nan());
                if h.is_finite() {
                    prop_assert_eq!((got / unit).fract(), 0.0);
                    prop_assert!((got - f64::from(h)).abs() <= (f64::from(tolerance) + 0.5) * unit);
                    if tolerance == 0 {
                        prop_assert_eq!(got, (f64::from(h) / unit + 0.5).floor() * unit);
                    }
                }
            }
        }
    }
}

// At exactly 2^23 steps the sample is still legal. Probe the next larger
// magnitude in both directions and vary the unit independently.
#[test]
fn last_representable_step_is_inclusive() {
    for version in Version::ALL {
        for exponent in -4..=6 {
            let o = Options { version, exponent, ..Options::default() };
            let limit = 2f32.powi(23 + i32::from(exponent));
            for sign in [-1.0, 1.0] {
                let mut heights = [f32::NAN; N];
                heights[N - 1] = sign * limit;
                let (_, decoded) = encode(&heights, None, W as u32, &o).unwrap().unwrap();
                assert_eq!(decoded[N - 1], heights[N - 1]);
                for magnitude in [limit.next_up(), f32::INFINITY] {
                    heights[N - 1] = sign * magnitude;
                    assert!(encode(&heights, None, W as u32, &o).is_err());
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(config(512))]
    #[test]
    fn legal_options_are_exactly_the_supported_combinations(
        exponent in -6i8..=8, gap in 0u8..=6, power in 0..=16u32, offset in 0..=1u32
    ) {
        let width = (1 << power) + offset;
        let o = Options {
            exponent,
            gap,
            ..Options::default()
        };
        let supported = (4..=15).any(|p| width == 1 << p) && (-4..=6).contains(&exponent) && (1..=4).contains(&gap);
        prop_assert_eq!(o.check(width).is_ok(), supported);
    }

    #[test]
    fn encoding_decoded_heights_is_byte_stable(
        heights in field(), parent in field(), exponent in -4i8..=6, gap in 1u8..=4,
        tolerance in any::<u8>(), sub in any::<u8>()
    ) {
        for version in Version::ALL {
            let o = Options {
                version,
                exponent,
                gap,
                tolerance,
            };
            let Some((_, ancestor)) = encode(&parent, None, W as u32, &o).unwrap() else {
                continue;
            };
            let prediction = predict(&ancestor, u32::from(sub) % (1 << (2 * gap)), gap, W as u32, o.step_m());
            let write = |h: &[f32]| encode(h, Some(&prediction), W as u32, &o).unwrap();
            if let Some((payload, decoded)) = write(&heights) {
                prop_assert_eq!(write(&decoded).unwrap().0, payload);
            }
        }
    }
}

// At gap 4 the first nonzero contribution in either direction is 1/32.
// A single diagonal neighbour of weight 1/1024 must suffice, while zero cannot.
#[test]
fn a_single_corner_of_minimum_weight_supplies_the_height() {
    let mut parent = [f32::NAN; N];
    parent[W + 1] = -17.0;
    let child = predict(&parent, 0, 4, W as u32, 1.0);
    assert!(child[7 * W + 8].is_nan());
    assert!(child[8 * W + 7].is_nan());
    assert_eq!(child[8 * W + 8], -17.0);
}
