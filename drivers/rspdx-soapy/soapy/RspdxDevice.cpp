// SoapySDR front for the open RSPdx driver (Rust, see ../src/lib.rs).
//
// Interface mirrors SoapySDRPlay3 so existing clients keep working: gain
// elements IFGR (20..59 dB reduction) and RFGR (LNA state), antennas
// "Antenna A/B/C", settings rfnotch_ctrl / dabnotch_ctrl / biasT_ctrl /
// hdr_ctrl / rfgain_sel / iqcorr_ctrl / agc_setpoint, plus lo_mode.

#include <SoapySDR/Device.hpp>
#include <SoapySDR/Formats.hpp>
#include <SoapySDR/Logger.hpp>
#include <SoapySDR/Registry.hpp>

#include <cstdint>
#include <cstring>
#include <mutex>
#include <sstream>
#include <stdexcept>
#include <thread>
#include <chrono>
#include <algorithm>

extern "C" {
struct rspdx_handle;
const char *rspdx_last_error(void);
int rspdx_list(char *buf, size_t len);
rspdx_handle *rspdx_open(const char *serial);
void rspdx_close(rspdx_handle *);
void rspdx_serial(rspdx_handle *, char *buf, size_t len);
int rspdx_start(rspdx_handle *);
int rspdx_stop(rspdx_handle *);
int64_t rspdx_read_cf32(rspdx_handle *, float *out, size_t max_pairs, int64_t timeout_us);
int64_t rspdx_read_cs16(rspdx_handle *, int16_t *out, size_t max_pairs, int64_t timeout_us);
int rspdx_set_frequency(rspdx_handle *, double);
double rspdx_frequency(rspdx_handle *);
int rspdx_set_sample_rate(rspdx_handle *, double);
double rspdx_sample_rate(rspdx_handle *);
int rspdx_set_bandwidth(rspdx_handle *, double);
double rspdx_bandwidth(rspdx_handle *);
int rspdx_set_lna(rspdx_handle *, int);
int rspdx_lna(rspdx_handle *);
int rspdx_lna_states(rspdx_handle *);
int rspdx_set_ifgr(rspdx_handle *, int);
int rspdx_ifgr(rspdx_handle *);
int rspdx_set_antenna(rspdx_handle *, int);
int rspdx_antenna(rspdx_handle *);
int rspdx_set_flag(rspdx_handle *, int flag, int on);
int rspdx_flag(rspdx_handle *, int flag);
void rspdx_set_agc_setpoint(rspdx_handle *, int);
int rspdx_agc_setpoint(rspdx_handle *);
int rspdx_set_lo_mode(rspdx_handle *, int);
int rspdx_lo_mode(rspdx_handle *);
int rspdx_set_ppm(rspdx_handle *, double);
double rspdx_ppm(rspdx_handle *);
}

namespace {

enum Flag { FM_NOTCH = 0, DAB_NOTCH = 1, BIAS_T = 2, HDR = 3, DC = 4, IQ = 5, AGC = 6 };

void check(int rc, const char *what)
{
    if (rc != 0) SoapySDR::logf(SOAPY_SDR_WARNING, "rspdx: %s: %s", what, rspdx_last_error());
}

bool truthy(const std::string &v) { return v == "true" || v == "1"; }

const char *LO_MODES[] = {"auto", "120", "144", "168"};

class RspdxDevice : public SoapySDR::Device
{
public:
    explicit RspdxDevice(const SoapySDR::Kwargs &args)
    {
        auto it = args.find("serial");
        h_ = rspdx_open(it == args.end() ? nullptr : it->second.c_str());
        if (!h_) throw std::runtime_error(std::string("rspdx open: ") + rspdx_last_error());
        char buf[64];
        rspdx_serial(h_, buf, sizeof buf);
        serial_ = buf;
        for (const auto &kv : args)
        {
            if (kv.first != "driver" && kv.first != "serial" && kv.first != "label") writeSetting(kv.first, kv.second);
        }
    }

    ~RspdxDevice() override { rspdx_close(h_); }

    // ---- identification ----
    std::string getDriverKey() const override { return "rspdx"; }
    std::string getHardwareKey() const override { return "RSPdx"; }
    SoapySDR::Kwargs getHardwareInfo() const override
    {
        return {{"serial", serial_}, {"driver", "rspdx (open, reverse-engineered)"}};
    }
    size_t getNumChannels(const int dir) const override { return dir == SOAPY_SDR_RX ? 1 : 0; }

    // ---- stream ----
    std::vector<std::string> getStreamFormats(const int, const size_t) const override
    {
        return {SOAPY_SDR_CF32, SOAPY_SDR_CS16};
    }
    std::string getNativeStreamFormat(const int, const size_t, double &fullScale) const override
    {
        fullScale = 32767;
        return SOAPY_SDR_CS16;
    }
    // Each setupStream gets its own handle. SoapySDR caches Device::make()
    // by args, so a client that restarts its source (ferrite does) sets up
    // a second stream on this same object before closing the first; only
    // the active handle may start/stop the hardware.
    struct StreamHandle
    {
        bool cf32;
    };

    SoapySDR::Stream *setupStream(const int dir, const std::string &format, const std::vector<size_t> &channels,
                                  const SoapySDR::Kwargs &) override
    {
        if (dir != SOAPY_SDR_RX) throw std::runtime_error("rspdx: RX only");
        if (channels.size() > 1 || (!channels.empty() && channels[0] != 0)) throw std::runtime_error("rspdx: one channel");
        bool cf32;
        if (format == SOAPY_SDR_CF32) cf32 = true;
        else if (format == SOAPY_SDR_CS16) cf32 = false;
        else throw std::runtime_error("rspdx: format " + format + " unsupported (CF32, CS16)");
        return reinterpret_cast<SoapySDR::Stream *>(new StreamHandle{cf32});
    }
    void closeStream(SoapySDR::Stream *stream) override
    {
        auto *s = reinterpret_cast<StreamHandle *>(stream);
        {
            std::lock_guard<std::mutex> lock(stream_mutex_);
            if (active_ == s)
            {
                rspdx_stop(h_);
                active_ = nullptr;
            }
        }
        delete s;
    }
    size_t getStreamMTU(SoapySDR::Stream *) const override { return 65536; }
    int activateStream(SoapySDR::Stream *stream, const int, const long long, const size_t) override
    {
        std::lock_guard<std::mutex> lock(stream_mutex_);
        active_ = reinterpret_cast<StreamHandle *>(stream);
        if (rspdx_start(h_) == 0) return 0;
        active_ = nullptr;
        SoapySDR::logf(SOAPY_SDR_ERROR, "rspdx activateStream: %s", rspdx_last_error());
        return SOAPY_SDR_STREAM_ERROR;
    }
    int deactivateStream(SoapySDR::Stream *stream, const int, const long long) override
    {
        std::lock_guard<std::mutex> lock(stream_mutex_);
        if (active_ != reinterpret_cast<StreamHandle *>(stream)) return 0; // a superseded stream
        active_ = nullptr;
        return rspdx_stop(h_) == 0 ? 0 : SOAPY_SDR_STREAM_ERROR;
    }
    int readStream(SoapySDR::Stream *stream, void *const *buffs, const size_t numElems, int &flags, long long &timeNs,
                   const long timeoutUs) override
    {
        flags = 0;
        timeNs = 0;
        auto *s = reinterpret_cast<StreamHandle *>(stream);
        if (active_ != s)
        {
            std::this_thread::sleep_for(std::chrono::microseconds(std::min(timeoutUs, 100000L)));
            return SOAPY_SDR_TIMEOUT;
        }
        int64_t n = s->cf32 ? rspdx_read_cf32(h_, static_cast<float *>(buffs[0]), numElems, timeoutUs)
                            : rspdx_read_cs16(h_, static_cast<int16_t *>(buffs[0]), numElems, timeoutUs);
        if (n == -1) return SOAPY_SDR_TIMEOUT;
        if (n == -3) return SOAPY_SDR_OVERFLOW;
        if (n < 0)
        {
            SoapySDR::logf(SOAPY_SDR_ERROR, "rspdx readStream: %s", rspdx_last_error());
            return SOAPY_SDR_STREAM_ERROR;
        }
        return static_cast<int>(n);
    }

    // ---- antenna ----
    std::vector<std::string> listAntennas(const int, const size_t) const override
    {
        return {"Antenna A", "Antenna B", "Antenna C"};
    }
    void setAntenna(const int, const size_t, const std::string &name) override
    {
        int a = name == "Antenna B" ? 1 : name == "Antenna C" ? 2 : 0;
        check(rspdx_set_antenna(h_, a), "setAntenna");
    }
    std::string getAntenna(const int, const size_t) const override
    {
        return listAntennas(SOAPY_SDR_RX, 0).at(static_cast<size_t>(rspdx_antenna(h_)));
    }

    // ---- DC offset (software tracker) ----
    bool hasDCOffsetMode(const int, const size_t) const override { return true; }
    void setDCOffsetMode(const int, const size_t, const bool automatic) override { rspdx_set_flag(h_, DC, automatic); }
    bool getDCOffsetMode(const int, const size_t) const override { return rspdx_flag(h_, DC) != 0; }

    // ---- gain (reductions, like SoapySDRPlay3) ----
    std::vector<std::string> listGains(const int, const size_t) const override { return {"IFGR", "RFGR"}; }
    bool hasGainMode(const int, const size_t) const override { return true; }
    void setGainMode(const int, const size_t, const bool automatic) override { rspdx_set_flag(h_, AGC, automatic); }
    bool getGainMode(const int, const size_t) const override { return rspdx_flag(h_, AGC) != 0; }
    void setGain(const int, const size_t, const std::string &name, const double value) override
    {
        if (name == "IFGR")
        {
            if (rspdx_flag(h_, AGC)) SoapySDR::log(SOAPY_SDR_WARNING, "Not updating IFGR gain because AGC is enabled");
            else check(rspdx_set_ifgr(h_, static_cast<int>(value)), "IFGR");
        }
        else if (name == "RFGR") check(rspdx_set_lna(h_, static_cast<int>(value)), "RFGR");
    }
    double getGain(const int, const size_t, const std::string &name) const override
    {
        if (name == "IFGR") return rspdx_ifgr(h_);
        if (name == "RFGR") return rspdx_lna(h_);
        return 0;
    }
    SoapySDR::Range getGainRange(const int, const size_t, const std::string &name) const override
    {
        if (name == "RFGR") return SoapySDR::Range(0, 27);
        return SoapySDR::Range(20, 59);
    }

    // ---- frequency ----
    void setFrequency(const int dir, const size_t ch, const double f, const SoapySDR::Kwargs &args) override
    {
        setFrequency(dir, ch, "RF", f, args);
    }
    void setFrequency(const int, const size_t, const std::string &name, const double f, const SoapySDR::Kwargs &) override
    {
        if (name == "RF") check(rspdx_set_frequency(h_, f), "setFrequency");
    }
    double getFrequency(const int, const size_t, const std::string &name) const override
    {
        return name == "RF" ? rspdx_frequency(h_) : 0.0;
    }
    std::vector<std::string> listFrequencies(const int, const size_t) const override { return {"RF"}; }
    SoapySDR::RangeList getFrequencyRange(const int, const size_t, const std::string &) const override
    {
        return {SoapySDR::Range(1e3, 2e9)};
    }
    bool hasFrequencyCorrection(const int, const size_t) const override { return true; }
    void setFrequencyCorrection(const int, const size_t, const double ppm) override
    {
        check(rspdx_set_ppm(h_, ppm), "ppm");
    }
    double getFrequencyCorrection(const int, const size_t) const override { return rspdx_ppm(h_); }

    // ---- sample rate / bandwidth ----
    void setSampleRate(const int, const size_t, const double rate) override
    {
        check(rspdx_set_sample_rate(h_, rate), "setSampleRate");
    }
    double getSampleRate(const int, const size_t) const override { return rspdx_sample_rate(h_); }
    std::vector<double> listSampleRates(const int, const size_t) const override
    {
        return {2e6, 2.048e6, 2.4e6, 3e6, 4e6, 5e6, 6e6, 7e6, 8e6, 9e6, 10e6, 10.66e6};
    }
    SoapySDR::RangeList getSampleRateRange(const int, const size_t) const override
    {
        return {SoapySDR::Range(2e6, 10.66e6)};
    }
    void setBandwidth(const int, const size_t, const double bw) override
    {
        check(rspdx_set_bandwidth(h_, bw), "setBandwidth");
    }
    double getBandwidth(const int, const size_t) const override { return rspdx_bandwidth(h_); }
    std::vector<double> listBandwidths(const int, const size_t) const override
    {
        return {200e3, 300e3, 600e3, 1.536e6, 5e6, 6e6, 7e6, 8e6};
    }

    // ---- settings ----
    SoapySDR::ArgInfoList getSettingInfo() const override
    {
        SoapySDR::ArgInfoList l;
        auto flag = [&](const char *key, const char *name, const char *def) {
            SoapySDR::ArgInfo a;
            a.key = key;
            a.name = name;
            a.value = def;
            a.type = SoapySDR::ArgInfo::BOOL;
            l.push_back(a);
        };
        SoapySDR::ArgInfo rf;
        rf.key = "rfgain_sel";
        rf.name = "RF Gain Select";
        rf.description = "LNA state (0 = least attenuation)";
        rf.type = SoapySDR::ArgInfo::STRING;
        rf.value = "0";
        for (int i = 0; i < 28; i++) rf.options.push_back(std::to_string(i));
        l.push_back(rf);
        flag("iqcorr_ctrl", "IQ Correction", "true");
        SoapySDR::ArgInfo sp;
        sp.key = "agc_setpoint";
        sp.name = "AGC Setpoint";
        sp.description = "AGC Setpoint (dBfs)";
        sp.type = SoapySDR::ArgInfo::INT;
        sp.value = "-30";
        sp.range = SoapySDR::Range(-60, 0);
        l.push_back(sp);
        flag("biasT_ctrl", "BiasT Enable", "false");
        flag("rfnotch_ctrl", "RfNotch Enable", "false");
        flag("dabnotch_ctrl", "DabNotch Enable", "false");
        flag("hdr_ctrl", "HDR Enable", "false");
        SoapySDR::ArgInfo lo;
        lo.key = "lo_mode";
        lo.name = "LO Mode";
        lo.description = "Up-converter LO for HF and 250-420 MHz: auto, 120, 144, 168 (MHz)";
        lo.type = SoapySDR::ArgInfo::STRING;
        lo.value = "auto";
        lo.options = {"auto", "120", "144", "168"};
        l.push_back(lo);
        return l;
    }

    void writeSetting(const std::string &key, const std::string &value) override
    {
        if (key == "rfgain_sel") check(rspdx_set_lna(h_, std::stoi(value)), key.c_str());
        else if (key == "iqcorr_ctrl")
        {
            rspdx_set_flag(h_, IQ, truthy(value));
            rspdx_set_flag(h_, DC, 1);
        }
        else if (key == "agc_setpoint") rspdx_set_agc_setpoint(h_, std::stoi(value));
        else if (key == "biasT_ctrl") check(rspdx_set_flag(h_, BIAS_T, truthy(value)), key.c_str());
        else if (key == "rfnotch_ctrl") check(rspdx_set_flag(h_, FM_NOTCH, truthy(value)), key.c_str());
        else if (key == "dabnotch_ctrl") check(rspdx_set_flag(h_, DAB_NOTCH, truthy(value)), key.c_str());
        else if (key == "hdr_ctrl") check(rspdx_set_flag(h_, HDR, truthy(value)), key.c_str());
        else if (key == "lo_mode")
        {
            int m = 0;
            for (int i = 0; i < 4; i++)
                if (value == LO_MODES[i]) m = i;
            check(rspdx_set_lo_mode(h_, m), key.c_str());
        }
        else SoapySDR::logf(SOAPY_SDR_WARNING, "rspdx: unknown setting %s", key.c_str());
    }

    std::string readSetting(const std::string &key) const override
    {
        auto b = [](int v) { return std::string(v ? "true" : "false"); };
        if (key == "rfgain_sel") return std::to_string(rspdx_lna(h_));
        if (key == "iqcorr_ctrl") return b(rspdx_flag(h_, IQ));
        if (key == "agc_setpoint") return std::to_string(rspdx_agc_setpoint(h_));
        if (key == "biasT_ctrl") return b(rspdx_flag(h_, BIAS_T));
        if (key == "rfnotch_ctrl") return b(rspdx_flag(h_, FM_NOTCH));
        if (key == "dabnotch_ctrl") return b(rspdx_flag(h_, DAB_NOTCH));
        if (key == "hdr_ctrl") return b(rspdx_flag(h_, HDR));
        if (key == "lo_mode") return LO_MODES[rspdx_lo_mode(h_) & 3];
        return "";
    }

private:
    rspdx_handle *h_ = nullptr;
    std::string serial_;
    std::mutex stream_mutex_;
    StreamHandle *active_ = nullptr;
};

SoapySDR::KwargsList findRspdx(const SoapySDR::Kwargs &args)
{
    char buf[1024] = {0};
    SoapySDR::KwargsList out;
    if (rspdx_list(buf, sizeof buf) <= 0) return out;
    std::istringstream ss(buf);
    std::string serial;
    while (std::getline(ss, serial))
    {
        auto it = args.find("serial");
        if (it != args.end() && it->second != serial) continue;
        out.push_back({{"driver", "rspdx"},
                       {"serial", serial},
                       {"label", "RSPdx " + serial + " (open driver)"}});
    }
    return out;
}

SoapySDR::Device *makeRspdx(const SoapySDR::Kwargs &args) { return new RspdxDevice(args); }

} // namespace

static SoapySDR::Registry registerRspdx("rspdx", &findRspdx, &makeRspdx, SOAPY_SDR_ABI_VERSION);
