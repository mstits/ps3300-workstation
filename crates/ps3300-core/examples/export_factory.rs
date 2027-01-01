//! Regenerate `presets/*.json` from `ps3300_core::factory`.
//! Usage: `cargo run -p ps3300-core --example export_factory [output_dir]`

use std::path::PathBuf;

fn main() -> std::io::Result<()> {
    let dir = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../presets")
    });
    std::fs::create_dir_all(&dir)?;
    for (file, preset) in ps3300_core::factory::factory_presets() {
        let path = dir.join(file);
        std::fs::write(&path, preset.to_json() + "\n")?;
        eprintln!("wrote {}", path.display());
    }
    Ok(())
}
