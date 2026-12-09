//! Draws [`piney_draw::Frame`]s as the GS draws them, on wgpu, into the game's
//! own 512 x 448 frame buffer in the art's gamma (only [`Presenter`]
//! linearises, stretching to 4:3). Geometry is the CPU's ([`convert`], moved
//! half a pixel for the top-left rule); pixels the shader's; blending the
//! pipeline's ([`convert::blend_state`], GS Z as depth). A frame-buffer
//! texture ends the render pass and copies its rectangle. Not modelled: a
//! failing alpha test's FB_ONLY / RGB_ONLY sparing depth and alpha (here they
//! write them with the colour), dithering, 8-bit rounding in the pipeline.
//! The frame's vertices go in kept buffers within the device's size limit;
//! a lost device stops the drawing until [`Gs::renewed`] (worklog 408).
// A library reports through its caller, never on stdout.
#![deny(clippy::print_stdout)]
#![forbid(unsafe_code)]


pub mod assets;
pub mod convert;
#[cfg(feature = "gpu")]
mod gpu;
pub mod png;
#[cfg(feature = "gpu")]
mod shadow;

pub use assets::Assets;
#[cfg(feature = "gpu")]
pub use gpu::*;
