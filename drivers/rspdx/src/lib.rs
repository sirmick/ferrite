//! Open-source userspace driver for the SDRplay RSPdx.
//!
//! The RSPdx is an MSi2500 USB bridge/ADC, an MSi001 tuner and a front end of
//! preselectors, attenuators and switches on an I2C GPIO expander. The
//! protocol was recovered by observing the official API over usbmon; see
//! `docs/rspdx-protocol.md` in the repository.

pub mod device;
pub mod protocol;
pub mod tables;

pub use device::{list, Block, Config, Error, Result, RspDx, Rx, Stats};
pub use protocol::{Antenna, Bandwidth, FrontEnd, LoMode};
