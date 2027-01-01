//! A [`Painter`] on a Metal layer in no window (added in this copy), so a test can take the route a
//! window takes and read what the layer was given.

use objc2::rc::Retained;
use objc2_core_graphics::CGColorSpace;
use objc2_quartz_core::CAMetalLayer;

use super::{Painter, ViewportId};

/// The layer a painter draws to.
pub struct Layer(Retained<CAMetalLayer>);

impl Layer {
    /// The name of the colour space the system reads the layer in.
    pub fn space(&self) -> Option<String> {
        CGColorSpace::name(self.0.colorspace().as_deref()).map(|name| name.to_string())
    }

    /// Whether the layer asks for more light than white.
    pub fn extended(&self) -> bool {
        self.0.wantsExtendedDynamicRangeContent()
    }
}

impl Painter {
    /// As [`Painter::set_window`], with a layer of its own in place of a window.
    pub async fn set_offscreen(
        &mut self,
        viewport_id: ViewportId,
        size: [u32; 2],
    ) -> Result<Layer, crate::WgpuError> {
        let layer = CAMetalLayer::new();
        let target =
            wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(Retained::as_ptr(&layer).cast_mut().cast());
        // SAFETY: the pointer is to a live `CAMetalLayer`, and the surface retains it.
        let surface = unsafe { self.instance.create_surface_unsafe(target)? };
        self.add_surface(surface, viewport_id, size.into()).await?;
        Ok(Layer(layer))
    }
}
