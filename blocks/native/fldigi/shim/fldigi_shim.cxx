// fldigi_shim.cxx — the single C++ shim that satisfies fldigi's
// link-time coupling for headless RX-only decode.
//
// It provides, in one place:
//   * the C ABI (fldigi_modem_create/rx/set_param/destroy) the Rust
//     crate's src/lib.rs declares;
//   * the global state fldigi expects (active_modem, trx_state,
//     progdefaults, progStatus, wf, …);
//   * implementations of fldigi's output sinks (put_rx_char,
//     put_status, set_scope, …) routed to the registered callbacks.
//
// The runtime is single-threaded and drives one modem per block, so
// there is no locking — `g_active` names the modem whose rx_process()
// is currently running, set around each fldigi_modem_rx call.

#include "configuration.h"   // vendored: struct configuration + CONFIG_LIST
#include "status.h"          // vendored: struct status
#include "globals.h"         // vendored: state_t, trx_mode, mode_info
#include "modem.h"           // vendored: class modem (+ static members)
#include "rtty.h"            // vendored: class rtty
#include "cw.h"              // vendored: class cw
#include "psk.h"             // vendored: class psk
#include "mt63.h"            // vendored: class mt63
#include "throb.h"           // vendored: class throb
#include "dominoex.h"        // vendored: class dominoex
#include "olivia.h"          // vendored: class olivia
#include "contestia.h"       // vendored: class contestia
#include "navtex.h"          // vendored: class navtex
#include "rsid.h"            // vendored: class cRsId (auto mode-ID)
#include "ptt.h"             // shim
#include "winkeyer.h"        // shim
#include "nanoIO.h"          // shim
#include "KYkeying.h"        // shim
#include "ICOMkeying.h"      // shim
#include "YAESUkeying.h"     // shim
#include "view_cw.h"         // shim
#include "waterfall.h"       // shim
#include "digiscope.h"       // shim
#include "audio_alert.h"     // shim
#include "test_signal.h"     // shim
#include "synop.h"           // shim
#include "debug.h"           // shim
#include "fl_digi.h"         // shim: declares the sinks we define below

#include <string>
#include <vector>
#include <cstdarg>
#include <cstring>

// ---------------------------------------------------------------------
// progdefaults, initialised with fldigi's own defaults. This is the
// exact mechanism from misc/configuration.cxx: redefine ELEM_ to emit
// each field's default value, then aggregate-init from CONFIG_LIST.
// ---------------------------------------------------------------------
#define ELEM_PROGDEFAULTS(type_, var_, tag_, doc_, ...) __VA_ARGS__,
#undef  ELEM_
#define ELEM_ ELEM_PROGDEFAULTS
configuration progdefaults = { CONFIG_LIST };

// ---------------------------------------------------------------------
// Generic config passthrough. Instead of a hand-maintained allowlist of
// "this key sets that progdefaults field", re-expand the same
// CONFIG_LIST X-macro to dispatch a fldigi TAG string ("RTTYSHIFT",
// "OLIVIATONES", "PSKSWEETSPOT", …) straight into its progdefaults
// field. Numeric fields (bool/int/double/…) take the value; non-scalar
// fields (std::string, RGB, containers) are not host-tunable from a
// double and no-op via the template fallback. This is the single seam
// the per-mode blocks forward their typed params through — no second
// list to keep in sync.
// ---------------------------------------------------------------------
template <class T> static inline void cfg_assign(T &, double) {} // string/RGB/… : ignore
static inline void cfg_assign(bool &f, double v) { f = (v != 0.0); }
static inline void cfg_assign(int &f, double v) { f = (int)v; }
static inline void cfg_assign(unsigned &f, double v) { f = (unsigned)v; }
static inline void cfg_assign(short &f, double v) { f = (short)v; }
static inline void cfg_assign(long &f, double v) { f = (long)v; }
static inline void cfg_assign(float &f, double v) { f = (float)v; }
static inline void cfg_assign(double &f, double v) { f = v; }

// Returns true if `tag` matched a known fldigi config field.
static bool shim_set_config(const char *tag, double v) {
#define ELEM_SETCFG(type_, var_, tag_, doc_, ...)                                                  \
	if (std::strcmp(tag, tag_) == 0) {                                                             \
		cfg_assign(progdefaults.var_, v);                                                          \
		return true;                                                                              \
	}
#undef ELEM_
#define ELEM_ ELEM_SETCFG
	CONFIG_LIST
#undef ELEM_
	return false;
}

// ---------------------------------------------------------------------
// Globals fldigi links against. progStatus value-inited (zeros PODs,
// empties strings); RTTY-relevant fields set in create().
// ---------------------------------------------------------------------
status        progStatus = status();
modem        *active_modem = 0;
state_t       trx_state = STATE_RX;
bool          bHistory = false;
bool          bHighSpeed = false;
bool          rx_only = true;
SoundBase    *RXscard = 0;
SoundBase    *TXscard = 0;
// wf is dereferenced unconditionally on the rx path (Carrier/Reverse/
// USB/powerDensity). Point at a static no-op waterfall, never null.
static waterfall s_wf;
waterfall    *wf = &s_wf;
RGB           palette[9] = {};
RGBI          mag2RGBI[256] = {};
cAudioAlerts *audio_alert = 0;
test_signal_dialog *test_signal_window = 0;
debug::level_e debug::level = debug::INFO_LEVEL;
unsigned int   debug::mask = 0;
std::string    HomeDir, PskMailDir;
std::string    scDevice[2];

// NB: modem::frequency / tx_frequency / freqlock / tx_sample_count /
// tx_sample_rate / XMLRPC_CPS_TEST are defined by vendored modem.cxx —
// do not redefine here (duplicate-symbol at link).

// ---------------------------------------------------------------------
// Pull/drain bridge. fldigi's output sinks append into the active
// modem's internal buffers; the host *drains* them via the ABI after
// each rx. No callbacks: a callback's function pointer is callable
// across the native static link but NOT across the two separate wasm
// modules of the Emscripten bridge (distinct tables/memories). Pull is
// the one shape that works identically native and bridged, and it
// mirrors what the Rust wrapper already did (accumulate → take_*).
// ---------------------------------------------------------------------
namespace {
struct Bridge {
	modem *m = 0;
	std::string text;            // decoded chars (put_rx_char)
	std::string status;          // status lines, '\n'-joined
	std::vector<float> scope;    // most recent scope frame
	int scope_mode = 0;          // fldigi Digiscope::scope_mode
	cRsId *rsid_det = 0;         // RSID detector, when progdefaults.rsid
	std::string rsid;            // detected mode ids, '\n'-joined
};
Bridge *g_active = 0;
std::vector<double> g_rxbuf;
} // namespace

// ---------------------------------------------------------------------
// fldigi output sinks (declared in shim/fl_digi.h).
// ---------------------------------------------------------------------
void put_rx_char(unsigned int data, int /*style*/) {
	if (!g_active) return;
	// fldigi emits already-decoded code points; modem text is 7/8-bit.
	// Encode UTF-8 so the Rust side gets valid str (matches the old
	// callback's char::from_u32 path).
	unsigned int c = data;
	if (c < 0x80) {
		g_active->text.push_back((char)c);
	} else if (c < 0x800) {
		g_active->text.push_back((char)(0xC0 | (c >> 6)));
		g_active->text.push_back((char)(0x80 | (c & 0x3F)));
	} else {
		g_active->text.push_back((char)(0xE0 | (c >> 12)));
		g_active->text.push_back((char)(0x80 | ((c >> 6) & 0x3F)));
		g_active->text.push_back((char)(0x80 | (c & 0x3F)));
	}
}
static void append_status(const char *msg) {
	if (g_active && msg && *msg) {
		g_active->status.append(msg);
		g_active->status.push_back('\n');
	}
}
void put_status(const char *msg, double, status_timeout)  { append_status(msg); }
void put_Status1(const char *msg, double, status_timeout) { append_status(msg); }
void put_Status2(const char *, double, status_timeout) {}
void put_MODEstatus(const char *, ...) {}
void put_MODEstatus(trx_mode) {}
void put_freq(double) {}
void set_metric(double) {}
void set_scope(double *data, int len, bool) {
	if (g_active && data && len > 0)
		g_active->scope.assign(data, data + len);  // keep latest frame
}
void set_scope_mode(int md) {
	if (g_active) g_active->scope_mode = md;
}
void set_zdata(cmplx *, int) {}
void do_qsy(bool) {}

// TX char queue + TX/rig glue: RX-only never invokes these (rtty's
// transmit path), but the unit must link. Globals fldigi expects.
int  get_tx_char() { return GET_TX_CHAR_NODATA; }
void put_echo_char(unsigned int, int) {}
void start_deadman() {}
void stop_deadman() {}
int  flrig_get_baud() { return 0; }
int  flrig_get_idles() { return 0; }
int  flrig_get_stopbits() { return 0; }
void flrig_fskio_send_text(std::string) {}
void WKFSK_send_char(int) {}
void nano_send_char(int) {}
void Nav_send_char(int) {}
bool use_Nav = false;
Cserial rigio;
static _shim_window s_dlgViewer;
_shim_window *dlgViewer = &s_dlgViewer;  // rtty.cxx derefs unconditionally
bool mailserver = false;
bool mailclient = false;
void set_phase(double, double, bool) {}
void set_video(double *, int, bool) {}
void put_sec_char(char) {}  // secondary channel — primary decode via put_rx_char
void start_tx() {}          // navtex TX path — never reached RX-only
void put_Bandwidth(int) {}
void center_rxfilt_at_track() {}
void pskmail_notify_s2n(double, double, double) {}
static _shim_valuator s_noiseDB, s_btnNoiseOn;
_shim_valuator *noiseDB = &s_noiseDB;
_shim_valuator *btnNoiseOn = &s_btnNoiseOn;
void trx_xmit_wfall_queue(int, const double *, size_t) {}

// fldigi defines MilliSleep/NanoSleep in main.cxx (not vendored).
// util.h declares them inside `extern "C"`, so match that linkage.
// Real impls — rtty/fsk TX timing uses them; correct if ever reached.
#include <ctime>
extern "C" void MilliSleep(long msecs) {
	if (msecs <= 0) return;
	struct timespec ts;
	ts.tv_sec  = msecs / 1000;
	ts.tv_nsec = (msecs % 1000) * 1000000L;
	nanosleep(&ts, 0);
}
extern "C" void NanoSleep(double msecs) {
	if (msecs <= 0) return;
	struct timespec ts;
	ts.tv_sec  = (time_t)(msecs / 1000.0);
	ts.tv_nsec = (long)((msecs - ts.tv_sec * 1000.0) * 1000000.0);
	nanosleep(&ts, 0);
}

// synop shim statics (declared in shim/synop.h).
const synop_callback *synop::ptr_callback = 0;
bool synop::m_test_mode = false;

// fldigi's global modem-pointer registry (modem.h `extern modem *x;`).
// fldigi defines these in its mode-init code we don't vendor; modem.cxx
// references them. RX-only never dereferences any but `active_modem`,
// so null definitions satisfy the link.
// (modem registry: all 172 `extern modem *x;` are defined by
// vendored modem.cxx itself — nothing to define here.)

// CW (Morse) TX-keying glue: cw.cxx links these on its transmit path
// (WinKeyer / nanoIO / rig keyers / PTT / multi-channel viewer). RX-
// only decode never reaches them — no-op definitions satisfy the link.
static PTT s_push2talk;
PTT *push2talk = &s_push2talk;
view_cw viewcw;
bool use_nanoIO = false;
bool nanoIO_isCW = false;
bool WK_online = false;
bool use_KYkeyer = false;   int KYwpm = 22;
bool use_ICOMkeyer = false; int ICOMwpm = 22;
bool use_FTkeyer = false;   int FTwpm = 22;
int  WK_send_char(int) { return 0; }
void WK_set_wpm() {}
void WK_set_comp() {}
void WK_reset_timing() {}
void set_nanoCW() {}
// nano_send_char(int) already defined above (RTTY-era stub).
void nano_sendString(const std::string &) {}
void nano_PTT(int) {}
void set_nanoWPM(int) {}
void set_nano_dash2dot(float) {}
void set_KYkeyer() {}    void KYkeyer_send_char(int) {}
void set_ICOMkeyer() {}  void ICOMkeyer_send_char(int) {}
void set_FTkeyer() {}    void FTkeyer_send_char(int) {}

// CW display / scope / flrig / timer glue (decl in shim/fl_digi.h).
void put_cwRcvWPM(double) {}
void set_scope_xaxis_1(double) {}
void set_CWwpm() {}
void flrig_cwio_send_text(std::string) {}
unsigned long zmsec() { return 0; }
static _shim_valuator s_cwwid;
_shim_valuator *btn_cw_dtr_calibrate = &s_cwwid;
_shim_valuator *cwio_test_result = &s_cwwid;
_shim_valuator *out_CATkeying_compensation = &s_cwwid;
_shim_valuator *out_CATkeying_test_result = &s_cwwid;
_shim_valuator *cntCW_WPM = &s_cwwid;
_shim_valuator *sldrCWxmtWPM = &s_cwwid;
_shim_valuator *cntr_nanoCW_WPM = &s_cwwid;
_shim_valuator *btn_imd_on = &s_cwwid;
_shim_valuator *xmtimd = &s_cwwid;

// RSID's KISS/data-io branch is dead headless — stub the two symbols
// it references directly (the rest of that path is REQ()-nooped).
int data_io_enabled = 0; // DISABLED_IO (data_io.h enum)
bool bcast_rsid_kiss_frame(int, int, int, int, int) { return false; }

// ---------------------------------------------------------------------
// RSID detected trx_mode -> our make_modem id string (the inverse of
// make_modem, restricted to the modes we ship blocks for). Returns 0
// for modes we don't support, so an out-of-scope RSID is ignored.
// ---------------------------------------------------------------------
static const char *mode_to_shim_id(int m) {
	switch (m) {
	case MODE_RTTY:           return "rtty45";
	case MODE_CW:             return "cw";
	case MODE_PSK31:          return "psk31";
	case MODE_PSK63:          return "psk63";
	case MODE_PSK125:         return "psk125";
	case MODE_MT63_500S:      return "mt63-500S";
	case MODE_MT63_500L:      return "mt63-500L";
	case MODE_MT63_1000S:     return "mt63-1000S";
	case MODE_MT63_1000L:     return "mt63-1000L";
	case MODE_MT63_2000S:     return "mt63-2000S";
	case MODE_MT63_2000L:     return "mt63-2000L";
	case MODE_THROB1:         return "throb1";
	case MODE_THROB2:         return "throb2";
	case MODE_THROB4:         return "throb4";
	case MODE_THROBX1:        return "throbx1";
	case MODE_THROBX2:        return "throbx2";
	case MODE_THROBX4:        return "throbx4";
	case MODE_DOMINOEX4:      return "dominoex4";
	case MODE_DOMINOEX8:      return "dominoex8";
	case MODE_DOMINOEX11:     return "dominoex11";
	case MODE_DOMINOEX16:     return "dominoex16";
	case MODE_DOMINOEX22:     return "dominoex22";
	case MODE_DOMINOEX44:     return "dominoex44";
	case MODE_OLIVIA:         return "olivia";
	case MODE_OLIVIA_8_500:   return "olivia-8-500";
	case MODE_OLIVIA_16_500:  return "olivia-16-500";
	case MODE_OLIVIA_32_1000: return "olivia-32-1000";
	case MODE_CONTESTIA:      return "contestia";
	case MODE_CONTESTIA_8_250: return "contestia-8-250";
	case MODE_CONTESTIA_8_500: return "contestia-8-500";
	case MODE_CONTESTIA_16_500: return "contestia-16-500";
	case MODE_NAVTEX:         return "navtex";
	case MODE_SITORB:         return "sitorb";
	default:                  return 0;
	}
}

// Called from rsid.cxx::apply() (the one FERRITE patch there) when a
// valid RSID is decoded. Queue the mapped id for the C ABI to drain;
// the control plane does the actual per-mode-block switch.
void ferrite_rsid_detected(int trx_mode_idx, double /*freq_hz*/) {
	if (!g_active) return;
	const char *id = mode_to_shim_id(trx_mode_idx);
	if (!id) return; // RSID for a mode we don't ship — ignore
	g_active->rsid.append(id);
	g_active->rsid.push_back('\n');
}

// ---------------------------------------------------------------------
// Mode registry: id string -> constructed modem.
// ---------------------------------------------------------------------
static modem *make_modem(const std::string &id) {
	if (id == "rtty" || id == "rtty45" || id == "rtty50" ||
	    id == "rtty75" || id == "rtty100")
		return new rtty(MODE_RTTY);
	if (id == "cw" || id == "morse")
		return new cw();
	if (id == "psk31")  return new psk(MODE_PSK31);
	if (id == "psk63")  return new psk(MODE_PSK63);
	if (id == "psk125") return new psk(MODE_PSK125);
	if (id == "mt63-500S")  return new mt63(MODE_MT63_500S);
	if (id == "mt63-500L")  return new mt63(MODE_MT63_500L);
	if (id == "mt63-1000S") return new mt63(MODE_MT63_1000S);
	if (id == "mt63-1000L") return new mt63(MODE_MT63_1000L);
	if (id == "mt63-2000S") return new mt63(MODE_MT63_2000S);
	if (id == "mt63-2000L") return new mt63(MODE_MT63_2000L);
	if (id == "throb1")  return new throb(MODE_THROB1);
	if (id == "throb2")  return new throb(MODE_THROB2);
	if (id == "throb4")  return new throb(MODE_THROB4);
	if (id == "throbx1") return new throb(MODE_THROBX1);
	if (id == "throbx2") return new throb(MODE_THROBX2);
	if (id == "throbx4") return new throb(MODE_THROBX4);
	if (id == "dominoex4")  return new dominoex(MODE_DOMINOEX4);
	if (id == "dominoex8")  return new dominoex(MODE_DOMINOEX8);
	if (id == "dominoex11") return new dominoex(MODE_DOMINOEX11);
	if (id == "dominoex16") return new dominoex(MODE_DOMINOEX16);
	if (id == "dominoex22") return new dominoex(MODE_DOMINOEX22);
	if (id == "dominoex44") return new dominoex(MODE_DOMINOEX44);
	if (id == "olivia")        return new olivia(MODE_OLIVIA);
	if (id == "olivia-8-500")  return new olivia(MODE_OLIVIA_8_500);
	if (id == "olivia-16-500") return new olivia(MODE_OLIVIA_16_500);
	if (id == "olivia-32-1000") return new olivia(MODE_OLIVIA_32_1000);
	if (id == "contestia")        return new contestia(MODE_CONTESTIA);
	if (id == "contestia-8-250")  return new contestia(MODE_CONTESTIA_8_250);
	if (id == "contestia-8-500")  return new contestia(MODE_CONTESTIA_8_500);
	if (id == "contestia-16-500") return new contestia(MODE_CONTESTIA_16_500);
	if (id == "navtex") return new navtex(MODE_NAVTEX);
	if (id == "sitorb") return new navtex(MODE_SITORB);
	return 0;
}

// ---------------------------------------------------------------------
// C ABI (matches blocks/native/fldigi/src/lib.rs).
// ---------------------------------------------------------------------
struct fldigi_modem { Bridge br; };

extern "C" {

fldigi_modem *fldigi_modem_create(const char *mode, int sample_rate) {
	modem *m = make_modem(mode ? std::string(mode) : std::string());
	if (!m) return 0;

	fldigi_modem *h = new fldigi_modem();
	h->br.m = m;

	g_active = &h->br;
	active_modem = m;
	// The waterfall stub is a process global; a prior modem may have
	// driven its Carrier/Reverse (rx_freq_hz / rtty_reverse). Reset to
	// fldigi defaults BEFORE init()/rx_init() read it, so every modem
	// starts from the same state fldigi would have fresh — no leakage
	// across sequentially-created modems. (USB stays true: SDR norm.)
	if (wf) { wf->Carrier(1000); wf->Reverse(false); }
	m->set_samplerate(sample_rate);
	m->init();
	m->rx_init();
	// RSID is NOT auto-created from the progdefaults global (that would
	// leak across sequentially-created modems, like the waterfall
	// stub). It is a strictly per-handle resource managed by
	// set_param("RECEIVERSID", …) below.
	return h;
}

int fldigi_modem_rx(fldigi_modem *h, const float *audio, int n) {
	if (!h || !audio || n <= 0) return -1;
	g_active = &h->br;
	active_modem = h->br.m;
	g_rxbuf.assign(audio, audio + n);
	int rc = h->br.m->rx_process(g_rxbuf.data(), n);
	// Feed the same audio to RSID; on a hit it calls
	// ferrite_rsid_detected() → h->br.rsid (drained via the ABI).
	if (h->br.rsid_det)
		h->br.rsid_det->receive(audio, (size_t)n);
	return rc;
}

// Drain accumulated decoded text into `out` (up to `cap` bytes);
// returns bytes written and removes them from the buffer. Call until
// it returns < cap (or 0). Same contract for status.
int fldigi_modem_drain_text(fldigi_modem *h, char *out, int cap) {
	if (!h || !out || cap <= 0) return 0;
	std::string &s = h->br.text;
	int n = (int)s.size();
	if (n > cap) n = cap;
	if (n > 0) {
		std::memcpy(out, s.data(), (size_t)n);
		s.erase(0, (size_t)n);
	}
	return n;
}

int fldigi_modem_drain_status(fldigi_modem *h, char *out, int cap) {
	if (!h || !out || cap <= 0) return 0;
	std::string &s = h->br.status;
	int n = (int)s.size();
	if (n > cap) n = cap;
	if (n > 0) {
		std::memcpy(out, s.data(), (size_t)n);
		s.erase(0, (size_t)n);
	}
	return n;
}

// Drain the most recent scope frame: up to `cap` floats into `out`,
// the fldigi Digiscope::scope_mode into `*mode`. Returns float count
// (0 if no new frame). Coalescing to the latest frame is correct for
// a tuning scope. (Phase 3+ frontend widget consumes this.)
int fldigi_modem_drain_scope(fldigi_modem *h, float *out, int cap, int *mode) {
	if (!h || !out || cap <= 0) return 0;
	std::vector<float> &v = h->br.scope;
	if (v.empty()) return 0;
	int n = (int)v.size();
	if (n > cap) n = cap;
	std::memcpy(out, v.data(), (size_t)n * sizeof(float));
	if (mode) *mode = h->br.scope_mode;
	v.clear();
	return n;
}

// Image plane reserved for the visual modes (Phase 3). ABI fixed now
// so native + the Emscripten bridge stay in lockstep; always 0 here.
int fldigi_modem_drain_image(fldigi_modem *, unsigned char *, int,
                             int *, int *) {
	return 0;
}

void fldigi_modem_set_param(fldigi_modem *h, const char *key, double v) {
	if (!h || !key) return;
	std::string k(key);
	// Three keys are NOT plain progdefaults fields — they are runtime /
	// waterfall seams the e2e sample tests proved out. Everything else
	// is a fldigi config TAG and goes through the generic passthrough.
	if (k == "rtty_reverse") {
		// RTTY RX polarity is the waterfall "Rev" toggle, not a
		// progdefault: rtty::rx_process re-derives
		//   reverse = wf->Reverse() ^ !wf->USB()
		// every call (rtty.cxx:648), so progdefaults.rtty_reverse and
		// modem::set_reverse() are both ignored on RX. The stub wf is
		// USB=true, so its Reverse() == effective polarity. Driving it
		// here is exactly what fldigi's UI Rev button does.
		if (wf) wf->Reverse(v != 0.0);
		// DominoEX uses the modem's cached polarity between restarts.
		// The waterfall alone only updates modems that poll it on RX.
		if (h->br.m) h->br.m->set_reverse(v != 0.0);
	}
	else if (k == "afc")          progStatus.afconoff      = (v != 0.0);
	else if (k == "rx_freq_hz") {
		// Headless has no waterfall click and the powerDensity stub
		// returns 0, so RTTY/FSK AFC sig-search can't lock — the host
		// places the modem's RX carrier directly. v<=0 = leave the
		// fldigi default create() already established (the AFC/wide
		// modes need their own acquisition, not a pinned carrier).
		// set_freq overrides the value init() derived; pinning the
		// stub Carrier keeps a later restart() consistent.
		if (v > 0.0 && h->br.m) {
			h->br.m->set_freq(v);
			if (wf) wf->Carrier((int)v);
		}
	}
	else if (k == "RECEIVERSID") {
		// RSID is a per-handle resource (not a global): create/destroy
		// the detector on THIS modem so it never leaks across
		// instances. Still set the progdefaults flag (rsid.cxx reads
		// it on the detection path) via the generic setter.
		shim_set_config(key, v);
		if (v != 0.0) {
			if (!h->br.rsid_det) h->br.rsid_det = new cRsId();
		} else {
			delete h->br.rsid_det;
			h->br.rsid_det = 0;
		}
	}
	else {
		// Generic: `key` is a fldigi config TAG (e.g. "RTTYSHIFT").
		shim_set_config(key, v);
	}
	if (h->br.m) h->br.m->restart();
}

// Drain detected RSID mode ids ('\n'-joined make_modem id strings),
// same contract as fldigi_modem_drain_text. Empty until RSID fires.
int fldigi_modem_drain_rsid(fldigi_modem *h, char *out, int cap) {
	if (!h || !out || cap <= 0) return 0;
	std::string &s = h->br.rsid;
	int n = (int)s.size();
	if (n > cap) n = cap;
	if (n > 0) {
		std::memcpy(out, s.data(), (size_t)n);
		s.erase(0, (size_t)n);
	}
	return n;
}

// TEST-ONLY: queue an RSID detection exactly as ferrite_rsid_detected
// would (the same string a real cRsId hit appends). Lets e2e tests
// exercise our detection→take_rsid→FldigiAuto switch→decode path
// without reproducing fldigi's (upstream-tested) Reed-Solomon encoder.
// Not used by any production path.
void fldigi_modem_inject_rsid(fldigi_modem *h, const char *id) {
	if (!h || !id || !*id) return;
	h->br.rsid.append(id);
	h->br.rsid.push_back('\n');
}

void fldigi_modem_destroy(fldigi_modem *h) {
	if (!h) return;
	if (g_active == &h->br) g_active = 0;
	if (active_modem == h->br.m) active_modem = 0;
	delete h->br.rsid_det;
	delete h->br.m;
	delete h;
}

} // extern "C"
