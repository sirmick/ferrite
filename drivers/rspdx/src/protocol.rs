//! Register-level model of the RSPdx: MSi2500 USB bridge + ADC, MSi001
//! tuner (reached over the bridge's SPI register 0x09) and the RSPdx front
//! end (an I2C GPIO expander at 0x40, two 8-bit ports).
//!
//! Everything here is pure computation, checked against values captured from
//! the official API (see `tests` and `docs/rspdx-protocol.md`).

use crate::tables;
pub use crate::tables::LnaStep;

/// MSi2500 reference / tuner comparison frequency.
pub const F_REF: f64 = 24e6;

// ---- USB vendor requests -------------------------------------------------

/// Value 1 = run a downloaded image; value 0 = drop to boot ROM (1df7:2500,
/// only a power cycle recovers). Only ever send 1, after a download.
pub const REQ_RESET: u8 = 0x40;
pub const REQ_WREG: u8 = 0x41;
pub const REQ_RREG: u8 = 0x42;
pub const REQ_START: u8 = 0x43;
pub const REQ_STOP: u8 = 0x45;
pub const REQ_DOWNLOAD: u8 = 0x44;
pub const REQ_EEPROM: u8 = 0x46;
pub const REQ_UNKNOWN_48: u8 = 0x48;
pub const REQ_GPIO: u8 = 0x49;

/// I2C address (8-bit form) of the front-end GPIO expander.
pub const GPIO_ADDR: u16 = 0x40;
/// Expander registers: direction A/B, output latch A/B (MCP23017 layout).
pub const GPIO_IODIR_A: u8 = 0x00;
pub const GPIO_IODIR_B: u8 = 0x01;
pub const GPIO_PORT_A: u8 = 0x12;
pub const GPIO_PORT_B: u8 = 0x13;

/// Split a 32-bit MSi2500 register write into (wValue, wIndex).
#[must_use]
pub fn wreg_setup(word: u32) -> (u16, u16) {
    ((word & 0xffff) as u16, (word >> 16) as u16)
}

/// An MSi2500 register write word: `reg` in bits 7:0, value above.
#[must_use]
pub fn reg_word(reg: u8, val: u32) -> u32 {
    (val << 8) | u32::from(reg)
}

/// An MSi001 SPI word (24 bits, register in bits 3:0), wrapped for reg 0x09.
#[must_use]
pub fn spi_word(tuner_word: u32) -> u32 {
    reg_word(0x09, tuner_word & 0x00ff_ffff)
}

// ---- Front end ------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Antenna {
    #[default]
    A,
    B,
    C,
}

impl Antenna {
    fn port_a_bits(self) -> u8 {
        match self {
            Antenna::A => 0b10 << 2,
            Antenna::B => 0b01 << 2,
            Antenna::C => 0b00,
        }
    }
}

/// Front-end switches that live on GPIO port A.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrontEnd {
    pub antenna: Antenna,
    pub fm_notch: bool,
    pub dab_notch: bool,
    pub bias_t: bool,
}

impl FrontEnd {
    /// Apply antenna / notch / bias-T on top of a ladder step's port-A byte
    /// (which was captured with antenna A and everything off). The switches
    /// are active-low.
    #[must_use]
    pub fn port_a(self, step_port_a: u8) -> u8 {
        let mut v = (step_port_a & !0x0c) | self.antenna.port_a_bits();
        if self.fm_notch {
            v &= !0x10;
        }
        if self.dab_notch {
            v &= !0x40;
        }
        if self.bias_t {
            v &= !0x02;
        }
        v
    }
}

// ---- Bands ----------------------------------------------------------------

/// MSi001 band modes (reg 0 bits 4..11 including up-converter/port bits).
const MODE_AM_UP: u32 = 0xe10; // AM mode, up-converter on, synth on, port 2
const MODE_VHF: u32 = 0x420;
const MODE_B3: u32 = 0x440;
const MODE_B45: u32 = 0x480;
const MODE_BL: u32 = 0x500;

/// How the tuner LO relates to the wanted frequency. The mixer variants carry
/// the up-converter harmonic (n x 24 MHz) the API picks in LO mode "auto".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoPlan {
    /// VCO = f * lo_div.
    Direct,
    /// HF: VCO = (f + n * 24 MHz) * 16 (the up-converter mixes the input up).
    UpConvert(u32),
    /// 250–420 MHz: VCO = (f - n * 24 MHz) * 16.
    DownConvert(u32),
}

/// The API's `loMode`: which up-converter LO (n x 24 MHz) the mixer path
/// uses. Forcing one applies to every mixer segment (HF and 250–420 MHz);
/// direct-conversion bands ignore it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LoMode {
    #[default]
    Auto,
    Mhz120,
    Mhz144,
    Mhz168,
}

impl LoMode {
    fn forced(self) -> Option<u32> {
        match self {
            LoMode::Auto => None,
            LoMode::Mhz120 => Some(5),
            LoMode::Mhz144 => Some(6),
            LoMode::Mhz168 => Some(7),
        }
    }
}

/// Up-converter harmonic for a segment, `None` for direct-conversion bands.
#[must_use]
pub fn harmonic(seg: &Segment, lo: LoMode) -> Option<u32> {
    match seg.plan {
        LoPlan::Direct => None,
        LoPlan::UpConvert(n) | LoPlan::DownConvert(n) => Some(lo.forced().unwrap_or(n)),
    }
}

/// One contiguous front-end segment: same tuner mode, preselector and LNA ladder.
#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub lo_hz: f64,
    pub hi_hz: f64,
    pub mode: u32,
    pub lo_div: u32,
    pub plan: LoPlan,
    /// Port-B bits 7:6 and 1:0 (preselector select).
    pub port_b_band: u8,
    pub ladder: &'static [LnaStep],
    /// Index into `SEGMENTS`, used to detect segment changes.
    pub id: u8,
}

macro_rules! seg {
    ($id:expr, $lo:expr, $hi:expr, $mode:expr, $div:expr, $plan:expr, $pb:expr, $lad:expr) => {
        Segment {
            lo_hz: $lo,
            hi_hz: $hi,
            mode: $mode,
            lo_div: $div,
            plan: $plan,
            port_b_band: $pb,
            ladder: &$lad,
            id: $id,
        }
    };
}

/// RSPdx band plan, as programmed by the official API with LO mode "auto".
pub const SEGMENTS: [Segment; 16] = [
    seg!(
        0,
        0.0,
        0.5e6,
        MODE_AM_UP,
        16,
        LoPlan::UpConvert(5),
        0x03,
        tables::LF_0_0M5
    ),
    seg!(
        1,
        0.5e6,
        2e6,
        MODE_AM_UP,
        16,
        LoPlan::UpConvert(5),
        0x01,
        tables::HF_0M5_2M
    ),
    seg!(
        2,
        2e6,
        12e6,
        MODE_AM_UP,
        16,
        LoPlan::UpConvert(5),
        0x00,
        tables::HF_2_12M
    ),
    seg!(
        3,
        12e6,
        30e6,
        MODE_AM_UP,
        16,
        LoPlan::UpConvert(5),
        0x02,
        tables::HF_12_30M
    ),
    seg!(
        4,
        30e6,
        50e6,
        MODE_AM_UP,
        16,
        LoPlan::UpConvert(5),
        0x01,
        tables::HF_30_50M
    ),
    seg!(
        5,
        50e6,
        60e6,
        MODE_AM_UP,
        16,
        LoPlan::UpConvert(5),
        0x01,
        tables::HF_50_60M
    ),
    seg!(
        6,
        60e6,
        120e6,
        MODE_VHF,
        32,
        LoPlan::Direct,
        0x83,
        tables::VHF_60_120M
    ),
    seg!(
        7,
        120e6,
        250e6,
        MODE_B3,
        16,
        LoPlan::Direct,
        0x43,
        tables::B3_120_250M
    ),
    seg!(
        8,
        250e6,
        300e6,
        MODE_AM_UP,
        16,
        LoPlan::DownConvert(5),
        0x03,
        tables::UC_250_300M
    ),
    seg!(
        9,
        300e6,
        375e6,
        MODE_AM_UP,
        16,
        LoPlan::DownConvert(5),
        0x00,
        tables::UC_300_380M
    ),
    seg!(
        10,
        375e6,
        380e6,
        MODE_AM_UP,
        16,
        LoPlan::DownConvert(6),
        0x00,
        tables::UC_300_380M
    ),
    seg!(
        11,
        380e6,
        395e6,
        MODE_AM_UP,
        16,
        LoPlan::DownConvert(6),
        0x02,
        tables::UC_380_420M
    ),
    seg!(
        12,
        395e6,
        420e6,
        MODE_AM_UP,
        16,
        LoPlan::DownConvert(7),
        0x02,
        tables::UC_380_420M
    ),
    seg!(
        13,
        420e6,
        1000e6,
        MODE_B45,
        4,
        LoPlan::Direct,
        0x83,
        tables::B45_420_1000M
    ),
    seg!(
        14,
        1000e6,
        2000e6,
        MODE_BL,
        2,
        LoPlan::Direct,
        0x43,
        tables::BL_1000_2000M
    ),
    // Above 2 GHz the API still tunes (L-band mode); keep it usable to 2.1 GHz.
    seg!(
        15,
        2000e6,
        2100e6,
        MODE_BL,
        2,
        LoPlan::Direct,
        0x43,
        tables::BL_1000_2000M
    ),
];

#[must_use]
pub fn segment_for(freq_hz: f64) -> &'static Segment {
    SEGMENTS
        .iter()
        .find(|s| freq_hz >= s.lo_hz && freq_hz < s.hi_hz)
        .unwrap_or(&SEGMENTS[SEGMENTS.len() - 1])
}

// ---- Tuner (MSi001) words -------------------------------------------------

/// IF bandwidth (MSi001 reg 0 bits 16:14).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Bandwidth {
    #[default]
    Khz200 = 0,
    Khz300 = 1,
    Khz600 = 2,
    Khz1536 = 3,
    Mhz5 = 4,
    Mhz6 = 5,
    Mhz7 = 6,
    Mhz8 = 7,
}

impl Bandwidth {
    /// Widest bandwidth that fits inside `fs_hz` (what most callers want).
    #[must_use]
    pub fn for_sample_rate(fs_hz: f64) -> Self {
        [
            (8e6, Self::Mhz8),
            (7e6, Self::Mhz7),
            (6e6, Self::Mhz6),
            (5e6, Self::Mhz5),
            (1.536e6, Self::Khz1536),
            (600e3, Self::Khz600),
            (300e3, Self::Khz300),
        ]
        .into_iter()
        .find(|(bw, _)| *bw <= fs_hz)
        .map_or(Self::Khz200, |(_, b)| b)
    }

    #[must_use]
    pub fn hz(self) -> f64 {
        [200e3, 300e3, 600e3, 1.536e6, 5e6, 6e6, 7e6, 8e6][self as usize]
    }
}

/// MSi001 reg 0: band mode, IF mode (3 = zero IF, 0 = HDR path), bandwidth,
/// up-converter harmonic select (bits 19:17; 2 = 5 * 24 MHz).
#[must_use]
pub fn t0_word(seg: &Segment, bw: Bandwidth, hdr: bool, lo: LoMode) -> u32 {
    let if_mode: u32 = if hdr { 0 } else { 3 };
    let harmonic_sel: u32 = harmonic(seg, lo).map_or(2, |n| 7 - n);
    seg.mode | (if_mode << 12) | ((bw as u32) << 14) | (harmonic_sel << 17)
}

/// The fixed-threshold word (reg 5): thresh = 3000, reserved bits 0x28.
pub const T5_WORD: u32 = 0x0028_bb85;
/// Reg 6 as the API writes it.
pub const T6_WORD: u32 = 0x0020_0016;

/// The LO the tuner must synthesise for a wanted centre frequency.
#[must_use]
pub fn vco_hz(seg: &Segment, freq_hz: f64, lo: LoMode) -> f64 {
    let n = f64::from(harmonic(seg, lo).unwrap_or(0));
    let f = match seg.plan {
        LoPlan::Direct => freq_hz,
        LoPlan::UpConvert(_) => freq_hz + n * F_REF,
        LoPlan::DownConvert(_) => freq_hz - n * F_REF,
    };
    f * f64::from(seg.lo_div)
}

/// MSi001 integer/fractional synthesiser words (reg 2, reg 3) for a VCO
/// frequency. `ref_hz` is the (ppm-corrected) 24 MHz reference.
///
/// The fractional part is a 12-bit `frac` over a fixed `thresh` of 3000 plus a
/// 12-bit AFC fine step. The API lands just below the target (round
/// frequencies come out as `frac-1, afc=4095`); `ceil(exact) - 1` reproduces it
/// bit-exactly for round frequencies and to within one AFC LSB (< 4 Hz, a
/// band-dependent bias we have not pinned down) elsewhere.
#[must_use]
pub fn synth_words(vco_hz: f64, _lo_div: u32, ref_hz: f64) -> (u32, u32) {
    const THRESH: f64 = 3000.0;
    let step = 4.0 * ref_hz; // comparison frequency (96 MHz)
    let mut n = (vco_hz / step).floor();
    let exact = (vco_hz - n * step) * THRESH * 4096.0 / step;
    let mut x = exact.ceil() - 1.0;
    if x < 0.0 {
        n -= 1.0;
        x += THRESH * 4096.0;
    }
    let x = x as u32;
    let (frac, afc) = (x >> 12, x & 0xfff);
    let t2 = 0x2 | (frac << 4) | ((n as u32) << 16);
    let t3 = 0x3 | (afc << 4);
    (t2, t3)
}

/// MSi001 reg 1: baseband gain reduction (20..=59 dB) + LNA/mixer bits.
#[must_use]
pub fn t1_word(gr_db: u8, step: &LnaStep) -> u32 {
    0xc001 | (u32::from(gr_db.clamp(20, 59)) << 4) | step.t1_bits
}

#[must_use]
pub fn port_b(seg: &Segment, step: &LnaStep) -> u8 {
    seg.port_b_band | (step.atten << 2)
}

/// Turn the 4-byte calibration readback (MSi2500 reg 0x10) into the MSi001
/// reg 0xE word used when the up-converter runs at 6 or 7 x 24 MHz. A fixed
/// bit shuffle, recovered from ~100 captured pairs.
#[must_use]
pub fn cal_te_word(rb: [u8; 4]) -> u32 {
    let (b1, b2, b3) = (u32::from(rb[1]), u32::from(rb[2]), u32::from(rb[3]));
    let bit = |v: u32, n: u32| (v >> n) & 1;
    let mut d = b1 & 0x3f; // bits 5:0
    d |= bit(b1, 6) << 7;
    d |= bit(b2, 0) << 9;
    d |= ((b2 >> 2) & 0x1f) << 12; // b2 bits 6:2 -> 16:12
    d |= (1 - bit(b3, 0)) << 17;
    d |= (1 - bit(b2, 7)) << 18;
    (d << 4) | 0xe
}

pub const TD_UPCONV_ALT: u32 = 0x0000_01fd;
pub const TD_DEFAULT: u32 = 0x0000_000d;
pub const TE_DEFAULT: u32 = 0x0000_000e;
pub const TC_CAL: u32 = 0x0000_001c;

// ---- MSi2500 ADC ------------------------------------------------------------

/// On-the-wire sample packing. Chosen by rate so the stream fits the endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// 252 IQ pairs of int16 (14 significant bits) per 1024-byte packet.
    S16,
    /// 336 IQ pairs of packed 12-bit per packet.
    P12,
    /// 384 IQ pairs of 10-bit mantissa + 2-bit shift per 16 values.
    P10,
    /// 504 IQ pairs of int8.
    S8,
}

impl Format {
    #[must_use]
    pub fn samples_per_packet(self) -> u32 {
        match self {
            Format::S16 => 252,
            Format::P12 => 336,
            Format::P10 => 384,
            Format::S8 => 504,
        }
    }
}

/// The ADC configuration for one sample rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdcConfig {
    pub reg3: u32,
    pub reg4: u32,
    pub reg7: u32,
    pub format: Format,
    /// Isochronous alt setting (2 = 1x1024 per microframe, 1 = 3x1024).
    pub iso_alt: u8,
}

pub const SAMPLE_RATE_MIN: f64 = 2e6;
pub const SAMPLE_RATE_MAX: f64 = 10.66e6;

/// Compute the MSi2500 sample-rate PLL and stream-format words.
///
/// fs = (N + K/2^21) * 48 MHz / (div_out * 12). `div_out` follows the API's
/// rate table; the format follows the endpoint bandwidth (alt 2 carries
/// 8.192 MB/s, alt 1 three times that).
#[must_use]
pub fn adc_config(fs_hz: f64, ref_hz: f64, init: bool) -> AdcConfig {
    let fs = fs_hz.clamp(SAMPLE_RATE_MIN, SAMPLE_RATE_MAX);
    let div_out: u32 = match fs {
        f if f < 2.5e6 => 16,
        f if f < 3e6 => 14,
        f if f < 4e6 => 12,
        f if f < 5e6 => 10,
        f if f < 5.5e6 => 8,
        f if f < 8e6 => 6,
        _ => 4,
    };
    let f_vco = fs * f64::from(div_out) * 12.0;
    let cmp = 2.0 * ref_hz;
    let div_n = (f_vco / cmp).floor();
    let k = (((f_vco / cmp) - div_n) * f64::from(1u32 << 21)).round() as u32;
    let (div_n, k) = if k >= 1 << 21 {
        (div_n as u32 + 1, 0)
    } else {
        (div_n as u32, k)
    };
    let band: u32 = match fs {
        f if f < 6e6 => 0x0,
        f if f < 7e6 => 0x4,
        f if f < 8.1e6 => 0x8,
        _ => 0xc,
    } | u32::from(init);
    let reg3 = 0x0100_0303
        | (band << 20)
        | (div_n << 16)
        | ((div_out / 2 - 1) << 10)
        | (((k >> 20) & 1) << 15);
    let reg4 = 0x0000_0004 | ((k & 0x000f_ffff) << 8);
    let (format, iso_alt, fmt_bits): (Format, u8, u32) = if fs <= 2.0e6 {
        (Format::S16, 2, 0x1407)
    } else if fs <= 2.5e6 {
        (Format::P12, 2, 0x0507)
    } else if fs <= 6.0e6 {
        (Format::S16, 1, 0x9407)
    } else if fs <= 8.0e6 {
        (Format::P12, 1, 0x8507)
    } else if fs <= 9.0e6 {
        (Format::P10, 1, 0xa507)
    } else {
        (Format::S8, 1, 0x000c_9407)
    };
    AdcConfig {
        reg3,
        reg4,
        reg7: fmt_bits,
        format,
        iso_alt,
    }
}

/// The exact sample rate a configuration produces.
#[must_use]
pub fn actual_sample_rate(cfg: &AdcConfig, ref_hz: f64) -> f64 {
    let div_out = f64::from(((cfg.reg3 >> 10) & 7) * 2 + 2);
    let div_n = f64::from((cfg.reg3 >> 16) & 0xf);
    let k = f64::from(((cfg.reg3 >> 15) & 1) << 20 | ((cfg.reg4 >> 8) & 0xf_ffff));
    (div_n + k / f64::from(1u32 << 21)) * 2.0 * ref_hz / (div_out * 12.0)
}

/// MSi2500 reg 3 words that park the ADC PLL before a rate change and shut
/// it down on stop (the API's value fields 0x011300 / 0x091300). Getting the
/// byte alignment of these wrong left the ADC clocking ~1.9x fast until a
/// power cycle.
pub const REG3_OFF: u32 = 0x0113_0003;
pub const REG3_SHUTDOWN: u32 = 0x0913_0003;
/// MSi2500 GPIO / band register (reg 8). Bit 10 routes the HDR path.
pub const REG8_NORMAL: u32 = 0x00ea_8008;
pub const REG8_HDR: u32 = 0x00ee_8008;

// ---- Packet decoding ------------------------------------------------------

pub const PACKET_LEN: usize = 1024;

/// What the 16-byte packet header tells us.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketHeader {
    /// Running sample counter (IQ pairs), wraps at 2^32.
    pub sample: u32,
    /// Baseband gain reduction in effect for this packet (dB).
    pub gr_db: u8,
    pub flags: u8,
}

#[must_use]
pub fn parse_header(p: &[u8]) -> PacketHeader {
    PacketHeader {
        sample: u32::from_le_bytes([p[0], p[1], p[2], p[3]]),
        gr_db: p[4],
        flags: p[5],
    }
}

/// Decode one 1024-byte packet into interleaved I/Q int16, scaled to full
/// 16-bit range exactly like the official API (verified sample-for-sample).
/// Returns the number of IQ pairs appended.
pub fn decode_packet(fmt: Format, p: &[u8], out: &mut Vec<i16>) -> usize {
    let body = &p[16..PACKET_LEN];
    match fmt {
        Format::S16 => {
            for c in body.as_chunks::<2>().0 {
                out.push(i16::from_le_bytes([c[0], c[1]]).wrapping_shl(2));
            }
        }
        Format::P12 => {
            for c in body.as_chunks::<3>().0 {
                let v0 = (u16::from(c[0]) | (u16::from(c[1] & 0x0f) << 8)) << 4;
                let v1 = (u16::from(c[1] >> 4) | (u16::from(c[2]) << 4)) << 4;
                out.push(v0 as i16);
                out.push(v1 as i16);
            }
        }
        Format::P10 => {
            // 6 blocks of: 16 groups x 10 bytes (8 x 10-bit), then a 4-byte
            // word holding a 2-bit left shift per group.
            for blk in body[..984].as_chunks::<164>().0 {
                let shifts = u32::from_le_bytes([blk[160], blk[161], blk[162], blk[163]]);
                for (g, grp) in blk[..160].as_chunks::<10>().0.iter().enumerate() {
                    let mut bits = 0u128;
                    for (i, b) in grp.iter().enumerate() {
                        bits |= u128::from(*b) << (8 * i);
                    }
                    let sh = (shifts >> (2 * g)) & 3;
                    for m in 0..8 {
                        let v = ((bits >> (10 * m)) & 0x3ff) as i32;
                        let v = if v >= 512 { v - 1024 } else { v };
                        out.push(((v << sh) << 4) as i16);
                    }
                }
            }
        }
        Format::S8 => {
            for &b in body {
                out.push(i16::from(b as i8) << 8);
            }
        }
    }
    fmt.samples_per_packet() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tune(f: f64) -> (u32, u32) {
        let s = segment_for(f);
        synth_words(vco_hz(s, f, LoMode::Auto), s.lo_div, F_REF)
    }

    #[test]
    fn synth_matches_api_captures() {
        // (freq, T2, T3) from usbmon captures of SDRplay API 3.15.
        let cases: &[(f64, u32, u32)] = &[
            (100e6, 0x213e72, 0x00fff3),
            (100_000_001.0, 0x213e82, 0x000033),
            (100_000_123.0, 0x213e82, 0x001f73),
            (100_000_031.0, 0x213e82, 0x0007e3),
            (99_999_999.0, 0x213e72, 0x00ffb3),
            (100_000_500.0, 0x213e82, 0x007ff3),
            (10e6, 0x157cf2, 0x00fff3),
            (14_074_123.0, 0x1640d2, 0x000fb3),
            (7_074_000.0, 0x152182, 0x00fff3),
            (100e3, 0x140312, 0x00fff3),
            (999e3, 0x141f32, 0x007ff3),
            (2_000_001.0, 0x143e82, 0x000023),
            (144_390_000.0, 0x180c22, 0x00fff3),
            (250e6, 0x157cf2, 0x00fff3),
            (300e6, 0x1dbb72, 0x00fff3),
            (375e6, 0x265db2, 0x00fff3),
            (400e6, 0x267cf2, 0x00fff3),
            (420e6, 0x115db2, 0x00fff3),
            (462_562_537.0, 0x133342, 0x005123),
            (851_012_500.0, 0x235602, 0x008ff3),
            (1e9, 0x149c32, 0x00fff3),
            (1_000_000_777.0, 0x149c42, 0x000c63),
            (1_575_420_000.0, 0x2099f2, 0x00bff3),
            (2e9, 0x297cf2, 0x00fff3),
        ];
        let units = |t2: u32, t3: u32| {
            i64::from(t2 >> 16) * 3000 * 4096
                + i64::from((t2 >> 4) & 0xfff) * 4096
                + i64::from((t3 >> 4) & 0xfff)
        };
        for &(f, t2, t3) in cases {
            let (g2, g3) = tune(f);
            if f.fract() == 0.0 && (f % 1000.0) == 0.0 {
                assert_eq!((g2, g3), (t2, t3), "freq {f}");
            } else {
                assert!(
                    (units(g2, g3) - units(t2, t3)).abs() <= 1,
                    "freq {f}: {g2:x} {g3:x}"
                );
            }
        }
    }

    #[test]
    fn t0_matches_api_captures() {
        let bw = Bandwidth::Khz200;
        for &(f, t0) in &[
            (1e6, 0x043e10),
            (100e6, 0x043420),
            (200e6, 0x043440),
            (300e6, 0x043e10),
            (380e6, 0x023e10),
            (400e6, 0x003e10),
            (700e6, 0x043480),
            (1.5e9, 0x043500),
        ] {
            assert_eq!(
                t0_word(segment_for(f), bw, false, LoMode::Auto),
                t0,
                "freq {f}"
            );
        }
        assert_eq!(
            t0_word(segment_for(100e6), Bandwidth::Mhz8, false, LoMode::Auto),
            0x05f420
        );
        assert_eq!(t0_word(segment_for(1e6), bw, true, LoMode::Auto), 0x040e10);
    }

    #[test]
    fn lo_modes_match_api_captures() {
        // (lo mode, freq, T0, T2) from the forced-LO-mode capture (s17).
        let cases: &[(LoMode, f64, u32, u32)] = &[
            (LoMode::Mhz120, 1e6, 0x043e10, 0x141f32),
            (LoMode::Mhz120, 419e6, 0x043e10, 0x319c32),
            (LoMode::Mhz144, 1e6, 0x023e10, 0x181f32),
            (LoMode::Mhz144, 55e6, 0x023e10, 0x211f32),
            (LoMode::Mhz144, 255e6, 0x023e10, 0x125db2),
            (LoMode::Mhz168, 7e6, 0x003e10, 0x1d1f32),
            (LoMode::Mhz168, 255e6, 0x003e10, 0x0e5db2),
            (LoMode::Mhz168, 200e6, 0x043440, 0x213e72),
            (LoMode::Auto, 376e6, 0x023e10, 0x267cf2),
            (LoMode::Auto, 396e6, 0x003e10, 0x25bb72),
        ];
        for &(lo, f, t0, t2) in cases {
            let s = segment_for(f);
            assert_eq!(t0_word(s, Bandwidth::Khz200, false, lo), t0, "{lo:?} {f}");
            assert_eq!(
                synth_words(vco_hz(s, f, lo), s.lo_div, F_REF).0,
                t2,
                "{lo:?} {f}"
            );
        }
    }

    #[test]
    fn adc_matches_api_captures() {
        // (fs, reg3>>8, reg4>>8, reg7>>8) as the API wrote them on a live rate change.
        let cases: &[(f64, u32, u32, u32)] = &[
            (2e6, 0x01081f, 0x000000, 0x14),
            (2.048e6, 0x01081f, 0x0624dd, 0x05),
            (2.4e6, 0x01099f, 0x033333, 0x05),
            (2.5e6, 0x01089b, 0x080000, 0x05),
            (3e6, 0x010917, 0x000000, 0x94),
            (3.2e6, 0x010997, 0x033333, 0x94),
            (4e6, 0x010a13, 0x000000, 0x94),
            (5e6, 0x010a0f, 0x000000, 0x94),
            (5.5e6, 0x01080b, 0x080000, 0x94),
            (6e6, 0x01490b, 0x000000, 0x94),
            (6.048e6, 0x01490b, 0x024dd3, 0x85),
            (6.5e6, 0x01498b, 0x080000, 0x85),
            (7e6, 0x018a8b, 0x000000, 0x85),
            (7.5e6, 0x018b0b, 0x080000, 0x85),
            (8e6, 0x018807, 0x000000, 0x85),
            (8.192e6, 0x01c807, 0x0624dd, 0xa5),
            (9e6, 0x01c907, 0x000000, 0xa5),
            (9.5e6, 0x01c987, 0x000000, 0x0c94),
            (10e6, 0x01ca07, 0x000000, 0x0c94),
        ];
        for &(fs, r3, r4, r7) in cases {
            let c = adc_config(fs, F_REF, false);
            assert_eq!(
                (c.reg3 >> 8, c.reg4 >> 8, c.reg7 >> 8),
                (r3, r4, r7),
                "fs {fs}"
            );
            assert!((actual_sample_rate(&c, F_REF) - fs).abs() < 1.0, "fs {fs}");
        }
        assert_eq!(adc_config(2e6, F_REF, true).reg3 >> 8, 0x01181f);
    }

    #[test]
    fn park_and_shutdown_words_match_api_captures() {
        // usbmon: REG r03 = 0x011300 (rate change), 0x091300 (uninit), r05 = 0x000004.
        assert_eq!(REG3_OFF >> 8, 0x0001_1300);
        assert_eq!(REG3_SHUTDOWN >> 8, 0x0009_1300);
        assert_eq!(REG3_OFF & 0xff, 0x03);
        assert_eq!(reg_word(0x05, 0x04), 0x0000_0405);
    }

    #[test]
    fn cal_te_matches_api_captures() {
        for &(rb, te) in &[
            ([0x0f, 0x4e, 0x31, 0x0e], 0x6c28ee),
            ([0x0f, 0x50, 0xb9, 0x0c], 0x2e290e),
            ([0x0f, 0x64, 0x41, 0x0d], 0x502a4e),
            ([0x0f, 0x7e, 0xe1, 0x0c], 0x382bee),
            ([0x06, 0x10, 0x30, 0x0e], 0x6c010e),
            ([0x0f, 0x40, 0x21, 0x0e], 0x68280e),
            ([0x0f, 0x62, 0x3d, 0x0d], 0x4f2a2e),
        ] {
            assert_eq!(cal_te_word(rb), te, "{rb:02x?}");
        }
    }

    #[test]
    fn gain_words_match_api_captures() {
        let s = segment_for(100e6);
        assert_eq!(t1_word(40, &s.ladder[0]), 0x00c281);
        assert_eq!(t1_word(40, &s.ladder[6]), 0x00e281);
        assert_eq!(port_b(s, &s.ladder[4]), 0xaf);
        let fe = FrontEnd {
            antenna: Antenna::B,
            ..FrontEnd::default()
        };
        assert_eq!(fe.port_a(s.ladder[0].port_a), 0xd7);
        let fe = FrontEnd {
            fm_notch: true,
            ..FrontEnd::default()
        };
        assert_eq!(fe.port_a(s.ladder[0].port_a), 0xcb);
        let h = segment_for(7e6);
        assert_eq!(port_b(h, &h.ladder[16]), 0x08);
        assert_eq!(t1_word(20, &h.ladder[6]), 0x00cd41);
    }
}
