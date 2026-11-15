// rsp-probe: drive the official SDRplay API through a scripted sequence of
// actions, printing a CLOCK_REALTIME marker before each, so a concurrent
// usbmon capture can be sliced per action.
//
// Script (stdin), one command per line:
//   pre  fs <hz> | bw <khz> | if <khz> | freq <hz> | lna <n> | gr <db>
//        | ant A|B|C | agc 0|1 | bulk 0|1 | dc 0|1 | iq 0|1 | lomode n | hdr 0|1
//   init | uninit
//   fs <hz> | freq <hz> | lna <n> | gr <db> | bw <khz> | if <khz>
//   ant A|B|C | notch 0|1 | dab 0|1 | biast 0|1 | hdr 0|1 | hdrbw n
//   agc 0|1 | decim <n> | dc 0|1 | iq 0|1 | ppm <x> | lomode <n>
//   dump <file> <nsamples>   write the next n API samples (int16 I,Q interleaved)
//   sleep <ms> | mark <label>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <pthread.h>
#include <sdrplay_api.h>

static sdrplay_api_DeviceT dev;
static sdrplay_api_DeviceParamsT *p;
static int inited = 0;

static pthread_mutex_t dmu = PTHREAD_MUTEX_INITIALIZER;
static FILE *dumpf = NULL;
static long dump_left = 0;
static unsigned long long total = 0;
static unsigned int last_first = 0;

static double now(void) {
    struct timespec ts; clock_gettime(CLOCK_REALTIME, &ts);
    return ts.tv_sec + ts.tv_nsec * 1e-9;
}
static void mark(const char *s) { printf("MARK %.6f %s\n", now(), s); fflush(stdout); }

static void stream_cb(short *xi, short *xq, sdrplay_api_StreamCbParamsT *prm,
                      unsigned int n, unsigned int reset, void *ctx) {
    (void)ctx;
    total += n;
    if (reset || prm->grChanged || prm->rfChanged || prm->fsChanged)
        printf("CB %.6f reset=%u gr=%d rf=%d fs=%d first=%u n=%u\n", now(), reset,
               prm->grChanged, prm->rfChanged, prm->fsChanged, prm->firstSampleNum, n);
    last_first = prm->firstSampleNum;
    pthread_mutex_lock(&dmu);
    if (dumpf && dump_left > 0) {
        unsigned int m = n < dump_left ? n : (unsigned)dump_left;
        for (unsigned i = 0; i < m; i++) { short s[2] = { xi[i], xq[i] }; fwrite(s, 2, 2, dumpf); }
        dump_left -= m;
        if (dump_left == 0) { fclose(dumpf); dumpf = NULL; }
    }
    pthread_mutex_unlock(&dmu);
}

static void event_cb(sdrplay_api_EventT id, sdrplay_api_TunerSelectT t,
                     sdrplay_api_EventParamsT *ep, void *ctx) {
    (void)t; (void)ctx;
    if (id == sdrplay_api_GainChange)
        printf("EV %.6f gain gRdB=%u lnaGRdB=%u curr=%.2f\n", now(),
               ep->gainParams.gRdB, ep->gainParams.lnaGRdB, ep->gainParams.currGain);
    else if (id == sdrplay_api_PowerOverloadChange) {
        printf("EV %.6f overload %d\n", now(), ep->powerOverloadParams.powerOverloadChangeType);
        if (inited) sdrplay_api_Update(dev.dev, dev.tuner, sdrplay_api_Update_Ctrl_OverloadMsgAck,
                                       sdrplay_api_Update_Ext1_None);
    } else printf("EV %.6f id=%d\n", now(), id);
    fflush(stdout);
}

static void upd(int r, int r1, const char *what) {
    if (!inited) return;
    sdrplay_api_ErrT e = sdrplay_api_Update(dev.dev, dev.tuner, r, r1);
    printf("UPD %.6f %s -> %s\n", now(), what, sdrplay_api_GetErrorString(e));
    fflush(stdout);
}

int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    sdrplay_api_ErrT e;
    if ((e = sdrplay_api_Open()) != sdrplay_api_Success) { fprintf(stderr, "open: %s\n", sdrplay_api_GetErrorString(e)); return 1; }
    float v; sdrplay_api_ApiVersion(&v); printf("API %.2f\n", v);
    sdrplay_api_LockDeviceApi();
    sdrplay_api_DeviceT devs[8]; unsigned nd = 0;
    sdrplay_api_GetDevices(devs, &nd, 8);
    if (nd == 0) { fprintf(stderr, "no devices\n"); return 1; }
    dev = devs[0];
    printf("DEV ser=%s hwVer=%u\n", dev.SerNo, dev.hwVer);
    mark("select");
    if ((e = sdrplay_api_SelectDevice(&dev)) != sdrplay_api_Success) { fprintf(stderr, "select: %s\n", sdrplay_api_GetErrorString(e)); return 1; }
    sdrplay_api_UnlockDeviceApi();
    sdrplay_api_GetDeviceParams(dev.dev, &p);
    sdrplay_api_RxChannelParamsT *ch = p->rxChannelA;
    sdrplay_api_DevParamsT *dp = p->devParams;
    // Quiet defaults: AGC off, fixed gain, so gain changes come only from the script.
    ch->ctrlParams.agc.enable = sdrplay_api_AGC_DISABLE;

    sdrplay_api_CallbackFnsT cbs = { stream_cb, NULL, event_cb };
    char line[512];
    while (fgets(line, sizeof line, stdin)) {
        line[strcspn(line, "\r\n")] = 0;
        if (!line[0] || line[0] == '#') continue;
        char c[32] = "", a[256] = "", b[64] = "";
        int pre = 0; char *s = line;
        if (!strncmp(s, "pre ", 4)) { pre = 1; s += 4; }
        sscanf(s, "%31s %255s %63s", c, a, b);
        if (!strcmp(c, "sleep")) { usleep(atoi(a) * 1000); continue; }
        if (!strcmp(c, "mark")) { mark(s + 5); continue; }
        mark(line);
        double x = atof(a); int ix = atoi(a);
        int R = 0, R1 = 0;
        if (!strcmp(c, "init")) {
            e = sdrplay_api_Init(dev.dev, &cbs, NULL);
            printf("INIT %.6f %s spp=%u\n", now(), sdrplay_api_GetErrorString(e), dp->samplesPerPkt);
            inited = (e == sdrplay_api_Success);
        } else if (!strcmp(c, "uninit")) {
            sdrplay_api_Uninit(dev.dev); inited = 0; printf("UNINIT %.6f total=%llu\n", now(), total);
        } else if (!strcmp(c, "fs")) { dp->fsFreq.fsHz = x; R = sdrplay_api_Update_Dev_Fs; }
        else if (!strcmp(c, "ppm")) { dp->ppm = x; R = sdrplay_api_Update_Dev_Ppm; }
        else if (!strcmp(c, "bulk")) { dp->mode = ix ? sdrplay_api_BULK : sdrplay_api_ISOCH; }
        else if (!strcmp(c, "freq")) { ch->tunerParams.rfFreq.rfHz = x; R = sdrplay_api_Update_Tuner_Frf; }
        else if (!strcmp(c, "lna")) { ch->tunerParams.gain.LNAstate = ix; R = sdrplay_api_Update_Tuner_Gr; }
        else if (!strcmp(c, "gr")) { ch->tunerParams.gain.gRdB = ix; R = sdrplay_api_Update_Tuner_Gr; }
        else if (!strcmp(c, "bw")) { ch->tunerParams.bwType = ix; R = sdrplay_api_Update_Tuner_BwType; }
        else if (!strcmp(c, "if")) { ch->tunerParams.ifType = ix; R = sdrplay_api_Update_Tuner_IfType; }
        else if (!strcmp(c, "lomode")) { ch->tunerParams.loMode = ix; R = sdrplay_api_Update_Tuner_LoMode; }
        else if (!strcmp(c, "ant")) { dp->rspDxParams.antennaSel = a[0] - 'A'; R1 = sdrplay_api_Update_RspDx_AntennaControl; }
        else if (!strcmp(c, "notch")) { dp->rspDxParams.rfNotchEnable = ix; R1 = sdrplay_api_Update_RspDx_RfNotchControl; }
        else if (!strcmp(c, "dab")) { dp->rspDxParams.rfDabNotchEnable = ix; R1 = sdrplay_api_Update_RspDx_RfDabNotchControl; }
        else if (!strcmp(c, "biast")) { dp->rspDxParams.biasTEnable = ix; R1 = sdrplay_api_Update_RspDx_BiasTControl; }
        else if (!strcmp(c, "hdr")) { dp->rspDxParams.hdrEnable = ix; R1 = sdrplay_api_Update_RspDx_HdrEnable; }
        else if (!strcmp(c, "hdrbw")) { ch->rspDxTunerParams.hdrBw = ix; R1 = sdrplay_api_Update_RspDx_HdrBw; }
        else if (!strcmp(c, "agc")) { ch->ctrlParams.agc.enable = ix ? sdrplay_api_AGC_50HZ : sdrplay_api_AGC_DISABLE; R = sdrplay_api_Update_Ctrl_Agc; }
        else if (!strcmp(c, "decim")) { ch->ctrlParams.decimation.enable = ix > 1; ch->ctrlParams.decimation.decimationFactor = ix; R = sdrplay_api_Update_Ctrl_Decimation; }
        else if (!strcmp(c, "dc")) { ch->ctrlParams.dcOffset.DCenable = ix; R = sdrplay_api_Update_Ctrl_DCoffsetIQimbalance; }
        else if (!strcmp(c, "iq")) { ch->ctrlParams.dcOffset.IQenable = ix; R = sdrplay_api_Update_Ctrl_DCoffsetIQimbalance; }
        else if (!strcmp(c, "dump")) {
            pthread_mutex_lock(&dmu);
            dumpf = fopen(a, "wb"); dump_left = atol(b);
            pthread_mutex_unlock(&dmu);
            while (1) { pthread_mutex_lock(&dmu); int busy = dumpf != NULL; pthread_mutex_unlock(&dmu); if (!busy) break; usleep(10000); }
            printf("DUMP %.6f done %s\n", now(), a);
        } else { fprintf(stderr, "unknown: %s\n", line); continue; }
        if (!pre && (R || R1)) upd(R, R1, line);
        if (inited && (!strcmp(c, "lna") || !strcmp(c, "gr") || !strcmp(c, "freq")))
            printf("GAIN %.6f curr=%.2f min=%.2f max=%.2f\n", now(), ch->tunerParams.gain.gainVals.curr,
                   ch->tunerParams.gain.gainVals.min, ch->tunerParams.gain.gainVals.max);
    }
    if (inited) sdrplay_api_Uninit(dev.dev);
    sdrplay_api_ReleaseDevice(&dev);
    sdrplay_api_Close();
    return 0;
}
