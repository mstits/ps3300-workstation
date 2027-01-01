"""Make a private standalone listening page for a measured six-byte packet."""
import argparse
import base64
from html import escape
import json
from pathlib import Path

from timbre_link import POSITIONS, calibration, listen, load, receive


def page(mode, folder, path):
    samples = listen(*load(path), mode)
    result = receive(calibration(folder, mode), samples)
    letters = bytes.fromhex(result["hex"]).decode("ascii")
    if not letters.isprintable():
        raise ValueError("Decoder did not recover printable text")
    dial = mode == "dial"
    legend = list(map(str, POSITIONS)) if dial else ["60 + 60", "60 + 63", "63 + 60", "63 + 63"]
    title = "One note, four colors" if dial else "Two panels, four combinations"
    caption = ("LEFT resonator 1 at four 10-bit positions. Key 60, velocity 44 throughout."
               if dial else "LEFT and CENTER each switch between MIDI keys 60 and 63.")
    cells = "".join(f'<button data-i="{i}" aria-label="Play character {i+1}">'
                    f'{escape(c)}<small>{" ".join(str(n) for n in result["digits"][4*i:4*i+4])}</small></button>'
                    for i, c in enumerate(letters))
    data = json.dumps(dict(digits=result["digits"], spectra=samples.round(5).tolist(),
                           labels=legend, step=.9 if dial else 1.12))
    audio = base64.b64encode(path.read_bytes()).decode("ascii")
    return f"""<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>PS-3300 / {title}</title><style>
*{{box-sizing:border-box}} body{{margin:0;background:#171815;color:#efe7d6;font:16px/1.5 system-ui}}
main{{max-width:820px;margin:5vh auto;padding:clamp(14px,4vw,42px);background:#272925;
border-inline:10px solid #6e452d;box-shadow:0 20px 60px #0008}} b,output,small{{font:600 13px monospace;letter-spacing:.07em}}
b,output{{color:#ffab68}} h1{{font-size:clamp(25px,4vw,38px);line-height:1.1;margin:18px 0}}
section{{display:grid;grid-template-columns:repeat(6,1fr);gap:4px}}
button{{background:#e4dccb;color:#1e211d;border:none;border-radius:3px;padding:12px 1px;
font:bold clamp(17px,4vw,32px) monospace;cursor:pointer}}button:hover{{outline:2px solid #ffab68}}button.on{{background:#ffab68}}
small{{display:block;margin-top:8px;font-size:clamp(8px,1.8vw,14px);letter-spacing:0}}
figure{{margin:20px 0;padding:15px;background:#10120f}}canvas,audio{{width:100%;display:block}}audio{{margin:16px 0}}
footer{{font-size:14px;color:#c9bfad}}canvas{{height:120px;margin:12px auto}}
</style><main><b>PS-3300 FS &nbsp; / &nbsp; TIMBRE LINK</b><h1>{title}</h1><p>{caption}</p>
<section>{cells}</section><audio controls preload="metadata" src="data:audio/wav;base64,{audio}"></audio>
<figure><output></output><canvas width="800" height="140" aria-label="Measured spectral shape"></canvas>
<footer>70 Hz &nbsp; · &nbsp; 80 frequency bands &nbsp; · &nbsp; 7.2 kHz</footer></figure>
<footer>Choose a letter to hear it. Four sounds encode one character. Each number below a letter is a sound the decoder identified by comparing this recording with a separate calibration take. The display follows the planned rhythm. No MIDI or microphone access.</footer>
</main><script>
const data={data}, a=document.querySelector("audio"), buttons=[...document.querySelectorAll("button")];
const ctx=document.querySelector("canvas").getContext("2d");
function show(){{
 const i=Math.max(0, Math.min(23,Math.floor((a.currentTime-.40)/data.step)));
 buttons.forEach((b,j)=>b.classList.toggle("on",j===Math.floor(i/4)));
 document.querySelector("output").textContent="SYMBOL "+(i+1)+" / 24   ·   {('R1' if dial else 'KEYS')} "+data.labels[data.digits[i]];
 ctx.clearRect(0,0,800,140);ctx.fillStyle="#ffc383";
 data.spectra[i].forEach((v,j)=>ctx.fillRect(j*10,140,7,-Math.min(140,v*290)));
}}
buttons.forEach((b,i)=>b.onclick=()=>{{a.currentTime=.42+4*i*data.step;a.play();show()}});
a.ontimeupdate=show;a.onseeked=show;show();
</script></html>"""


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["pair", "dial"])
    parser.add_argument("calibration", type=Path)
    parser.add_argument("wav", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    document = page(args.mode, args.calibration, args.wav)
    with args.out.open("x", encoding="utf-8") as out:
        out.write(document)
