import re,sys
def ladders(dec, keyfn):
    cur={}; step=None; ctx={'freq':None,'ant':'A','hdr':0}; out={}; err=False
    def flush():
        if step and step.startswith('lna') and not err and ctx['ant']=='A':
            k=keyfn(ctx)
            if k: out.setdefault(k,{})[int(step.split()[1])]=dict(cur)
    for line in open(dec):
        s=line.strip()
        if s.startswith('== '):
            flush()
            step=s.split(' ',3)[3]; err=False
            w=step.split()
            if w[0]=='pre': w=w[1:]
            if w[0]=='freq': ctx['freq']=int(w[1])
            if w[0]=='ant': ctx['ant']=w[1]
            if w[0]=='hdr': ctx['hdr']=int(w[1])
            continue
        m=re.match(r'SPI\s+T1\b.*\[0x([0-9a-f]+)\]',s)
        if m: cur['T1']=int(m.group(1),16)
        m=re.match(r'GPIO a=0x40 r(1[23]) = 0x([0-9a-f]+)',s)
        if m: cur['r'+m.group(1)]=int(m.group(2),16)
        m=re.match(r'[\d.]+ EV gain gRdB=(\d+) lnaGRdB=(\d+)',s)
        if m: cur['lg']=int(m.group(2))
        if 'OutOfRange' in s: err=True
    flush()
    return out
names={1000000:'HF_0M5_2M',7000000:'HF_2_12M',20000000:'HF_12_30M',40000000:'HF_30_50M',55000000:'HF_50_60M',
       100000000:'VHF_60_120M',200000000:'B3_120_250M',280000000:'UC_250_300M',350000000:'UC_300_380M',
       400000000:'UC_380_420M',700000000:'B45_420_1000M',1500000000:'BL_1000_2000M'}
a=ladders('s4_lna.dec', lambda c: names.get(c['freq']))
b=ladders('s14_lna2.dec', lambda c: ('HDR' if c['hdr'] else ('LF_0_0M5' if c['freq']==300000 else None)))
a.update(b)
p=print
p("//! LNA-state ladders captured from SDRplay API 3.15 driving an RSPdx (antenna A,")
p("//! notches and bias-T off). Generated from usbmon captures by `tools/rspdx-re`;")
p("//! do not hand-edit.")
p("//!")
p("//! Each step: the nominal LNA gain reduction (dB, as the API reports it), the")
p("//! MSi001 reg-1 front-end bits (mixer GR = bits 10-11, LNA GR = bit 13), the")
p("//! GPIO-expander port-A byte, and the port-B attenuator code (bits 5:2).")
p()
p("#[derive(Clone, Copy, Debug, PartialEq, Eq)]")
p("pub struct LnaStep {\n    pub gr_db: u8,\n    pub t1_bits: u32,\n    pub port_a: u8,\n    pub atten: u8,\n}")
p()
order=['LF_0_0M5','HF_0M5_2M','HF_2_12M','HF_12_30M','HF_30_50M','HF_50_60M','VHF_60_120M','B3_120_250M',
       'UC_250_300M','UC_300_380M','UC_380_420M','B45_420_1000M','BL_1000_2000M','HDR']
for k in order:
    d=a[k]; n=max(d)+1
    assert sorted(d)==list(range(n)), (k, sorted(d))
    p(f"pub const {k}: [LnaStep; {n}] = [")
    for i in range(n):
        e=d[i]
        p(f"    LnaStep {{ gr_db: {e['lg']}, t1_bits: 0x{e['T1'] & 0x3c00:04x}, port_a: 0x{e['r12']:02x}, atten: 0x{(e['r13']>>2)&0xf:x} }},")
    p("];\n")
