//! USB side: open/claim the RSPdx, replay the API's init / retune / shutdown
//! sequences with computed register values, and stream samples over the
//! bulk endpoint (alt setting 3).

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use nusb::transfer::{Buffer, Bulk, ControlIn, ControlOut, ControlType, In, Recipient};
use nusb::{Endpoint, Interface, MaybeFuture};

use crate::protocol::{self as p, AdcConfig, Bandwidth, Format, FrontEnd, LnaStep, Segment};

pub const VENDOR_ID: u16 = 0x1df7;
pub const PRODUCT_ID: u16 = 0x3030;

const CTRL_TIMEOUT: Duration = Duration::from_millis(500);
const BULK_ALT: u8 = 3;
const BULK_EP: u8 = 0x81;
/// Bytes per bulk transfer (the official API uses the same 192 KiB).
const XFER_LEN: usize = 192 * 1024;
const XFERS_IN_FLIGHT: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no RSPdx found (is sdrplay_apiService holding it?)")]
    NotFound,
    #[error("usb: {0}")]
    Usb(#[from] nusb::Error),
    #[error("usb transfer: {0}")]
    Transfer(#[from] nusb::transfer::TransferError),
    #[error("LNA state {state} out of range (0..{max}) at {freq_hz} Hz")]
    LnaRange { state: u8, max: usize, freq_hz: f64 },
    #[error("not streaming")]
    NotStreaming,
}

pub type Result<T> = std::result::Result<T, Error>;

/// Receiver settings. `bandwidth: None` picks the widest that fits the rate.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub freq_hz: f64,
    pub sample_rate_hz: f64,
    pub bandwidth: Option<Bandwidth>,
    pub lna_state: u8,
    /// Baseband (IF) gain reduction, 20..=59 dB.
    pub gr_db: u8,
    pub front_end: FrontEnd,
    /// HDR path (< 2 MHz): the ADC then delivers real-valued direct samples
    /// of the antenna on I (Q carries nothing useful); see `Rx`.
    pub hdr: bool,
    /// Reference correction in ppm (positive = crystal runs fast).
    pub ppm: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            freq_hz: 100e6,
            sample_rate_hz: 2e6,
            bandwidth: None,
            lna_state: 0,
            gr_db: 40,
            front_end: FrontEnd::default(),
            hdr: false,
            ppm: 0.0,
        }
    }
}

impl Config {
    fn bw(&self) -> Bandwidth {
        self.bandwidth
            .unwrap_or_else(|| Bandwidth::for_sample_rate(self.sample_rate_hz))
    }
    fn ref_hz(&self) -> f64 {
        p::F_REF * (1.0 + self.ppm * 1e-6)
    }
    fn ladder(&self) -> &'static [LnaStep] {
        if self.hdr && self.freq_hz < 2e6 {
            &crate::tables::HDR
        } else {
            p::segment_for(self.freq_hz).ladder
        }
    }
}

/// Counters shared with the streaming side.
#[derive(Debug, Default)]
pub struct Stats {
    pub packets: AtomicU64,
    pub lost_samples: AtomicU64,
    pub transfer_errors: AtomicU64,
}

/// An opened RSPdx.
pub struct RspDx {
    iface: Interface,
    serial: String,
    cfg: Config,
    seg_id: Option<u8>,
    adc: AdcConfig,
    format: Arc<AtomicU8>,
    stats: Arc<Stats>,
    running: bool,
}

/// Devices currently visible on the bus: (bus id, device address, serial).
pub fn list() -> Result<Vec<(String, u8, Option<String>)>> {
    Ok(nusb::list_devices()
        .wait()?
        .filter(|d| d.vendor_id() == VENDOR_ID && d.product_id() == PRODUCT_ID)
        .map(|d| {
            (
                d.bus_id().to_string(),
                d.device_address(),
                d.serial_number().map(str::to_string),
            )
        })
        .collect())
}

impl RspDx {
    /// Open the first RSPdx (or the one whose serial matches).
    pub fn open(serial: Option<&str>) -> Result<Self> {
        let info = nusb::list_devices()
            .wait()?
            .find(|d| {
                d.vendor_id() == VENDOR_ID
                    && d.product_id() == PRODUCT_ID
                    && serial.is_none_or(|s| d.serial_number() == Some(s))
            })
            .ok_or(Error::NotFound)?;
        let serial = info.serial_number().unwrap_or_default().to_string();
        let device = info.open().wait()?;
        let iface = device.detach_and_claim_interface(0).wait()?;
        let cfg = Config::default();
        let adc = p::adc_config(cfg.sample_rate_hz, cfg.ref_hz(), true);
        Ok(Self {
            iface,
            serial,
            cfg,
            seg_id: None,
            adc,
            format: Arc::new(AtomicU8::new(fmt_code(adc.format))),
            stats: Arc::new(Stats::default()),
            running: false,
        })
    }

    #[must_use]
    pub fn serial(&self) -> &str {
        &self.serial
    }

    #[must_use]
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// The exact ADC rate the current configuration produces.
    #[must_use]
    pub fn actual_sample_rate(&self) -> f64 {
        p::actual_sample_rate(&self.adc, self.cfg.ref_hz())
    }

    #[must_use]
    pub fn stats(&self) -> Arc<Stats> {
        self.stats.clone()
    }

    // ---- low-level transfers ----

    fn vendor_out(&self, request: u8, value: u16, index: u16) -> Result<()> {
        self.iface
            .control_out(
                ControlOut {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request,
                    value,
                    index,
                    data: &[],
                },
                CTRL_TIMEOUT,
            )
            .wait()?;
        Ok(())
    }

    fn vendor_in(&self, request: u8, value: u16, index: u16, len: u16) -> Result<Vec<u8>> {
        Ok(self
            .iface
            .control_in(
                ControlIn {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request,
                    value,
                    index,
                    length: len,
                },
                CTRL_TIMEOUT,
            )
            .wait()?)
    }

    fn wreg(&self, word: u32) -> Result<()> {
        let (v, i) = p::wreg_setup(word);
        log::trace!("wreg {word:08x}");
        self.vendor_out(p::REQ_WREG, v, i)
    }

    fn spi(&self, tuner_word: u32) -> Result<()> {
        self.wreg(p::spi_word(tuner_word))
    }

    fn gpio(&self, reg: u8, val: u8) -> Result<()> {
        log::trace!("gpio {reg:02x}={val:02x}");
        self.vendor_out(
            p::REQ_GPIO,
            (u16::from(reg) << 8) | u16::from(val),
            p::GPIO_ADDR,
        )
    }

    fn rreg(&self, reg: u16) -> Result<[u8; 4]> {
        let v = self.vendor_in(p::REQ_RREG, 0, reg, 4)?;
        Ok([v[0], v[1], v[2], v[3]])
    }

    /// The 16-byte ID string in EEPROM at 0x40 (the API reads it on select).
    pub fn eeprom_id(&self) -> Result<String> {
        let v = self.vendor_in(p::REQ_EEPROM, 0x40, 0, 16)?;
        Ok(String::from_utf8_lossy(&v).into_owned())
    }

    // ---- register groups ----

    fn step(&self) -> Result<LnaStep> {
        let ladder = self.cfg.ladder();
        ladder
            .get(usize::from(self.cfg.lna_state))
            .copied()
            .ok_or(Error::LnaRange {
                state: self.cfg.lna_state,
                max: ladder.len(),
                freq_hz: self.cfg.freq_hz,
            })
    }

    fn reg8(&self) -> u32 {
        if self.cfg.hdr {
            p::REG8_HDR
        } else {
            p::REG8_NORMAL
        }
    }

    fn write_gain(&self, seg: &Segment) -> Result<()> {
        let st = self.step()?;
        self.spi(p::t1_word(self.cfg.gr_db, &st))?;
        self.gpio(p::GPIO_PORT_B, p::port_b(seg, &st))?;
        self.gpio(p::GPIO_PORT_A, self.cfg.front_end.port_a(st.port_a))
    }

    fn synth(&self, seg: &Segment) -> (u32, u32) {
        p::synth_words(
            p::vco_hz(seg, self.cfg.freq_hz),
            seg.lo_div,
            self.cfg.ref_hz(),
        )
    }

    /// Full band block, as the API sends it whenever the segment changes.
    fn write_band(&mut self) -> Result<()> {
        let seg = p::segment_for(self.cfg.freq_hz);
        let st = self.step()?;
        let bw = self.cfg.bw();
        let hdr = self.cfg.hdr && self.cfg.freq_hz < 2e6;
        let t0 = p::t0_word(seg, bw, hdr);
        let (t2, t3) = self.synth(seg);
        // The API first writes reg 0 with the default (5 x 24 MHz) harmonic.
        self.spi(t0 & !(7 << 17) | (2 << 17))?;
        self.gpio(p::GPIO_PORT_A, self.cfg.front_end.port_a(st.port_a))?;
        self.gpio(p::GPIO_PORT_B, p::port_b(seg, &st))?;
        self.gpio(p::GPIO_IODIR_A, 0)?;
        self.gpio(p::GPIO_IODIR_B, 0)?;
        self.wreg(self.reg8())?;
        self.spi(t3)?;
        self.spi(t2)?;
        if matches!(seg.plan, p::LoPlan::DownConvert(n) if n != 5) {
            // Up-converter at 6/7 x 24 MHz: calibrate, then programme reg 0xE.
            self.spi(p::TC_CAL)?;
            self.spi(0)?;
            let rb = self.rreg(0x10)?;
            self.spi(t0)?;
            self.spi(t3)?;
            self.spi(t2)?;
            self.spi(p::TD_UPCONV_ALT)?;
            self.spi(p::cal_te_word(rb))?;
        } else {
            self.spi(p::TD_DEFAULT)?;
            self.spi(p::TE_DEFAULT)?;
        }
        self.write_gain(seg)?;
        self.seg_id = Some(seg.id);
        Ok(())
    }

    fn write_adc(&mut self, init: bool) -> Result<()> {
        self.adc = p::adc_config(self.cfg.sample_rate_hz, self.cfg.ref_hz(), init);
        self.format
            .store(fmt_code(self.adc.format), Ordering::Release);
        self.wreg(self.adc.reg7)?;
        self.wreg(self.adc.reg4)?;
        self.wreg(self.adc.reg3)
    }

    // ---- public control ----

    /// Power up and start streaming with `cfg`. Returns the sample reader.
    pub fn start(&mut self, cfg: Config) -> Result<Rx> {
        self.cfg = cfg;
        self.step()?;
        self.wreg(self.reg8())?;
        self.iface.set_alt_setting(BULK_ALT).wait()?;
        self.vendor_in(p::REQ_UNKNOWN_48, 0, 0, 1)?;
        self.vendor_in(p::REQ_UNKNOWN_48, 0, 0, 1)?;
        self.wreg(0x0000_0c05)?;
        self.spi(p::TE_DEFAULT)?;
        self.wreg(0x0002_0000)?;
        self.wreg(0x0048_0102)?;
        self.gpio(p::GPIO_PORT_A, 0xff)?;
        self.spi(p::T5_WORD)?;
        self.adc = p::adc_config(self.cfg.sample_rate_hz, self.cfg.ref_hz(), true);
        self.format
            .store(fmt_code(self.adc.format), Ordering::Release);
        self.wreg(self.adc.reg7)?;
        self.spi(p::T6_WORD)?;
        self.write_band()?;
        self.wreg(self.adc.reg4)?;
        self.wreg(self.adc.reg3)?;

        let ep = self.iface.endpoint::<Bulk, In>(BULK_EP)?;
        let rx = Rx::new(ep, self.format.clone(), self.stats.clone());
        self.vendor_out(p::REQ_START, 0, 0)?;
        self.running = true;
        Ok(rx)
    }

    pub fn set_frequency(&mut self, hz: f64) -> Result<()> {
        let old = self.cfg;
        self.cfg.freq_hz = hz;
        if let Err(e) = self.step() {
            self.cfg = old;
            return Err(e);
        }
        let seg = p::segment_for(hz);
        let hdr_edge = old.hdr && ((old.freq_hz < 2e6) != (hz < 2e6));
        if self.seg_id == Some(seg.id) && !hdr_edge {
            let (t2, t3) = self.synth(seg);
            self.spi(t3)?;
            self.spi(t2)
        } else {
            self.write_band()
        }
    }

    pub fn set_gain(&mut self, lna_state: u8, gr_db: u8) -> Result<()> {
        let old = self.cfg;
        self.cfg.lna_state = lna_state;
        self.cfg.gr_db = gr_db.clamp(20, 59);
        if let Err(e) = self.step() {
            self.cfg = old;
            return Err(e);
        }
        self.write_gain(p::segment_for(self.cfg.freq_hz))
    }

    pub fn set_front_end(&mut self, fe: FrontEnd) -> Result<()> {
        self.cfg.front_end = fe;
        let st = self.step()?;
        self.gpio(p::GPIO_PORT_A, fe.port_a(st.port_a))
    }

    pub fn set_bandwidth(&mut self, bw: Option<Bandwidth>) -> Result<()> {
        self.cfg.bandwidth = bw;
        let seg = p::segment_for(self.cfg.freq_hz);
        self.spi(p::t0_word(
            seg,
            self.cfg.bw(),
            self.cfg.hdr && self.cfg.freq_hz < 2e6,
        ))
    }

    pub fn set_hdr(&mut self, on: bool) -> Result<()> {
        self.cfg.hdr = on;
        if self.step().is_err() {
            self.cfg.lna_state = 0;
        }
        self.write_band()
    }

    /// Change the ADC rate; the stream restarts (sample counter resets).
    pub fn set_sample_rate(&mut self, fs_hz: f64) -> Result<()> {
        self.cfg.sample_rate_hz = fs_hz;
        if self.running {
            self.vendor_out(p::REQ_STOP, 0, 0)?;
        }
        self.wreg(p::REG3_OFF)?;
        self.write_adc(false)?;
        if self.running {
            self.vendor_out(p::REQ_START, 0, 0)?;
        }
        self.write_gain(p::segment_for(self.cfg.freq_hz))
    }

    /// Stop streaming and power the RF section down (the API's uninit sequence).
    pub fn stop(&mut self) -> Result<()> {
        if !self.running {
            return Ok(());
        }
        self.running = false;
        self.vendor_out(p::REQ_STOP, 0, 0)?;
        self.gpio(p::GPIO_PORT_A, 0xfb)?;
        self.spi(p::TC_CAL)?;
        self.spi(0)?;
        let rb = self.rreg(0x10)?;
        self.spi(0x01ed)?;
        self.spi(p::cal_te_word(rb))?;
        self.spi(0x0006_3000)?;
        self.spi(0x0000_800e)?;
        self.wreg(p::REG3_SHUTDOWN)?;
        self.wreg(0x0000_0405)?;
        self.seg_id = None;
        Ok(())
    }
}

impl Drop for RspDx {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            log::warn!("rspdx stop on drop: {e}");
        }
    }
}

fn fmt_code(f: Format) -> u8 {
    match f {
        Format::S16 => 0,
        Format::P12 => 1,
        Format::P10 => 2,
        Format::S8 => 3,
    }
}

fn fmt_from(c: u8) -> Format {
    match c {
        0 => Format::S16,
        1 => Format::P12,
        2 => Format::P10,
        _ => Format::S8,
    }
}

/// What one `Rx::read` delivered.
#[derive(Clone, Copy, Debug, Default)]
pub struct Block {
    /// IQ pairs appended.
    pub samples: usize,
    /// Sample counter of the first pair.
    pub first_sample: u32,
    /// Samples the device counter skipped since the previous block.
    pub lost: u64,
    /// Baseband gain reduction stamped in the last packet.
    pub gr_db: u8,
}

/// The streaming half. Keeps `XFERS_IN_FLIGHT` bulk transfers queued.
pub struct Rx {
    ep: Endpoint<Bulk, In>,
    format: Arc<AtomicU8>,
    stats: Arc<Stats>,
    next: Option<u32>,
}

impl Rx {
    fn new(mut ep: Endpoint<Bulk, In>, format: Arc<AtomicU8>, stats: Arc<Stats>) -> Self {
        while ep.pending() < XFERS_IN_FLIGHT {
            let b = ep.allocate(XFER_LEN);
            ep.submit(b);
        }
        Self {
            ep,
            format,
            stats,
            next: None,
        }
    }

    /// Wait for the next completed transfer and append its samples to `out`
    /// as interleaved I/Q int16 (full-scale, like the official API).
    pub fn read(&mut self, out: &mut Vec<i16>, timeout: Duration) -> Result<Block> {
        let c = self
            .ep
            .wait_next_complete(timeout)
            .ok_or(Error::NotStreaming)?;
        let mut blk = Block::default();
        let res = c.status;
        let len = c.actual_len;
        let buf: Buffer = c.buffer;
        if let Err(e) = res {
            self.stats.transfer_errors.fetch_add(1, Ordering::Relaxed);
            self.resubmit(buf);
            return Err(e.into());
        }
        let fmt = fmt_from(self.format.load(Ordering::Acquire));
        let spp = fmt.samples_per_packet();
        for pkt in buf[..len].as_chunks::<{ p::PACKET_LEN }>().0 {
            let h = p::parse_header(pkt);
            if let Some(n) = self.next {
                let gap = h.sample.wrapping_sub(n);
                if gap != 0 {
                    // Large "gaps" are a counter restart after a rate change.
                    if gap < 1 << 24 {
                        blk.lost += u64::from(gap);
                    }
                }
            }
            if blk.samples == 0 {
                blk.first_sample = h.sample;
            }
            self.next = Some(h.sample.wrapping_add(spp));
            blk.gr_db = h.gr_db;
            blk.samples += p::decode_packet(fmt, pkt, out);
            self.stats.packets.fetch_add(1, Ordering::Relaxed);
        }
        self.stats
            .lost_samples
            .fetch_add(blk.lost, Ordering::Relaxed);
        self.resubmit(buf);
        Ok(blk)
    }

    fn resubmit(&mut self, mut buf: Buffer) {
        buf.clear();
        buf.set_requested_len(XFER_LEN);
        self.ep.submit(buf);
    }
}
