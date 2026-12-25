//! PackBits: a count, then so many bytes as they are, or a single one to repeat.

/// Returns whether it made up exactly one row.
pub fn unpack(packed: &[u8], row: &mut [u8]) -> bool {
    let (mut from, mut to) = (packed, row);
    while !to.is_empty() {
        let Some((&count, rest)) = from.split_first() else {
            return false;
        };
        from = rest;
        let count = count as usize;
        match count {
            0..=127 => {
                let Some((plain, rest)) = from.split_at_checked(count + 1) else {
                    return false;
                };
                let Some((target, later)) = to.split_at_mut_checked(count + 1) else {
                    return false;
                };
                target.copy_from_slice(plain);
                (from, to) = (rest, later);
            }
            // Means nothing.
            128 => {}
            _ => {
                let Some((&value, rest)) = from.split_first() else {
                    return false;
                };
                let Some((target, later)) = to.split_at_mut_checked(257 - count) else {
                    return false;
                };
                target.fill(value);
                (from, to) = (rest, later);
            }
        }
    }
    true
}

/// What is packed in several pieces can be put together again without unpacking it.
pub fn pack(row: &[u8], out: &mut Vec<u8>) {
    let same = |at: usize| {
        let first = row[at];
        row[at..]
            .iter()
            .take(128)
            .take_while(|&&v| v == first)
            .count()
    };
    let mut at = 0;
    while at < row.len() {
        let run = same(at);
        if run >= 3 || run == row.len() - at && run > 1 {
            out.extend([(257 - run) as u8, row[at]]);
            at += run;
            continue;
        }
        let start = at;
        while at < row.len() && at - start < 128 && (at == start || same(at) < 3) {
            at += 1;
        }
        out.push((at - start - 1) as u8);
        out.extend_from_slice(&row[start..at]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there_and_back(row: &[u8]) -> usize {
        let mut packed = Vec::new();
        pack(row, &mut packed);
        let mut back = vec![9; row.len()];
        assert!(unpack(&packed, &mut back) && back == row, "{row:?}");
        packed.len()
    }

    #[test]
    fn rows_survive() {
        assert_eq!(there_and_back(&[]), 0);
        assert_eq!(there_and_back(&[7; 256]), 4);
        for length in [1, 2, 3, 127, 128, 129, 130, 255, 256, 700] {
            there_and_back(&vec![3; length]);
            let mut seed = length as u32;
            let mut random = |most| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) % most
            };
            for most in [2, 3, 256] {
                let row: Vec<u8> = (0..length).map(|_| random(most) as u8).collect();
                assert!(there_and_back(&row) <= length + length.div_ceil(128));
            }
        }
    }

    #[test]
    fn rows_that_are_too_short_or_too_long_are_noticed() {
        let mut row = [0; 4];
        assert!(unpack(&[3, 1, 2, 3, 4], &mut row));
        assert!(unpack(&[128, 253, 6], &mut row) && row == [6; 4]);
        for bad in [
            &[][..],
            &[3, 1, 2],
            &[2, 1, 2, 3],
            &[253],
            &[250, 1],
            &[4, 1, 2, 3, 4, 5],
        ] {
            assert!(!unpack(bad, &mut row), "{bad:?}");
        }
    }
}
