# Compares kitsune-arm mnemonics (mine.txt) with llvm-objdump output (big.dis) word by word.
# Run through scripts/arm_crosscheck.sh; it reads both files from the current directory.
import re,collections,sys,os
STRIDE=int(os.environ.get('STRIDE','4'))
mine=[l.strip() for l in open('mine.txt')]
conds=['eq','ne','cs','hs','cc','lo','mi','pl','vs','vc','hi','ls','ge','lt','gt','le','al','']
mybases={'and','eor','sub','rsb','add','adc','sbc','rsc','tst','teq','cmp','cmn','orr','mov','bic','mvn','mul','mla','umull','umlal','smull','smlal','clz','ldr','ldrb','ldrh','ldrsb','ldrsh','ldrd','str','strb','strh','strd','ldm','stm','b','bl','bx','blx','svc','sxtb','sxtab','sxth','sxtah','sxtb16','sxtab16','uxtb','uxtab','uxth','uxtah','uxtb16','uxtab16','rev','rev16','revsh','pkhbt','pkhtb','ssat','ssat16','usat','usat16','qadd','qsub','qdadd','qdsub','smlabb','smlabt','smlatb','smlatt','smulbb','smulbt','smultb','smultt','smlalbb','smlalbt','smlaltb','smlaltt','smlawb','smlawt','smulwb','smulwt','smlad','smladx','smuad','smuadx','smlsd','smlsdx','smusd','smusdx','umaal','ldrex','ldrexd','ldrexb','ldrexh','strex','strexd','strexb','strexh','clrex','pld','mrs','msr','mrc','mcr','vmla','vmls','vnmla','vnmls','vmul','vnmul','vadd','vsub','vdiv','vmov','vabs','vneg','vsqrt','vcmp','vcmpe','vcvt','vcvtr','vldr','vstr','vldmia','vldmdb','vstmia','vstmdb','vpush','vpop','vmrs','vmsr','adr','sadd16','sasx','ssax','ssub16','sadd8','ssub8','qadd16','qasx','qsax','qsub16','qadd8','qsub8','shadd16','shasx','shsax','shsub16','shadd8','shsub8','uadd16','uasx','usax','usub16','uadd8','usub8','uqadd16','uqasx','uqsax','uqsub16','uqadd8','uqsub8','uhadd16','uhasx','uhsax','uhsub16','uhadd8','uhsub8','sel','usad8','usada8','smmul','smmulr','smmla','smmlar','smmls','smmlsr','smlald','smlaldx','smlsld','smlsldx','nop','yield','wfe','wfi','sev','ldrt','ldrbt','strt','strbt'}
alias={'neg':'rsb','lsl':'mov','lsr':'mov','asr':'mov','ror':'mov','rrx':'mov','push':'stm','pop':'ldm'}
for p in ('stm','ldm'):
    for s in ('ia','ib','da','db','fd','fa','ed','ea'): alias[p+s]=p
def norm(t):
    if '.' in t:
        b,r=t.split('.',1)
        return norm(b)+'.'+r
    best=None
    for c in conds:
        if c and not t.endswith(c): continue
        t2=t[:len(t)-len(c)] if c else t
        for s in ('s',''):
            if s and not t2.endswith('s'): continue
            t3=t2[:len(t2)-len(s)] if s else t2
            b=alias.get(t3,t3)
            if b in mybases or t3 in alias: return b
    return t
dis={}
for l in open('big.dis'):
    m=re.match(r'\s*([0-9a-f]+):\s+(?:[0-9a-f]{8}|[0-9a-f]{4}(?:\s+[0-9a-f]{4})?)\s+(\S+)',l)
    if m: dis[int(m.group(1),16)//STRIDE]=(m.group(2).lower(),l.strip())
agree=0;mism=collections.Counter();gap=collections.Counter();fp=collections.Counter();unk_both=0
ex_m={};ex_fp={};ex_gap={}
for i,mm in enumerate(mine):
    d=dis.get(i)
    if d is None: continue
    t,line=d
    unknown = t.startswith('<unknown') or t.startswith('.')
    if mm=='ERR':
        if unknown: unk_both+=1
        else:
            k=norm(t); gap[k]+=1; ex_gap.setdefault(k,line)
    else:
        if unknown: fp[mm]+=1; ex_fp.setdefault(mm,line)
        elif norm(t)==mm: agree+=1
        else:
            k=(mm,norm(t)); mism[k]+=1; ex_m.setdefault(k,line)
tot=len(mine)
print(f'words {tot}: agree {agree}, both-undecodable {unk_both}, mismatch {sum(mism.values())}, I-decode-but-objdump-unknown {sum(fp.values())}, gap(I ERR, objdump decodes) {sum(gap.values())}')
print('\nMISMATCH top:');[print(' ',k,v,ex_m[k]) for k,v in mism.most_common(12)]
print('\nFALSE-POSITIVE top:');[print(' ',k,v,ex_fp[k]) for k,v in fp.most_common(12)]
print('\nGAP top:');[print(' ',k,v,ex_gap[k]) for k,v in gap.most_common(40)]
