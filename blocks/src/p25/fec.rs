//! P25 Phase 1 data-block coding (TIA-102.BAAA): the 98-dibit block
//! interleave, the ½-rate trellis code and the CRC-CCITT that closes a
//! TSBK. Conventions were settled against a real control channel — see
//! `docs/plans/trunking.md`.

/// Block interleave: received dibit `i` belongs at decoded position
/// `INTERLEAVE[i]`.
const INTERLEAVE: [usize; 98] = [
    0, 1, 8, 9, 16, 17, 24, 25, 32, 33, 40, 41, 48, 49, 56, 57, 64, 65, 72, 73, 80, 81, 88, 89, 96,
    97, 2, 3, 10, 11, 18, 19, 26, 27, 34, 35, 42, 43, 50, 51, 58, 59, 66, 67, 74, 75, 82, 83, 90,
    91, 4, 5, 12, 13, 20, 21, 28, 29, 36, 37, 44, 45, 52, 53, 60, 61, 68, 69, 76, 77, 84, 85, 92,
    93, 6, 7, 14, 15, 22, 23, 30, 31, 38, 39, 46, 47, 54, 55, 62, 63, 70, 71, 78, 79, 86, 87, 94,
    95,
];

/// ½-rate trellis: the 4-bit word (two transmitted dibits) sent for
/// `input` dibit in `state` (the previous input). Each of the 16 words
/// appears exactly once.
const NEXT_WORDS: [[u8; 4]; 4] = [
    [0x2, 0xC, 0x1, 0xF],
    [0xE, 0x0, 0xD, 0x3],
    [0x9, 0x7, 0xA, 0x4],
    [0x5, 0xB, 0x6, 0x8],
];

/// Undo the block interleave.
#[must_use]
pub fn deinterleave(rx: &[u8; 98]) -> [u8; 98] {
    let mut out = [0_u8; 98];
    for (i, &d) in rx.iter().enumerate() {
        out[INTERLEAVE[i]] = d;
    }
    out
}

/// Viterbi-decode 49 trellis words (98 dibits, deinterleaved) to the 48
/// data dibits (the 49th input is the encoder flush). Returns the dibits
/// and the path's Hamming cost (bit errors corrected).
#[must_use]
pub fn trellis_decode(dibits: &[u8; 98]) -> ([u8; 48], u32) {
    const INF: u32 = u32::MAX / 2;
    let mut cost = [0, INF, INF, INF];
    // Survivor inputs per step and state, for the traceback.
    let mut from = [[0_u8; 4]; 49];
    for step in 0..49 {
        let word = (dibits[2 * step] << 2) | dibits[2 * step + 1];
        let mut next = [INF; 4];
        for (s, &c) in cost.iter().enumerate() {
            if c >= INF {
                continue;
            }
            for (input, n) in next.iter_mut().enumerate() {
                let d = c + (NEXT_WORDS[s][input] ^ word).count_ones();
                if d < *n {
                    *n = d;
                    #[allow(clippy::cast_possible_truncation)]
                    {
                        from[step][input] = s as u8;
                    }
                }
            }
        }
        cost = next;
    }
    let (mut state, &best) = cost
        .iter()
        .enumerate()
        .min_by_key(|(_, c)| **c)
        .unwrap_or((0, &0));
    // Traceback: the state after a step is that step's input.
    let mut inputs = [0_u8; 49];
    for step in (0..49).rev() {
        #[allow(clippy::cast_possible_truncation)]
        {
            inputs[step] = state as u8;
        }
        state = usize::from(from[step][state]);
    }
    let mut out = [0_u8; 48];
    out.copy_from_slice(&inputs[..48]);
    (out, best)
}

/// CRC-CCITT (x¹⁶+x¹²+x⁵+1, init 0) over `bits`, inverted — the TSBK
/// check word.
#[must_use]
pub fn crc16_ccitt_inv(bits: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in bits {
        let fb = ((crc >> 15) as u8 & 1) ^ (b & 1);
        crc <<= 1;
        if fb != 0 {
            crc ^= 0x1021;
        }
    }
    !crc
}

/// `n` bits (MSB first) from `bits[at..]` as an integer.
#[must_use]
pub fn field(bits: &[u8], at: usize, n: usize) -> u64 {
    bits[at..at + n]
        .iter()
        .fold(0, |v, &b| (v << 1) | u64::from(b & 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encode 48 dibits the way a transmitter does (trellis + flush,
    /// then interleave) — the inverse of the receive path.
    fn encode(data: &[u8; 48]) -> [u8; 98] {
        let mut coded = [0_u8; 98];
        let mut state = 0usize;
        for step in 0..49 {
            let input = if step < 48 {
                usize::from(data[step])
            } else {
                0
            };
            let w = NEXT_WORDS[state][input];
            coded[2 * step] = w >> 2;
            coded[2 * step + 1] = w & 3;
            state = input;
        }
        let mut rx = [0_u8; 98];
        for i in 0..98 {
            rx[i] = coded[INTERLEAVE[i]];
        }
        rx
    }

    #[test]
    fn interleave_is_a_permutation() {
        let mut seen = [false; 98];
        for &p in &INTERLEAVE {
            assert!(!seen[p]);
            seen[p] = true;
        }
    }

    #[test]
    fn trellis_round_trips_and_corrects_errors() {
        let mut data = [0_u8; 48];
        for (i, d) in data.iter_mut().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            {
                *d = ((i * 7 + 3) % 4) as u8;
            }
        }
        let mut rx = encode(&data);
        let (out, cost) = trellis_decode(&deinterleave(&rx));
        assert_eq!(out, data);
        assert_eq!(cost, 0);
        // Three scattered dibit errors are corrected.
        rx[5] ^= 1;
        rx[40] ^= 2;
        rx[90] ^= 3;
        let (out, cost) = trellis_decode(&deinterleave(&rx));
        assert_eq!(out, data);
        assert!(cost > 0);
    }

    #[test]
    fn crc_detects_a_flipped_bit() {
        let mut bits = vec![0_u8; 96];
        for (i, b) in bits.iter_mut().enumerate().take(80) {
            #[allow(clippy::cast_possible_truncation)]
            {
                *b = ((i * 5) % 3 == 0) as u8;
            }
        }
        let crc = crc16_ccitt_inv(&bits[..80]);
        for k in 0..16 {
            bits[80 + k] = ((crc >> (15 - k)) & 1) as u8;
        }
        assert_eq!(crc16_ccitt_inv(&bits[..80]), field(&bits, 80, 16) as u16);
        bits[17] ^= 1;
        assert_ne!(crc16_ccitt_inv(&bits[..80]), field(&bits, 80, 16) as u16);
    }
}
