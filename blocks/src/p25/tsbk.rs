//! TSBK messages (TIA-102.AABC) — the control channel's 12-byte trunking
//! signalling blocks. Only what trunk following needs is parsed: the
//! channel plan, voice grants and the system / site identity. Everything
//! else is kept as `Other` (opcode + manufacturer) for diagnostics.

use super::fec::field;

/// A channel number: 4-bit identifier (which band plan) + 12-bit channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Channel(pub u16);

impl Channel {
    #[must_use]
    pub fn iden(self) -> u8 {
        (self.0 >> 12) as u8
    }
    #[must_use]
    pub fn number(self) -> u16 {
        self.0 & 0x0FFF
    }
}

impl std::fmt::Display for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04X}", self.0)
    }
}

/// Service options octet of a grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ServiceOptions {
    pub emergency: bool,
    pub encrypted: bool,
}

impl ServiceOptions {
    fn from_octet(o: u64) -> Self {
        Self {
            emergency: o & 0x80 != 0,
            encrypted: o & 0x40 != 0,
        }
    }
}

/// One band-plan entry: how a channel number maps to a frequency.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Iden {
    pub iden: u8,
    /// Base frequency, Hz.
    pub base_hz: f64,
    /// Channel spacing, Hz.
    pub spacing_hz: f64,
    /// TDMA timeslots per carrier (1 = FDMA).
    pub slots: u8,
}

impl Iden {
    /// Downlink frequency and TDMA slot of channel `number`.
    #[must_use]
    pub fn resolve(&self, number: u16) -> (f64, u8) {
        let slots = u16::from(self.slots.max(1));
        let carrier = number / slots;
        #[allow(clippy::cast_possible_truncation)]
        let slot = (number % slots) as u8;
        (self.base_hz + self.spacing_hz * f64::from(carrier), slot)
    }
}

/// Slots per carrier for an `IDEN_UP_TDMA` channel type (TIA-102.BBAC;
/// OP25's `slots_per_carrier`): 3 and 5 are two-slot Phase II carriers.
fn tdma_slots(channel_type: u64) -> u8 {
    match channel_type {
        3 | 5 => 2,
        4 => 4,
        _ => 1,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Tsbk {
    /// IDEN_UP (0x3D, FDMA) / IDEN_UP_VU (0x34) / IDEN_UP_TDMA (0x33).
    Iden(Iden),
    /// GRP_V_CH_GRANT (0x00): a group call starts on `channel`.
    GroupGrant {
        opts: ServiceOptions,
        channel: Channel,
        group: u16,
        source: u32,
    },
    /// GRP_V_CH_GRANT_UPDT (0x02): calls in progress (late entry), two
    /// per block; `GRP_V_CH_GRANT_UPDT_EXP` (0x03) carries one with its
    /// service options.
    GroupUpdate {
        calls: Vec<(Channel, u16)>,
        opts: Option<ServiceOptions>,
    },
    /// UU_V_CH_GRANT (0x04): a private (unit-to-unit) call.
    UnitGrant {
        channel: Channel,
        target: u32,
        source: u32,
    },
    /// Motorola patch / supergroup grant (MFID 0x90 op 0x02) and its
    /// update (op 0x03) — treated like group calls on the supergroup.
    PatchGrant {
        opts: ServiceOptions,
        channel: Channel,
        group: u16,
        source: u32,
    },
    /// RFSS_STS_BCST (0x3A): this site's identity and control channel.
    RfssStatus {
        sysid: u16,
        rfss: u8,
        site: u8,
        channel: Channel,
    },
    /// NET_STS_BCST (0x3B): network identity.
    NetStatus {
        wacn: u32,
        sysid: u16,
        channel: Channel,
    },
    /// ADJ_STS_BCST (0x3C): a neighbouring site and its control channel.
    AdjacentSite {
        sysid: u16,
        rfss: u8,
        site: u8,
        channel: Channel,
    },
    /// SCCB (0x39): secondary control channels of this site.
    SecondaryCc {
        rfss: u8,
        site: u8,
        channels: Vec<Channel>,
    },
    Other {
        mfid: u8,
        opcode: u8,
    },
}

/// Parse one CRC-valid TSBK (96 bits, `bits[0]` = last-block flag).
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn parse(bits: &[u8]) -> Tsbk {
    let opcode = field(bits, 2, 6) as u8;
    let mfid = field(bits, 8, 8) as u8;
    let a = |at: usize, n: usize| field(bits, 16 + at, n);
    let ch = |at: usize| Channel(a(at, 16) as u16);
    match (mfid, opcode) {
        (0x00 | 0x01, 0x3D | 0x34) => Tsbk::Iden(Iden {
            iden: a(0, 4) as u8,
            base_hz: a(32, 32) as f64 * 5.0,
            spacing_hz: a(22, 10) as f64 * 125.0,
            slots: 1,
        }),
        (0x00 | 0x01, 0x33) => Tsbk::Iden(Iden {
            iden: a(0, 4) as u8,
            base_hz: a(32, 32) as f64 * 5.0,
            spacing_hz: a(22, 10) as f64 * 125.0,
            slots: tdma_slots(a(4, 4)),
        }),
        (0x00, 0x00) => Tsbk::GroupGrant {
            opts: ServiceOptions::from_octet(a(0, 8)),
            channel: ch(8),
            group: a(24, 16) as u16,
            source: a(40, 24) as u32,
        },
        (0x00, 0x02) => Tsbk::GroupUpdate {
            calls: vec![(ch(0), a(16, 16) as u16), (ch(32), a(48, 16) as u16)],
            opts: None,
        },
        (0x00, 0x03) => Tsbk::GroupUpdate {
            calls: vec![(ch(16), a(48, 16) as u16)],
            opts: Some(ServiceOptions::from_octet(a(0, 8))),
        },
        (0x00, 0x04) => Tsbk::UnitGrant {
            channel: ch(0),
            target: a(16, 24) as u32,
            source: a(40, 24) as u32,
        },
        (0x90, 0x02) => Tsbk::PatchGrant {
            opts: ServiceOptions::from_octet(a(0, 8)),
            channel: ch(8),
            group: a(24, 16) as u16,
            source: a(40, 24) as u32,
        },
        (0x90, 0x03) => Tsbk::GroupUpdate {
            calls: vec![(ch(0), a(16, 16) as u16), (ch(32), a(48, 16) as u16)],
            opts: None,
        },
        (0x00, 0x3A) => Tsbk::RfssStatus {
            sysid: a(12, 12) as u16,
            rfss: a(24, 8) as u8,
            site: a(32, 8) as u8,
            channel: ch(40),
        },
        (0x00, 0x3B) => Tsbk::NetStatus {
            wacn: a(8, 20) as u32,
            sysid: a(28, 12) as u16,
            channel: ch(40),
        },
        (0x00, 0x3C) => Tsbk::AdjacentSite {
            sysid: a(12, 12) as u16,
            rfss: a(24, 8) as u8,
            site: a(32, 8) as u8,
            channel: ch(40),
        },
        (0x00, 0x39) => Tsbk::SecondaryCc {
            rfss: a(0, 8) as u8,
            site: a(8, 8) as u8,
            channels: vec![ch(16), ch(40)],
        },
        _ => Tsbk::Other { mfid, opcode },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tdma_iden_resolves_slot_and_carrier() {
        // The local system's iden 3: 762.00625 MHz, 12.5 kHz, 2 slots.
        // Channel 0x352C (seen granted on 770.28125 MHz, slot 1).
        let iden = Iden {
            iden: 3,
            base_hz: 762_006_250.0,
            spacing_hz: 12_500.0,
            slots: 2,
        };
        let c = Channel(0x352C);
        assert_eq!(c.iden(), 3);
        let (f, slot) = iden.resolve(c.number());
        assert!((f - 770_281_250.0).abs() < 1.0);
        assert_eq!(slot, 0);
    }
}
