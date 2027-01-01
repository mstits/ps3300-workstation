"""Make a local listening comparison from three loudness-matched recordings of the synth.

Inputs are the pitch-following instrument, the two-peak instrument, and the first
recording shaped offline. With --hardware use the three instrument settings in
the order shown by the app. Use only consented outputs. The page contains all samples.
"""
import argparse
import base64
import json
from pathlib import Path

import numpy as np
from scipy.io.wavfile import read


def take(path):
    rate, data = read(path)
    if rate != 48000 or data.ndim != 1 or not 48000 <= len(data) <= 60 * rate:
        raise ValueError("Use mono 48 kHz WAVs of 1 to 60 seconds")
    if data.dtype.kind == "i":
        data = data.astype(float) / (2 ** (data.dtype.itemsize * 8 - 1))
    if data.dtype.kind != "f" or not np.isfinite(data).all() or not 0 < np.max(np.abs(data)) < 1:
        raise ValueError("Silent, invalid or clipped take")
    # Keep relative levels. The source files are matched by integrated loudness.
    pcm = np.rint(data * 32767).astype("<i2")
    blocks = np.array_split(data, 520)
    peaks = [round(float(np.abs(x).max()), 5) for x in blocks]
    return dict(pcm=base64.b64encode(pcm.tobytes()).decode("ascii"), peaks=peaks, n=len(data))


def page(paths, split, hardware=False):
    takes = [take(p) for p in paths]
    if len(takes) != 3 or len({t["n"] for t in takes}) != 1:
        raise ValueError("Three aligned returns of equal length required")
    if not 0 < split < takes[0]["n"]/48000:
        raise ValueError("Second passage must start inside the audio")
    choices = HARDWARE if hardware else MIXED
    return PAGE.replace("@CHOICES@", choices).replace("@SPLIT@", json.dumps(split)).replace("@TAKES@", json.dumps(takes))


MIXED = """<button aria-pressed="true"><span>A · INSTRUMENT</span>Follow the pitch<small>LEFT sings the low notes. CENTER shapes vowels. RIGHT adds air.</small></button>
<button aria-pressed="false"><span>B · INSTRUMENT</span>Follow the vowels<small>LEFT and CENTER trace two vowel peaks. RIGHT makes consonants.</small></button>
<button aria-pressed="false"><span>C · PROCESSED</span>Shape the return<small>Software shapes A with the speech spectrum. No direct mic blend.</small></button>"""

HARDWARE = """<button aria-pressed="true"><span>A · ORIGINAL</span>Follow pitch<small>LEFT and CENTER change notes together. Listen for the rise and fall of the voice.</small></button>
<button aria-pressed="false"><span>B · OCTAVE</span>Harmonics<small>CENTER sings an octave above LEFT. The resonators move with the vowels.</small></button>
<button aria-pressed="false"><span>C · SPLIT</span>Independent vowel<small>CENTER bends one key while LEFT follows the pitch. Which syllables can you pick out?</small></button>"""


PAGE = """<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline';">
<title>PS-3300 · Speech listening test</title>
<style>
*{box-sizing:border-box}body{margin:0;min-height:100vh;display:grid;place-items:center;background:#141414;color:#efebdf;font:16px/1.45 -apple-system,BlinkMacSystemFont,sans-serif}
main{width:min(960px,96%);margin:32px auto;padding:clamp(16px,4vw,42px);border:1px solid #5a5752;border-inline:10px solid #654635;border-radius:9px;background:linear-gradient(125deg,#333330,#202120);box-shadow:0 18px 48px #0009,inset 0 1px #777}
header,footer,.row{display:flex;align-items:center;gap:12px;flex-wrap:wrap;justify-content:space-between}
header{font:bold 14px ui-monospace,monospace;letter-spacing:1.8px;border-bottom:1px solid #78756c;padding-bottom:15px}
header b{color:#ffab65;letter-spacing:2px}h1{font-weight:600;margin:23px 0 0;font-size:clamp(24px,4vw,39px);letter-spacing:-1px}
p{margin:5px 0 20px;color:#d2cfc4}.tracks{display:grid;grid-template-columns:repeat(3,1fr);gap:9px}
button{font:inherit;font-size:15px;font-weight:600;border:1px solid #716d60;border-radius:5px;cursor:pointer;color:#e9e4da;background:linear-gradient(#40403c,#292925);padding:10px 14px;box-shadow:0 2px 3px #0007;touch-action:manipulation}
button:focus-visible,input:focus-visible{outline:3px solid #fff;outline-offset:4px}
button:hover{border-color:#ffbe83}button[aria-pressed=true]{color:#ffd399;border-color:#ec9b47;background:#443320}
.tracks button{text-align:left;font-size:17px;padding:14px;display:flex;flex-direction:column;gap:5px}
.tracks small{font-weight:400;font-size:14px;line-height:1.38;color:#ddd9d1}
.tracks span{font:12px ui-monospace,monospace;letter-spacing:1px;color:#bcbbb4}
.tracks span:before{content:"";display:inline-block;width:8px;height:8px;margin-right:7px;border-radius:100%;background:#141516;box-shadow:inset 0 1px 2px #000}
button[aria-pressed=true] span:before{background:#ff9631;box-shadow:0 0 8px #ff891b}
.scope{margin:20px 0 14px;padding:16px 17px 10px;border:1px solid #696a62;border-radius:5px;background:#081514;box-shadow:inset 0 3px 7px #000;color:#74e5d9;font:14px ui-monospace,monospace}
.wave{position:relative;height:110px;margin-top:7px}canvas,input{position:absolute;inset:0;width:100%;height:100%}input{opacity:0;cursor:pointer;margin:0}.wave:focus-within{outline:2px solid #eef7ed}
.controls{display:flex;flex-wrap:wrap;gap:10px}.controls button{min-width:101px}#play{background:#efb46b;color:#18110d}footer{margin-top:22px;color:#c0bdb3;font-size:13px}#err{color:#ffbb88}
@media(max-width:650px){main{margin:10px auto;border-inline-width:5px}.tracks{grid-template-columns:1fr}.tracks button{gap:2px;padding:10px 14px}.wave{height:78px}.scope{font-size:12px;padding:12px}header{font-size:12px}.controls button{min-width:0;padding:10px}}
</style></head>
<body><main>
<header><b>PS-3300 FS</b><span>VOICE STUDY &nbsp; / &nbsp; 56</span></header>
<h1>Can you hear the words?</h1>
<p>Start with A. Switch at the same syllable, or replay a passage. Only one signal plays at a time.</p>
<div class="tracks" role="group" aria-label="Choose sound">
@CHOICES@
</div>
<div class="scope"><div class="row"><span id="label">A / PASSAGE 1</span><span id="time"></span></div>
<div class="wave"><canvas width="1560" height="215" aria-hidden="true"></canvas>
<input aria-label="Seek in seconds" type="range" min="0" step=".01" value="0"></div></div>
<div class="controls"><button id="play">Play</button><button id="one">Passage 1</button><button id="two">Passage 2</button><button id="reset">Stop</button></div>
<footer><span>Space to play or pause · A / B / C to switch</span><span>Matched loudness · Local playback</span></footer>
<div role="alert" id="err"></div>
</main>
<script>
const takes=@TAKES@,split=@SPLIT@,end=takes[0].n/48000;
const $=s=>document.querySelector(s), buttons=[...document.querySelectorAll(".tracks button")];
const range=$("input"),canvas=$("canvas"),g=canvas.getContext("2d");
range.max=end;
let ctx,src,amp,from=0,pos=0,choice=0,frame,busy=false;
function seconds(){return src?Math.min(end,Math.max(pos,ctx.currentTime-from)):pos}
function paint(){
 let t=seconds(), w=canvas.width,h=canvas.height;
 $("#label").textContent="ABC"[choice]+" / PASSAGE "+(t<split?1:2);
 $("#time").textContent=t.toFixed(2)+" / "+end.toFixed(2)+" s";
 range.value=t;
 g.clearRect(0,0,w,h);
 g.fillStyle="#2d4a46";g.fillRect(0,h/2,w,2);
 takes[choice].peaks.forEach((v,i)=>{let a=Math.max(1,Math.sqrt(v)*h*.61);g.fillStyle=i/520<t/end?"#7aead9":"#397a74";g.fillRect(i*3,h/2-a,2,2*a)});
 g.fillStyle="#a7b6ad";g.fillRect(w*split/end,0,2,h);
 g.fillStyle="#ffb25d";g.fillRect(Math.min(w-4,w*t/end),0,4,h);
 $("#play").textContent=src?"Pause":"Play";
 cancelAnimationFrame(frame);if(src)frame=requestAnimationFrame(paint)
}
function prepare(){
 if(ctx)return;
 ctx=new AudioContext();
 for(let t of takes){
   let b=atob(t.pcm),v=new Int16Array(Uint8Array.from(b,c=>c.charCodeAt(0)).buffer);
   let a=ctx.createBuffer(1,v.length,48000),y=a.getChannelData(0);
   for(let i=0;i<v.length;i++)y[i]=v[i]/32768;
   t.buf=a;delete t.pcm
 }
}
function move(t,playing){
 if(src){
   let now=ctx.currentTime;
   src.onended=null; amp.gain.cancelScheduledValues(now);amp.gain.setTargetAtTime(0,now,.001);
   src.stop(now+.006);src=null;
 }
 pos=t>=end&&playing?0:Math.min(t,end);
 if(playing){
   let at=ctx.currentTime+.008;
   src=ctx.createBufferSource();src.buffer=takes[choice].buf;
   amp=ctx.createGain();amp.gain.setValueAtTime(0,at);amp.gain.linearRampToValueAtTime(1,at+.005);
   src.connect(amp).connect(ctx.destination);
   src.onended=()=>{src=null;pos=0;paint()};
   from=at-pos;src.start(at,pos)
 }
 paint()
}
async function toggle(){
 if(busy)return;
 if(src){move(seconds(),false);return}
 busy=true;
 try{prepare();await ctx.resume();move(pos,true)}
 catch(e){$("#err").textContent="Audio unavailable. Check this browser's audio output."}
 finally{busy=false}
}
buttons.forEach((b,i)=>b.onclick=()=>{if(i===choice)return;choice=i;
 buttons.forEach((x,j)=>x.setAttribute("aria-pressed",String(i===j)));move(seconds(),!!src)});
$("#play").onclick=toggle;$("#one").onclick=()=>move(0,!!src);
$("#two").onclick=()=>move(split,!!src);$("#reset").onclick=()=>move(0,false);
range.oninput=()=>move(Number(range.value),!!src);
document.onkeydown=e=>{
 if(e.altKey||e.ctrlKey||e.metaKey||e.repeat)return;
 if(e.code==="Space"){e.preventDefault();toggle();return}
 let i="abc".indexOf(e.key.toLowerCase());if(i>=0&&e.key.length===1)buttons[i].click()
};
document.addEventListener("visibilitychange",()=>{if(document.hidden&&src)move(seconds(),false)});
paint();
</script></body></html>"""


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("returns", nargs=3, type=Path)
    parser.add_argument("--split", type=float, required=True)
    parser.add_argument("--hardware", action="store_true", help="Follow pitch, Harmonics and Independent vowel, in that order")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    html = page(args.returns, args.split, args.hardware)
    with args.out.open("x", encoding="utf-8") as f:
        f.write(html)
