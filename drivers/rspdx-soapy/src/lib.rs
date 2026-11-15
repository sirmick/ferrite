#![allow(non_snake_case)] // crate name is the SoapySDR module convention (librspdxSupport.so)
//! SoapySDR module for the open RSPdx driver.
//!
//! The SoapySDR `Device` subclass and registration live in
//! `soapy/RspdxDevice.cpp` (compiled by build.rs, linked whole-archive);
//! it calls the small C ABI below. Rust owns the device, the stream and the
//! receive DSP (DC/IQ correction, AGC, HDR down-conversion).
//!
//! Locking: `rx` before `dev`, never the reverse.

#![allow(clippy::missing_safety_doc)]

mod dsp;

use std::cell::RefCell;
use std::ffi::{c_char, c_int, CStr, CString};
use std::sync::Mutex;
use std::time::Duration;

use rspdx::{Antenna, Bandwidth, LoMode, RspDx, Rx};

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

fn set_err(e: impl std::fmt::Display) {
    let msg = CString::new(e.to_string()).unwrap_or_default();
    LAST_ERROR.with(|l| *l.borrow_mut() = msg);
}

fn ok(r: rspdx::Result<()>) -> c_int {
    match r {
        Ok(()) => 0,
        Err(e) => {
            set_err(e);
            -1
        }
    }
}

struct RxSide {
    rx: Option<Rx>,
    raw: Vec<i16>,
    buf: Vec<f32>,
    pos: usize,
    lost_pending: bool,
    corr: dsp::Corrector,
    ddc: dsp::HdrDdc,
    agc: dsp::Agc,
}

pub struct Handle {
    rx: Mutex<RxSide>,
    dev: Mutex<RspDx>,
}

// Flags for rspdx_set_flag / rspdx_flag.
const F_FM_NOTCH: c_int = 0;
const F_DAB_NOTCH: c_int = 1;
const F_BIAS_T: c_int = 2;
const F_HDR: c_int = 3;
const F_DC: c_int = 4;
const F_IQ: c_int = 5;
const F_AGC: c_int = 6;

#[unsafe(no_mangle)]
pub extern "C" fn rspdx_last_error() -> *const c_char {
    LAST_ERROR.with(|l| l.borrow().as_ptr())
}

/// Newline-separated serials of attached RSPdx units into `buf`; returns the count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_list(buf: *mut c_char, len: usize) -> c_int {
    let list = match rspdx::list() {
        Ok(l) => l,
        Err(e) => {
            set_err(e);
            return -1;
        }
    };
    let joined: String = list
        .iter()
        .map(|(_, _, s)| s.clone().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    if !buf.is_null() && len > 0 {
        let n = joined.len().min(len - 1);
        unsafe {
            std::ptr::copy_nonoverlapping(joined.as_ptr().cast::<c_char>(), buf, n);
            *buf.add(n) = 0;
        }
    }
    c_int::try_from(list.len()).unwrap_or(c_int::MAX)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_open(serial: *const c_char) -> *mut Handle {
    let serial = if serial.is_null() {
        None
    } else {
        unsafe { CStr::from_ptr(serial) }
            .to_str()
            .ok()
            .filter(|s| !s.is_empty())
    };
    match RspDx::open(serial) {
        Ok(dev) => Box::into_raw(Box::new(Handle {
            rx: Mutex::new(RxSide {
                rx: None,
                raw: Vec::with_capacity(1 << 17),
                buf: Vec::with_capacity(1 << 18),
                pos: 0,
                lost_pending: false,
                corr: dsp::Corrector::new(),
                ddc: dsp::HdrDdc::new(),
                agc: dsp::Agc::new(),
            }),
            dev: Mutex::new(dev),
        })),
        Err(e) => {
            set_err(e);
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_close(h: *mut Handle) {
    if !h.is_null() {
        unsafe { rspdx_stop(h) };
        drop(unsafe { Box::from_raw(h) });
    }
}

fn with_dev<T>(h: *mut Handle, f: impl FnOnce(&mut RspDx) -> T) -> T {
    let h = unsafe { &*h };
    let mut d = h
        .dev
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut d)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_serial(h: *mut Handle, buf: *mut c_char, len: usize) {
    let s = with_dev(h, |d| d.serial().to_string());
    if !buf.is_null() && len > 0 {
        let n = s.len().min(len - 1);
        unsafe {
            std::ptr::copy_nonoverlapping(s.as_ptr().cast::<c_char>(), buf, n);
            *buf.add(n) = 0;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_start(h: *mut Handle) -> c_int {
    let hh = unsafe { &*h };
    let mut r = hh
        .rx
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if r.rx.is_some() {
        return 0;
    }
    let res = with_dev(h, |d| {
        let cfg = *d.config();
        d.start(cfg)
    });
    match res {
        Ok(rx) => {
            r.rx = Some(rx);
            r.buf.clear();
            r.pos = 0;
            0
        }
        Err(e) => {
            set_err(e);
            -1
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_stop(h: *mut Handle) -> c_int {
    let hh = unsafe { &*h };
    let mut r = hh
        .rx
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // STOP the device before cancelling the queued bulk transfers: yanking
    // them while it is still streaming wedges the firmware (EPROTO until a
    // USB reset).
    let res = with_dev(h, RspDx::stop);
    r.rx = None;
    r.buf.clear();
    r.pos = 0;
    ok(res)
}

/// Pull up to `max_pairs` IQ pairs (interleaved f32, full scale 1.0, int16/32768
/// like SoapySDRPlay3). Returns pairs, -1 timeout, -2 error, -3 overflow (once
/// per gap; the next call delivers data).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_read_cf32(
    h: *mut Handle,
    out: *mut f32,
    max_pairs: usize,
    timeout_us: i64,
) -> i64 {
    let hh = unsafe { &*h };
    let mut guard = hh
        .rx
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let r = &mut *guard;
    if r.pos >= r.buf.len() {
        if r.lost_pending {
            r.lost_pending = false;
            return -3;
        }
        let Some(rx) = r.rx.as_mut() else {
            // Not an error: clients (ferrite's reader during a source
            // restart) poll across deactivate/activate. Answer like
            // SoapySDRPlay3 does — a timeout.
            drop(guard);
            std::thread::sleep(Duration::from_micros(
                u64::try_from(timeout_us.clamp(0, 100_000)).unwrap_or(0),
            ));
            return -1;
        };
        r.raw.clear();
        let timeout = Duration::from_micros(u64::try_from(timeout_us.max(1000)).unwrap_or(1000));
        let blk = match rx.read(&mut r.raw, timeout) {
            Ok(b) => b,
            Err(rspdx::Error::NotStreaming) => return -1,
            Err(e) => {
                set_err(e);
                return -2;
            }
        };
        r.buf.clear();
        r.buf.extend(r.raw.iter().map(|&v| f32::from(v) / 32768.0));
        r.pos = 0;
        let (freq, fs, bw, hdr, gr) = with_dev(h, |d| {
            let c = d.config();
            (
                c.freq_hz,
                d.actual_sample_rate(),
                c.bandwidth.map_or_else(
                    || Bandwidth::for_sample_rate(c.sample_rate_hz).hz(),
                    Bandwidth::hz,
                ),
                c.hdr && c.freq_hz < 2e6,
                c.gr_db,
            )
        });
        if hdr {
            r.ddc.process(&mut r.buf, freq, fs, bw.min(1.7e6));
        } else {
            r.corr.process(&mut r.buf);
        }
        if let Some(next) = r.agc.update(&r.buf, fs, gr) {
            let _ = with_dev(h, |d| {
                let lna = d.config().lna_state;
                d.set_gain(lna, next)
            });
        }
        if blk.lost > 0 {
            r.lost_pending = true;
        }
    }
    let avail = (r.buf.len() - r.pos) / 2;
    let n = avail.min(max_pairs);
    unsafe { std::ptr::copy_nonoverlapping(r.buf.as_ptr().add(r.pos), out, n * 2) };
    r.pos += n * 2;
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// As `rspdx_read_cf32`, as int16 (the processed stream, clipped).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_read_cs16(
    h: *mut Handle,
    out: *mut i16,
    max_pairs: usize,
    timeout_us: i64,
) -> i64 {
    let mut tmp = vec![0f32; max_pairs * 2];
    let n = unsafe { rspdx_read_cf32(h, tmp.as_mut_ptr(), max_pairs, timeout_us) };
    if n > 0 {
        for (i, v) in tmp[..usize::try_from(n).unwrap_or(0) * 2]
            .iter()
            .enumerate()
        {
            unsafe { *out.add(i) = (v * 32768.0).round().clamp(-32768.0, 32767.0) as i16 };
        }
    }
    n
}

// ---- settings ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_set_frequency(h: *mut Handle, hz: f64) -> c_int {
    ok(with_dev(h, |d| d.set_frequency(hz)))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_frequency(h: *mut Handle) -> f64 {
    with_dev(h, |d| d.config().freq_hz)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_set_sample_rate(h: *mut Handle, hz: f64) -> c_int {
    ok(with_dev(h, |d| d.set_sample_rate(hz)))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_sample_rate(h: *mut Handle) -> f64 {
    with_dev(h, |d| d.actual_sample_rate())
}

/// `hz == 0` = auto (widest that fits the rate); otherwise the widest filter <= hz.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_set_bandwidth(h: *mut Handle, hz: f64) -> c_int {
    let bw = (hz > 0.0).then(|| Bandwidth::for_sample_rate(hz));
    ok(with_dev(h, |d| d.set_bandwidth(bw)))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_bandwidth(h: *mut Handle) -> f64 {
    with_dev(h, |d| {
        let c = d.config();
        c.bandwidth
            .unwrap_or_else(|| Bandwidth::for_sample_rate(c.sample_rate_hz))
            .hz()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_set_lna(h: *mut Handle, state: c_int) -> c_int {
    ok(with_dev(h, |d| {
        let max = c_int::try_from(d.lna_states()).unwrap_or(1) - 1;
        let s = u8::try_from(state.clamp(0, max)).unwrap_or(0);
        let gr = d.config().gr_db;
        d.set_gain(s, gr)
    }))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_lna(h: *mut Handle) -> c_int {
    with_dev(h, |d| c_int::from(d.config().lna_state))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_lna_states(h: *mut Handle) -> c_int {
    with_dev(h, |d| c_int::try_from(d.lna_states()).unwrap_or(0))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_set_ifgr(h: *mut Handle, db: c_int) -> c_int {
    ok(with_dev(h, |d| {
        let lna = d.config().lna_state;
        d.set_gain(lna, u8::try_from(db.clamp(20, 59)).unwrap_or(40))
    }))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_ifgr(h: *mut Handle) -> c_int {
    with_dev(h, |d| c_int::from(d.config().gr_db))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_set_antenna(h: *mut Handle, ant: c_int) -> c_int {
    ok(with_dev(h, |d| {
        let mut fe = d.config().front_end;
        fe.antenna = match ant {
            1 => Antenna::B,
            2 => Antenna::C,
            _ => Antenna::A,
        };
        d.set_front_end(fe)
    }))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_antenna(h: *mut Handle) -> c_int {
    with_dev(h, |d| match d.config().front_end.antenna {
        Antenna::A => 0,
        Antenna::B => 1,
        Antenna::C => 2,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_set_flag(h: *mut Handle, flag: c_int, on: c_int) -> c_int {
    let on = on != 0;
    match flag {
        F_DC | F_IQ | F_AGC => {
            let hh = unsafe { &*h };
            let mut r = hh
                .rx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match flag {
                F_DC => r.corr.dc = on,
                F_IQ => r.corr.iq_corr = on,
                _ => r.agc.enabled = on,
            }
            0
        }
        F_HDR => ok(with_dev(h, |d| d.set_hdr(on))),
        _ => ok(with_dev(h, |d| {
            let mut fe = d.config().front_end;
            match flag {
                F_FM_NOTCH => fe.fm_notch = on,
                F_DAB_NOTCH => fe.dab_notch = on,
                F_BIAS_T => fe.bias_t = on,
                _ => {}
            }
            d.set_front_end(fe)
        })),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_flag(h: *mut Handle, flag: c_int) -> c_int {
    match flag {
        F_DC | F_IQ | F_AGC => {
            let hh = unsafe { &*h };
            let r = hh
                .rx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            c_int::from(match flag {
                F_DC => r.corr.dc,
                F_IQ => r.corr.iq_corr,
                _ => r.agc.enabled,
            })
        }
        _ => with_dev(h, |d| {
            let c = d.config();
            c_int::from(match flag {
                F_FM_NOTCH => c.front_end.fm_notch,
                F_DAB_NOTCH => c.front_end.dab_notch,
                F_BIAS_T => c.front_end.bias_t,
                F_HDR => c.hdr,
                _ => false,
            })
        }),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_set_agc_setpoint(h: *mut Handle, dbfs: c_int) {
    let hh = unsafe { &*h };
    let mut r = hh
        .rx
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    #[allow(clippy::cast_precision_loss)]
    {
        r.agc.setpoint_dbfs = dbfs as f32;
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_agc_setpoint(h: *mut Handle) -> c_int {
    let hh = unsafe { &*h };
    let r = hh
        .rx
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    r.agc.setpoint_dbfs.round() as c_int
}

/// 0 = auto, 1 = 120 MHz, 2 = 144 MHz, 3 = 168 MHz.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_set_lo_mode(h: *mut Handle, mode: c_int) -> c_int {
    let lo = match mode {
        1 => LoMode::Mhz120,
        2 => LoMode::Mhz144,
        3 => LoMode::Mhz168,
        _ => LoMode::Auto,
    };
    ok(with_dev(h, |d| d.set_lo_mode(lo)))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_lo_mode(h: *mut Handle) -> c_int {
    with_dev(h, |d| match d.config().lo_mode {
        LoMode::Auto => 0,
        LoMode::Mhz120 => 1,
        LoMode::Mhz144 => 2,
        LoMode::Mhz168 => 3,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_set_ppm(h: *mut Handle, ppm: f64) -> c_int {
    ok(with_dev(h, |d| d.set_ppm(ppm)))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rspdx_ppm(h: *mut Handle) -> f64 {
    with_dev(h, |d| d.config().ppm)
}
