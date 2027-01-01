//! `ps3300 --spike` must refuse to start while something answers on the MCP
//! port, before it opens MIDI or audio, and say so on stderr only.
//!
//! The run also passes `--no-midi`, so if the port check ever stops working
//! the binary refuses for that reason instead and never reaches the synth:
//! the test then fails on the message rather than touching hardware.

use std::process::Command;

#[test]
fn a_spike_refuses_while_the_app_port_answers() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let out_dir = std::env::temp_dir().join(format!("ps3300-spike-refusal-{}", std::process::id()));
    let out = Command::new(env!("CARGO_BIN_EXE_ps3300"))
        .args(["--spike", "latency", "--no-midi", "--port", &port.to_string(), "--out"])
        .arg(&out_dir)
        .output()
        .expect("run ps3300");
    drop(listener);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "it must not run: {stderr}");
    assert!(out.stdout.is_empty(), "stdout stays empty: {:?}", String::from_utf8_lossy(&out.stdout));
    assert!(stderr.contains(&format!("127.0.0.1:{port}")), "names the port that answered: {stderr}");
    assert!(!out_dir.exists(), "nothing is written before the check");
}
