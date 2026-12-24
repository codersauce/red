//! Prepares an image file for sending to a model that takes image data.

use std::path::{Path, PathBuf};

use image::ImageEncoder as _;

use super::{raster, store};

/// Larger images are scaled down by the model anyway, and cost time to send.
const MAX_EDGE: u32 = 2_000;
/// Base64 makes this a third larger, which stays below the usual 5 MB limit.
const MAX_BYTES: usize = 3_500_000;
/// A picture in fewer bytes than this shows too little to be of use.
const MIN_BYTES: usize = 60_000;
/// The smallest longer side that a picture is scaled down to.
const MIN_EDGE: u32 = 64;
/// The largest file that is read at all.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const JPEG_QUALITY: u8 = 85;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Upload {
    pub media_type: &'static str,
    pub bytes: Vec<u8>,
}

/// Reads the images of one message, which may take `room` bytes together. Small
/// ones are sent as they are. The large ones share what is left and are scaled
/// down to it, and the last ones stay out if that would leave too little to see.
/// This can take a while, so call it away from the drawing thread.
pub(crate) fn prepare(paths: &[PathBuf], room: usize) -> Vec<Result<Upload, String>> {
    let mut uploads: Vec<_> = paths.iter().map(|path| shrink(path, MAX_BYTES)).collect();
    let share = loop {
        let sizes = uploads.iter().flatten().map(|upload| upload.bytes.len());
        let share = fair_share(sizes.collect(), room);
        if share >= MIN_BYTES {
            break share;
        }
        if let Some(last) = uploads.iter_mut().rfind(|upload| upload.is_ok()) {
            *last = Err("too many images in one message".to_string());
        }
    };
    for (upload, path) in uploads.iter_mut().zip(paths) {
        if upload.as_ref().is_ok_and(|it| it.bytes.len() > share) {
            *upload = shrink(path, share);
        }
    }
    uploads
}

/// The most that one of these sizes may take, so that all fit into `room`.
fn fair_share(mut sizes: Vec<usize>, mut room: usize) -> usize {
    sizes.sort_unstable();
    let count = sizes.len();
    for (index, size) in sizes.into_iter().enumerate() {
        let share = room / (count - index);
        if size > share {
            return share;
        }
        room -= size;
    }
    usize::MAX
}

/// Reads an image, and scales it down if it is larger than the limits.
fn shrink(path: &Path, max_bytes: usize) -> Result<Upload, String> {
    let bytes = store::read_file(path, MAX_FILE_BYTES)?;
    let size = store::encoded_size(&bytes)?;
    if size.width.max(size.height) <= MAX_EDGE && bytes.len() <= max_bytes {
        if let Some(media_type) = media_type(&bytes) {
            return Ok(Upload { media_type, bytes });
        }
    }
    let image = store::decode_image_bytes(&bytes)?;
    drop(bytes);
    let longest = size.width.max(size.height);
    let mut edge = MAX_EDGE.min(longest);
    loop {
        let scaled = |side: u32| {
            let side = u64::from(side) * u64::from(edge) / u64::from(longest);
            u32::try_from(side).unwrap_or(edge).max(1)
        };
        let (width, height) = (scaled(size.width), scaled(size.height));
        let rgba = raster::resample_rgba(&image, width, height);
        // Text stays sharp as PNG, but photos barely compress that way.
        for encode in [png, jpeg] {
            if let Some(upload) = encode(&rgba, width, height)? {
                if upload.bytes.len() <= max_bytes {
                    return Ok(upload);
                }
            }
        }
        edge = edge * 3 / 4;
        if edge < MIN_EDGE {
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

fn png(rgba: &[u8], width: u32, height: u32) -> Result<Option<Upload>, String> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|_| "could not be scaled".to_string())?;
    Ok(Some(Upload {
        media_type: "image/png",
        bytes,
    }))
}

/// Nothing for a picture with transparent parts, which JPEG can't store.
fn jpeg(rgba: &[u8], width: u32, height: u32) -> Result<Option<Upload>, String> {
    let (pixels, _) = rgba.as_chunks::<4>();
    if pixels.iter().any(|pixel| pixel[3] != u8::MAX) {
        return Ok(None);
    }
    let rgb: Vec<u8> = pixels
        .iter()
        .flat_map(|[red, green, blue, _]| [*red, *green, *blue])
        .collect();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY)
        .write_image(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|_| "could not be scaled".to_string())?;
    Ok(Some(Upload {
        media_type: "image/jpeg",
        bytes,
    }))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn file(dir: &Path, width: u32, height: u32, pixel: impl Fn(u32, u32) -> u8) -> Vec<u8> {
        let rgba: Vec<u8> = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| [pixel(x, y), pixel(y, x), pixel(x, x), 255])
            .collect();
        let bytes = png(&rgba, width, height).unwrap().unwrap().bytes;
        std::fs::write(dir.join("a.png"), &bytes).unwrap();
        bytes
    }

    #[test]
    fn a_small_image_is_sent_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = file(dir.path(), 30, 20, |x, _| x as u8);
        let upload = shrink(&dir.path().join("a.png"), MAX_BYTES).unwrap();
        assert_eq!(upload.media_type, "image/png");
        assert_eq!(upload.bytes, bytes);
    }

    #[test]
    fn a_large_image_is_scaled_and_keeps_its_shape() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), 4_000, 1_000, |x, _| (x / 16) as u8);
        let upload = shrink(&dir.path().join("a.png"), MAX_BYTES).unwrap();
        let size = store::encoded_size(&upload.bytes).unwrap();
        assert_eq!((size.width, size.height), (2_000, 500));
        assert!(upload.bytes.len() <= MAX_BYTES);
    }

    #[test]
    fn a_file_that_is_no_image_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        assert_eq!(shrink(&path, MAX_BYTES).unwrap_err(), "not found");
        std::fs::write(&path, "text").unwrap();
        assert_eq!(shrink(&path, MAX_BYTES).unwrap_err(), "unsupported image");
    }

    /// A picture that compresses badly, like a photo.
    pub(crate) fn noise(edge: u32, alpha: u8) -> Vec<u8> {
        let mut state = 7_u32;
        let mut random = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        };
        let rgba: Vec<u8> = (0..edge * edge)
            .flat_map(|_| [random(), random(), random(), alpha])
            .collect();
        png(&rgba, edge, edge).unwrap().unwrap().bytes
    }

    #[test]
    fn large_images_share_the_room_that_small_ones_leave() {
        assert_eq!(fair_share(vec![], 0), usize::MAX);
        assert_eq!(fair_share(vec![10, 20, 30], 60), usize::MAX);
        assert_eq!(fair_share(vec![90, 10, 70], 90), 40);

        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<_> = (0..4)
            .map(|index| dir.path().join(format!("{index}.png")))
            .collect();
        let small = noise(40, 255);
        for (path, bytes) in paths.iter().zip([
            noise(400, 255),
            small.clone(),
            noise(400, 9),
            noise(400, 255),
        ]) {
            std::fs::write(path, bytes).unwrap();
        }
        let kinds = |uploads: &[Result<Upload, String>]| -> Vec<String> {
            uploads
                .iter()
                .map(|upload| match upload {
                    Ok(upload) => upload.media_type.to_string(),
                    Err(reason) => reason.clone(),
                })
                .collect()
        };
        let room = 3 * 100_000;
        let uploads = prepare(&paths, room);
        assert_eq!(
            kinds(&uploads),
            ["image/jpeg", "image/png", "image/png", "image/jpeg"]
        );
        let used: usize = uploads.iter().flatten().map(|it| it.bytes.len()).sum();
        assert!(used <= room, "{used}");
        assert_eq!(uploads[1].as_ref().unwrap().bytes, small);

        // Better two pictures that show something than three that don't.
        let uploads = prepare(&paths, 2 * MIN_BYTES + small.len());
        let left_out = "too many images in one message";
        assert_eq!(
            kinds(&uploads),
            ["image/jpeg", "image/png", "image/png", left_out]
        );
        assert_eq!(kinds(&prepare(&paths, 0)), [left_out; 4]);
    }
}
