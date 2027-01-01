# A changed copy of egui-wgpu

This folder is the egui-wgpu 0.38.0 package from [crates.io](https://crates.io/crates/egui-wgpu/0.38.0),
changed by the PS-3300 Workstation project. The original is `crates/egui-wgpu` in
[emilk/egui](https://github.com/emilk/egui), commit `21a8dcf42b84f2e8cbdcfd8b2b414488535d0d67`. The
`README.md` here is the original's.

## Licence

The original is offered under MIT or Apache-2.0. The package on crates.io carries neither text, so
[LICENSE-APACHE](LICENSE-APACHE) was added here. This project uses the copy under Apache-2.0.

## What was changed, in December 2026

| File | Change |
| :--- | :--- |
| `src/lib.rs` | `WgpuConfiguration::target_format` asks for a surface format, and `SurfaceConfig::color_space` for the colour space its values are read in. A format the surface does not offer is logged, and egui's own choice is used |
| `src/winit.rs` | The colour space is set on the surface where it is offered, and logged once where it is not |
| `src/winit/offscreen.rs` | New, for tests: a painter on a Metal layer in no window |
| `Cargo.toml` | The `offscreen` feature and the three macOS packages it needs |

`Cargo.lock` and `Cargo.toml.orig` of the package are left out. Every other file is as published.
[The window's colour](../../docs/development.md#the-windows-colour) says why the changes are needed.
