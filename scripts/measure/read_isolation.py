"""Read the isolation experiment and the December 13 controls. No MIDI, playback or recording.
Run with python3 read_isolation.py <app recordings directory> <2026-12-13-fm directory>.
Needs numpy. Include --chart with Pillow and macOS Arial installed for the plot.
"""
import sys, csv
import wave,numpy as np,json
from pathlib import Path
def read(f):
 with wave.open(str(f)) as w:
  assert w.getnchannels()==1 and w.getsampwidth()==2
  return w.getframerate(),np.frombuffer(w.readframes(w.getnframes()),'<i2')/32768.
def spec(x,sr):
 w=np.hanning(len(x))
 n=2**int(np.ceil(np.log2(len(x)*4)))
 return np.fft.rfftfreq(n,1/sr),20*np.log10(1e-12+np.abs(np.fft.rfft(x*w,n))*2/w.sum())
def peak(a,b,l,h):
 k=np.flatnonzero((a>=l)&(a<h));i=k[b[k].argmax()]
 return round(float(a[i]),2),round(float(b[i]),1)

def take(f):
    buf=f.read_bytes()
    if buf[8:12]!=b'WAVE' or buf[60:64]!=b'data' or int.from_bytes(buf[24:28],'little')!=192000 or buf[44]!=3 or buf[22]!=1:
        raise ValueError(f'Expected 192 kHz mono float WAVE from this capture: {f}')
    x=np.frombuffer(buf,offset=68,dtype='<f4')
    t=.25  # pre-roll on the direct measure call
    if f.stem!='sl-gate-open1':
        j=json.loads(f.with_name(f.stem+'_sends.json').read_text())
        notes=[m for m in j['messages'] if m[4]=='note_on']
        assert all(m[7]=='accepted' and m[5].split()[1]=='54' for m in notes)
        chan=[m[5][:2] for m in notes]
        if 'iso' in f.stem:
            assert chan==(['90','91','92'] if 'allB' in f.stem else ['90'])
        else:
            assert chan==(['92'] if 'right1' in f.stem else ['91'])
        # Quiet takes cannot use a threshold onset. Require matching rewind lengths.
        span=(j['window']['to_ms']-j['window']['from_ms'])/1000
        if abs(span-len(x)/192000)>.005:
            raise ValueError(f'WAV and send-log windows differ for {f}')
        t=(notes[0][1]-j['window']['from_ms'])/1000
    return x,t

app,archive=map(Path,sys.argv[1:3])
spectra={}
with open('isolation.csv','w') as file:
    w=csv.writer(file)
    w.writerow(['file','window','band_low_hz','band_high_hz','peak_hz','peak_dbfs'])
    def record(f,when,x,sr,bands):
        assert len(x)==int(1.5*sr)
        a,b=spec(x,sr)
        for lo,hi in bands:
            w.writerow([f.name,when,lo,hi,*peak(a,b,lo,hi)])
        return a,b
    for name in ['leftA','allB','leftC']:
        f=app/('sl-iso-'+name+'.wav')
        x,t=take(f)
        i=round((t+.8)*192000)
        spectra[name]=record(f,'held',x[i:i+288000],192000,[(521,523),(524,526),(1042,1046),(1049,1053),(1080,1120),(1564,1569),(1574,1578)])
    for name in ['off1-ring','zero1-ring','right1-ring','open1']:
        f=app/('sl-gate-'+name+'.wav')
        x,t=take(f)
        for when,offset in [('before',-1.8),('held',.35),('after',2.55)]:
            if name=='open1' and when!='held': continue
            i=round((t+offset)*192000)
            assert i>=0
            record(f,when,x[i:i+288000],192000,[(508,537),(1030,1060),(1550,1590)])
    files=sorted(archive.glob('fm*/bell*.wav'))+[archive.parent/'2026-12-13-top2ft/ft2_key84.wav']
    assert len(files)==6
    for f in files:
        sr,x=read(f)
        i=round(.8*sr)
        record(f,'archive',x[i:i+int(1.5*sr)],sr,[(520,522),(523,525),(1000,1600),(2000,2200)])

    for folder in ['2026-12-13-reach','2026-12-13-top2','2026-12-13-top2ft']:
        base=archive.parent/folder
        for k,v in json.loads((base/'probe.json').read_text()).items():
            if v['audition']['notes']!=[96]: continue
            assert v['audition']['panel'] is None
            assert [v['read_back_mixer'][f'ch{i}_on'] for i in [1,2,3]]==[True,False,False]
            assert all(u['scale']=='ft8' for u in v['read_back_panels'][1:])
            f=base/(k+'.wav')
            sr,x=read(f)
            i=round(.8*sr)
            record(f,'archive96',x[i:i+int(1.5*sr)],sr,[(1038,1045),(1046,1052),(300,8100)])

if '--chart' in sys.argv:
    from PIL import Image,ImageDraw,ImageFont
    im=Image.new('RGB',(1800,1030),'#141c21')
    g=ImageDraw.Draw(im)
    def label(x,y,txt,size=26,fill='#e4efef',bold=False):
        face='Arial Bold' if bold else 'Arial'
        g.text((x,y),txt,font=ImageFont.truetype('/System/Library/Fonts/Supplemental/'+face+'.ttf',size),fill=fill)
    label(90,50,'PS-3300    /    SOUND LAB                                     UNIT ISOLATION    •    KEY 84',25,'#77d7c8',True)
    label(90,112,'Muted units leave a pitched trace',56,bold=True)
    label(90,200,'LEFT carries the sound. CENTER and RIGHT stay switched off throughout. Only the note routing changes.',30)
    left,right,top,bottom=185,1690,350,835
    def X(f):return left+(f-515)/18*(right-left)
    def Y(d):return top+(-75-d)/60*(bottom-top)
    for d in range(-75,-136,-10):
        g.line((left,Y(d),right,Y(d)),fill='#35434a',width=2)
        label(102,Y(d)-15,str(d),23)
    label(85,285,'dBFS',23)
    for f in range(516,533,2):
        label(X(f)-20,bottom+16,str(f),23)
    label(right-26,bottom+16,'Hz',23)
    for token,clr,pos,title in [('leftA','#a1b5e3',245,'A   LEFT only'),('leftC','#70cbbc',660,'C   LEFT only'),('allB','#ffb265',1060,'B   All three note channels')]:
        label(pos,280,title,27,clr,True)
        a,b=spectra[token]
        g.line([(X(f),Y(np.clip(d,-135,-75))) for f,d in zip(a[(a>=515)&(a<=533)],b[(a>=515)&(a<=533)])],clr,5)
        if token=='allB':
            for lo,hi,n in [(521,523,'RIGHT'),(524,526,'CENTER')]:
                freq,lev=peak(a,b,lo,hi)
                label(X(freq)-115,Y(lev)-47,f'{n}  {freq:.2f} Hz',24,clr,True)
    label(95,943,'microAUDIO 722   /   192 kHz mono      •      0.8 to 2.3 s after note-on      •      Hann window, peak amplitude',25,'#b1c2c7')
    im.resize((1260,721),Image.Resampling.LANCZOS).save('isolation.png')
