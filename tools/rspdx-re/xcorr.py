import sys, numpy as np
import os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from isoc import iso_frames
from match import d_s16, d_p12, d_s8, d_p10_exp
pcap, log, prefix, fsel, fmt = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), sys.argv[5]
spp = {'s16':252,'p12':336,'s8':504,'p10':384}[fmt]; dec={'s16':d_s16,'p12':d_p12,'s8':d_s8,'p10':d_p10_exp}[fmt]
marks = [(float(l.split()[1]), int(l.split()[3])) for l in open(log) if l.startswith("MARK") and " fs " in l and "pre" not in l]
nxt = {marks[i][1]: (marks[i][0], marks[i+1][0] if i+1 < len(marks) else 1e12) for i in range(len(marks))}
t0, t1 = nxt[fsel]
pk = []
for ts, b in iso_frames(pcap):
    if t0 <= ts < t1:
        for k in range(0, len(b), 1024):
            c = b[k:k+1024]; pk.append((int.from_bytes(c[:4],'little'), c))
# longest contiguous run
best=[];run=[]
for cnt,c in pk:
    if run and cnt != run[-1][0]+spp:
        if len(run)>len(best): best=run
        run=[]
    run.append((cnt,c))
if len(run)>len(best): best=run
print('packets', len(pk), 'longest run', len(best), 'counter', best[0][0])
raw = np.concatenate([dec(c) for _,c in best]).astype(float)
rc = raw[0::2] + 1j*raw[1::2]
api = np.fromfile(f"{prefix}_{fsel}.iq", "<i2").astype(float)
ac = api[0::2] + 1j*api[1::2]
n = 4096
q = len(ac)//2
seg = ac[q:q+n]
ac, rc = rc, ac  # search the dump chunk inside the raw stream

# FFT cross-correlation
N = 1
while N < len(ac) + n: N <<= 1
X = np.fft.fft(ac, N) * np.conj(np.fft.fft(seg, N))
cc = np.fft.ifft(X)
p = int(np.argmax(np.abs(cc)))
norm = np.abs(cc[p]) / (np.linalg.norm(seg) * np.linalg.norm(ac[p:p+n]) + 1e-9)
print('best lag', p, 'norm corr', round(norm, 6))
a = ac[p:p+n]
seg, a = a, seg  # model: api = g*raw
g = np.vdot(seg, a) / np.vdot(seg, seg)
print('complex gain', g, '|g|', abs(g))
res = a - g*seg
print('rms api', np.sqrt(np.mean(np.abs(a)**2)), 'rms residual', np.sqrt(np.mean(np.abs(res)**2)))
print('raw@lag', raw[2*p:2*p+12].astype(int))
print('api@q', api[2*q:2*q+12].astype(int))
# least squares with DC: a = g*seg + h*conj(seg) + d
A = np.stack([seg, np.conj(seg), np.ones(n)], 1)
coef, *_ = np.linalg.lstsq(A, a, rcond=None)
print('g,h,dc', coef, 'resid rms', np.sqrt(np.mean(np.abs(a - A@coef)**2)))
