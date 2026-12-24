/// What a random number is for, so that for example size and angle do not go together.
#[derive(Clone, Copy)]
pub enum Channel {
    Size,
    Flow,
    Angle,
    ScatterX,
    ScatterY,
    FlipX,
    FlipY,
    Count,
    Hue,
    Saturation,
    Value,
}

/// 0..1, and always the same for the same arguments. That way the provisional end of a stroke
/// looks just like it will once it is final.
pub fn random(seed: u64, step: u32, copy: u32, channel: Channel) -> f32 {
    let place = (step as u64) << 16 | (copy as u64) << 8 | channel as u64;
    // SplitMix64
    let mut z =
        (seed ^ place.wrapping_mul(0xD6E8_FEB8_6659_FD93)).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 40) as f32 / (1u32 << 24) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_spread_evenly_and_do_not_repeat() {
        for channel in [Channel::Size, Channel::ScatterY] {
            let values: Vec<f32> = (0..4000).map(|i| random(7, i, 0, channel)).collect();
            for tenth in 0..10 {
                let from = tenth as f32 / 10.0;
                let count = values.iter().filter(|v| (from..from + 0.1).contains(*v));
                assert!((300..500).contains(&count.count()));
            }
        }
        assert_ne!(
            random(1, 5, 0, Channel::Size),
            random(1, 5, 0, Channel::Flow)
        );
        assert_ne!(
            random(1, 5, 0, Channel::Size),
            random(1, 5, 1, Channel::Size)
        );
        assert_ne!(
            random(1, 5, 0, Channel::Size),
            random(2, 5, 0, Channel::Size)
        );
    }
}
