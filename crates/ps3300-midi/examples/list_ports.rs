//! Print the MIDI ports macOS (or ALSA, or WinMM) reports, and which one the
//! workstation would pick. Run with
//! `cargo run -p ps3300-midi --example list_ports [NAME]`, where NAME is the
//! same override `--midi-port` takes.

fn main() {
    use ps3300_midi::ports::{Direction, list_input_ports, list_output_ports, pick_port};
    let wanted = std::env::args().nth(1);
    let outs = list_output_ports();
    let ins = list_input_ports();
    if outs.is_empty() {
        eprintln!("No MIDI output ports found.");
    }
    let out_pick = pick_port(&outs, wanted.as_deref(), Direction::Out);
    let in_pick = pick_port(&ins, wanted.as_deref(), Direction::In);
    for (i, name) in outs.iter().enumerate() {
        eprintln!("out: {name}{}", if out_pick == Some(i) { "  <- the workstation uses this" } else { "" });
    }
    for (i, name) in ins.iter().enumerate() {
        eprintln!("in:  {name}{}", if in_pick == Some(i) { "  <- the workstation uses this" } else { "" });
    }
}
