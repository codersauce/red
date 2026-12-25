//! Images for any part of the screen: detection, loading, resampling, encoding.
//!
//! This module doesn't know who shows an image. Callers name an
//! [`ImageSource`], reserve cells from its size, and paint once its pixels are
//! ready. The editor decides what is visible in `editor::image_frame`.

pub(crate) mod encode;
pub(crate) mod raster;
pub(crate) mod store;
pub(crate) mod terminal;
pub(crate) mod upload;

pub(crate) use raster::DecodedImage;
pub(crate) use store::{ImageSource, ImageState, ImageStore};
pub(crate) use terminal::{ImageOutput, TerminalGraphics};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum GraphicsProtocol {
    Kitty,
    Iterm2,
    Sixel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImagePresentation {
    Graphics(GraphicsProtocol),
    Halfblocks,
    Placeholder,
}

/// Width and height of an image in its own pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PixelSize {
    pub width: u32,
    pub height: u32,
}

impl PixelSize {
    /// Memory for the decoded pixels, four bytes each.
    fn rgba_bytes(self) -> usize {
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4)
    }
}

/// Cell size in pixels. `10×20` is the stand-in when a multiplexer reports 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CellPixels {
    pub width: u16,
    pub height: u16,
}

impl Default for CellPixels {
    fn default() -> Self {
        Self {
            width: 10,
            height: 20,
        }
    }
}

impl CellPixels {
    pub(crate) fn measured(width: u16, height: u16) -> Self {
        if width == 0 || height == 0 {
            Self::default()
        } else {
            Self {
                width: width.clamp(1, 128),
                height: height.clamp(1, 256),
            }
        }
    }
}
