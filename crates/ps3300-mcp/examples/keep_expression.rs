//! Reads how a WAV moves and writes it as an expression file, as voice_to_gesture's save_expression
//! does, with no server and no synth:
//!
//!     cargo run -p ps3300-mcp --example keep_expression -- take.wav "Rising hum" "what it is" out.json
//!
//! The app's own "Rising hum" was made so, from a generated hum.

use ps3300_audio::{voice, wav};
use ps3300_mcp::policy_tools::expression_of;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [take, name, made_from, out] = args.as_slice() else {
        return Err("give a WAV, a name, what it was made from and the file to write".into());
    };
    let (x, sr) = wav::read_mono(take.as_ref(), None)?;
    let e = expression_of(name, made_from, &voice::analyze(&x, sr))?;
    std::fs::write(out, e.to_text()).map_err(|why| format!("{out}: {why}"))
}
