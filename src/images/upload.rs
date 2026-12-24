//! Prepares an image file for sending to a model that takes image data.

use std::{io::Cursor, path::Path};

use image::ImageEncoder as _;

use super::{raster, store};

/// Larger images are scaled down by the model anyway, and cost time to send.
const MAX_EDGE: u32 = 2_000;
/// Base64 makes this a third larger, which stays below the usual 5 MB limit.
const MAX_BYTES: usize = 3_500_000;
/// The largest file that is read at all.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Upload {
    pub media_type: &'static str,
    pub bytes: Vec<u8>,
}

/// Reads an image. A small one is sent as it is, a large one is scaled down.
/// This can take a while, so call it away from the drawing thread.
pub(crate) fn prepare(path: &Path) -> Result<Upload, String> {
    let bytes = store::read_file(path, MAX_FILE_BYTES)?;
    let size = store::encoded_size(&bytes)?;
    if size.width.max(size.height) <= MAX_EDGE && bytes.len() <= MAX_BYTES {
        if let Some(media_type) = media_type(&bytes) {
            return Ok(Upload { media_type, bytes });
        }
    }
    let image = store::decode_image_bytes(&bytes)?;
    drop(bytes);
    let mut edge = MAX_EDGE.min(size.width.max(size.height));
    loop {
        let longest = u64::from(size.width.max(size.height));
        let scaled = |side: u32| {
            let side = u64::from(side) * u64::from(edge) / longest;
            u32::try_from(side).unwrap_or(edge).max(1)
        };
        let (width, height) = (scaled(size.width), scaled(size.height));
        let png = png(&raster::resample_rgba(&image, width, height), width, height)?;
        if png.len() <= MAX_BYTES {
            return Ok(Upload {
                media_type: "image/png",
                bytes: png,
            });
        }
        // Noise and photos barely compress as PNG, so the next try is smaller.
        edge = edge * 3 / 4;
        if edge < 64 {
            return Err("too large".to_string());
        }
    }
}

fn media_type(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Png => Some("image/png"),
        image::ImageFormat::Jpeg => Some("image/jpeg"),
        image::ImageFormat::Gif => Some("image/gif"),
        _ => None,
    }
}

fn png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let mut png = Cursor::new(Vec::new());
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|_| "could not be scaled".to_string())?;
    Ok(png.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &Path, width: u32, height: u32, pixel: impl Fn(u32, u32) -> u8) -> Vec<u8> {
        let rgba: Vec<u8> = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| [pixel(x, y), pixel(y, x), pixel(x, x), 255])
            .collect();
        let bytes = png(&rgba, width, height).unwrap();
        std::fs::write(dir.join("a.png"), &bytes).unwrap();
        bytes
    }

    #[test]
    fn a_small_image_is_sent_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = file(dir.path(), 30, 20, |x, _| x as u8);
        let upload = prepare(&dir.path().join("a.png")).unwrap();
        assert_eq!(upload.media_type, "image/png");
        assert_eq!(upload.bytes, bytes);
    }

    #[test]
    fn a_large_image_is_scaled_and_keeps_its_shape() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), 4_000, 1_000, |x, _| (x / 16) as u8);
        let upload = prepare(&dir.path().join("a.png")).unwrap();
        let size = store::encoded_size(&upload.bytes).unwrap();
        assert_eq!((size.width, size.height), (2_000, 500));
        assert!(upload.bytes.len() <= MAX_BYTES);
    }

    #[test]
    fn a_file_that_is_no_image_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        assert_eq!(prepare(&path).unwrap_err(), "not found");
        std::fs::write(&path, "text").unwrap();
        assert_eq!(prepare(&path).unwrap_err(), "unsupported image");
    }
}
