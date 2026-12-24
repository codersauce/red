//! Loads and decodes images away from the drawing thread, and keeps their
//! pixels within a memory limit.
//!
//! The size comes from the file header at once, so a caller can reserve cells
//! before the pixels are ready. Sizes and errors stay known. Pixels go when
//! memory runs short and are read again the next time they are painted.

use std::{
    collections::HashMap,
    io::{Cursor, Read as _},
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    time::{Duration, SystemTime},
};

use super::{DecodedImage, PixelSize};

const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_IMAGE_EDGE: u32 = 8_192;
/// Enough for a screenshot of a 5K display, which has 59 MB of pixels.
const MAX_DECODER_BYTES: u64 = 128 * 1024 * 1024;
/// Memory for images that may be painted again soon.
const MEMORY_BUDGET: usize = 128 * 1024 * 1024;

const UNSUPPORTED: &str = "unsupported image";
const TOO_LARGE: &str = "too large";

/// Where an image comes from. Equal sources share their pixels.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ImageSource {
    /// A local file, by absolute path.
    File(PathBuf),
    /// An encoded image that has no file, such as one an agent made.
    #[allow(dead_code)] // Images in the conversation are the first caller.
    Bytes(ImageBytes),
    /// A download. Only Markdown buffers fetch images.
    Url(String),
}

/// An encoded image in memory. Equal content is the same image.
#[derive(Debug, Clone)]
pub(crate) struct ImageBytes {
    bytes: Arc<[u8]>,
    /// Computed once, because the store looks images up for every painted row.
    content: [u8; 32],
}

impl From<Vec<u8>> for ImageBytes {
    fn from(bytes: Vec<u8>) -> Self {
        use sha2::{Digest, Sha256};
        Self {
            content: Sha256::digest(&bytes).into(),
            bytes: bytes.into(),
        }
    }
}

impl PartialEq for ImageBytes {
    fn eq(&self, other: &Self) -> bool {
        self.content == other.content
    }
}

impl Eq for ImageBytes {}

impl std::hash::Hash for ImageBytes {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.content.hash(state);
    }
}

/// What is known about an image right now.
#[derive(Debug, Clone)]
pub(crate) enum ImageState {
    /// Not asked for, or its pixels were dropped to save memory.
    Idle,
    Loading,
    Ready(Arc<DecodedImage>),
    /// A short reason to show next to the image's name.
    Failed(String),
}

/// Tells whether a file changed since it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileVersion {
    modified: Option<SystemTime>,
    len: u64,
}

struct Entry {
    /// `None` for sources that never change.
    version: Option<FileVersion>,
    size: Option<PixelSize>,
    state: ImageState,
    /// The encoded image, unless it is a file. It stays when the pixels go, so
    /// that a download isn't repeated.
    encoded: Option<ImageBytes>,
    /// Counts this entry's jobs. An answer to an older job is ignored.
    job: u64,
    /// The frame that last looked at the file. An image paints many rows.
    checked: u64,
    last_used: u64,
}

impl Entry {
    fn new(version: Option<FileVersion>) -> Self {
        Self {
            version,
            size: None,
            state: ImageState::Idle,
            encoded: None,
            job: 0,
            checked: 0,
            last_used: 0,
        }
    }

    /// Memory it takes, or will take once it is decoded.
    fn bytes(&self) -> usize {
        let pixels = match (&self.state, self.size) {
            (ImageState::Loading | ImageState::Ready(_), Some(size)) => size.rgba_bytes(),
            _ => 0,
        };
        pixels + self.encoded.as_ref().map_or(0, |bytes| bytes.bytes.len())
    }
}

enum JobInput {
    File(PathBuf),
    Bytes(ImageBytes),
}

struct Job {
    source: ImageSource,
    job: u64,
    input: JobInput,
}

struct Outcome {
    source: ImageSource,
    job: u64,
    encoded: Option<ImageBytes>,
    result: Result<DecodedImage, String>,
}

pub(crate) struct ImageStore {
    entries: HashMap<ImageSource, Entry>,
    /// Counts frames. Images used in the current one are never dropped.
    frame: u64,
    budget: usize,
    epoch: u64,
    /// Starts with the first image and ends when the store is dropped.
    decoder: Option<mpsc::Sender<Job>>,
    outcomes: (mpsc::Sender<Outcome>, mpsc::Receiver<Outcome>),
}

impl ImageStore {
    pub(crate) fn new() -> Self {
        Self::with_budget(MEMORY_BUDGET)
    }

    fn with_budget(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            frame: 1,
            budget,
            epoch: 0,
            decoder: None,
            outcomes: mpsc::channel(),
        }
    }

    /// Changes whenever a size, an error or pixels become known.
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    pub(crate) fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    pub(crate) fn state(&self, source: &ImageSource) -> ImageState {
        self.entries
            .get(source)
            .map_or(ImageState::Idle, |entry| entry.state.clone())
    }

    pub(crate) fn size(&self, source: &ImageSource) -> Option<PixelSize> {
        self.entries.get(source).and_then(|entry| entry.size)
    }

    /// Learns the size of an image, or why it can't be shown, without decoding
    /// it. Notices a changed file, but looks only once per frame. The size of a
    /// download stays unknown until it arrives.
    pub(crate) fn track(&mut self, source: &ImageSource) {
        let (version, header) = match source {
            ImageSource::File(path) => {
                if let Some(entry) = self.entries.get_mut(source) {
                    if entry.checked == self.frame {
                        return;
                    }
                    entry.checked = self.frame;
                }
                let metadata = std::fs::metadata(path);
                let version = metadata.as_ref().ok().map(|metadata| FileVersion {
                    modified: metadata.modified().ok(),
                    len: metadata.len(),
                });
                if self
                    .entries
                    .get(source)
                    .is_some_and(|entry| entry.version == version)
                {
                    return;
                }
                let header = readable_file(metadata).and_then(|()| file_size(path));
                (version, header)
            }
            ImageSource::Bytes(bytes) => {
                if self.entries.contains_key(source) {
                    return;
                }
                (None, bounded(&bytes.bytes).and_then(encoded_size))
            }
            ImageSource::Url(_) => return,
        };
        // A change counts as a job of its own. Otherwise a job for the old file
        // could still answer when the new one can't be shown and starts none.
        let job = self.entries.get(source).map_or(0, |entry| entry.job + 1);
        let mut entry = Entry::new(version);
        entry.job = job;
        entry.checked = self.frame;
        match header {
            Ok(size) => entry.size = Some(size),
            Err(reason) => entry.state = ImageState::Failed(reason),
        }
        if let ImageSource::Bytes(bytes) = source {
            entry.encoded = Some(bytes.clone());
        }
        self.entries.insert(source.clone(), entry);
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Loads an image that may be needed soon, if that drops no other pixels.
    pub(crate) fn prefetch(&mut self, source: &ImageSource) {
        self.track(source);
        if !matches!(self.state(source), ImageState::Idle) {
            return;
        }
        let needed = self
            .size(source)
            .map_or(0, |size| size.rgba_bytes())
            .saturating_add(self.used_bytes());
        if needed <= self.budget {
            self.load(source);
        }
    }

    /// The pixels of an image that is being painted, if they are ready.
    /// Otherwise they are on their way and `poll` reports them.
    pub(crate) fn paint(&mut self, source: &ImageSource) -> Option<Arc<DecodedImage>> {
        self.track(source);
        self.load(source);
        let entry = self.entries.get_mut(source)?;
        entry.last_used = self.frame;
        match &entry.state {
            ImageState::Ready(image) => Some(Arc::clone(image)),
            _ => None,
        }
    }

    /// Takes in finished images. Returns whether the screen should be drawn
    /// again.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(outcome) = self.outcomes.1.try_recv() {
            changed |= self.finish(outcome);
        }
        changed
    }

    fn finish(&mut self, outcome: Outcome) -> bool {
        let Some(entry) = self
            .entries
            .get_mut(&outcome.source)
            .filter(|entry| entry.job == outcome.job)
        else {
            return false;
        };
        entry.encoded = outcome.encoded;
        entry.state = match outcome.result {
            Ok(image) => {
                entry.size = Some(image.size());
                ImageState::Ready(Arc::new(image))
            }
            Err(reason) => {
                entry.size = None;
                ImageState::Failed(reason)
            }
        };
        self.epoch = self.epoch.wrapping_add(1);
        self.drop_unused();
        true
    }

    fn load(&mut self, source: &ImageSource) {
        let entry = self
            .entries
            .entry(source.clone())
            .or_insert_with(|| Entry::new(None));
        if !matches!(entry.state, ImageState::Idle) {
            return;
        }
        entry.job += 1;
        entry.state = ImageState::Loading;
        let job = entry.job;
        let input = match (source, &entry.encoded) {
            (_, Some(bytes)) | (ImageSource::Bytes(bytes), None) => JobInput::Bytes(bytes.clone()),
            (ImageSource::File(path), None) => JobInput::File(path.clone()),
            (ImageSource::Url(url), None) => {
                self.download(url.clone(), job);
                return;
            }
        };
        let job = Job {
            source: source.clone(),
            job,
            input,
        };
        // Without a decoder the image stays "loading": its rows are blank, and
        // everything else on the screen keeps working.
        if let Some(decoder) = self.decoder() {
            let _ = decoder.send(job);
        }
        self.drop_unused();
    }

    fn download(&mut self, url: String, job: u64) {
        let outcomes = self.outcomes.0.clone();
        let decoder = self.decoder();
        let source = ImageSource::Url(url.clone());
        let fail = move |source, reason: &str| Outcome {
            source,
            job,
            encoded: None,
            result: Err(reason.to_string()),
        };
        let (Ok(runtime), Some(decoder)) = (tokio::runtime::Handle::try_current(), decoder) else {
            let _ = outcomes.send(fail(source, "download unavailable"));
            return;
        };
        runtime.spawn(async move {
            match fetch_remote(&url).await {
                Ok(bytes) => {
                    let _ = decoder.send(Job {
                        source,
                        job,
                        input: JobInput::Bytes(bytes.into()),
                    });
                }
                Err(reason) => {
                    let _ = outcomes.send(fail(source, &reason));
                }
            }
        });
    }

    fn decoder(&mut self) -> Option<mpsc::Sender<Job>> {
        if self.decoder.is_none() {
            let (jobs, queue) = mpsc::channel::<Job>();
            let outcomes = self.outcomes.0.clone();
            std::thread::Builder::new()
                .name("image-decoder".to_string())
                .spawn(move || {
                    for job in queue {
                        if outcomes.send(job.run()).is_err() {
                            return;
                        }
                    }
                })
                .ok()?;
            self.decoder = Some(jobs);
        }
        self.decoder.clone()
    }

    fn used_bytes(&self) -> usize {
        self.entries.values().map(Entry::bytes).sum()
    }

    /// Drops what was painted longest ago until the rest fits the budget. An
    /// encoded image outlives its pixels, because fetching it again is slow.
    fn drop_unused(&mut self) {
        let mut used = self.used_bytes();
        while used > self.budget {
            let frame = self.frame;
            let Some((source, entry)) = self
                .entries
                .iter_mut()
                .filter(|(_, entry)| entry.last_used != frame)
                .filter(|(_, entry)| match entry.state {
                    ImageState::Ready(_) => true,
                    ImageState::Loading => false,
                    ImageState::Idle | ImageState::Failed(_) => entry.encoded.is_some(),
                })
                .min_by_key(|(_, entry)| {
                    (
                        !matches!(entry.state, ImageState::Ready(_)),
                        entry.last_used,
                    )
                })
            else {
                return;
            };
            let before = entry.bytes();
            if matches!(entry.state, ImageState::Ready(_)) {
                entry.state = ImageState::Idle;
            } else if matches!(source, ImageSource::Bytes(_)) {
                // The source holds the same bytes, so the whole entry goes.
                let source = source.clone();
                self.entries.remove(&source);
                used -= before;
                continue;
            } else {
                entry.encoded = None;
            }
            used -= before - entry.bytes();
        }
    }

    /// Waits until every requested image is ready or has failed.
    #[cfg(test)]
    pub(crate) fn finish_loading(&mut self) {
        while self
            .entries
            .values()
            .any(|entry| matches!(entry.state, ImageState::Loading))
        {
            let outcome = self
                .outcomes
                .1
                .recv_timeout(Duration::from_secs(30))
                .expect("the decoder answers every job");
            self.finish(outcome);
        }
    }
}

impl Job {
    fn run(self) -> Outcome {
        let _span = crate::perf::PerfSpan::start("images:decode");
        let result = match &self.input {
            JobInput::File(path) => {
                read_file(path, MAX_IMAGE_BYTES as u64).and_then(|bytes| decode_image_bytes(&bytes))
            }
            JobInput::Bytes(bytes) => bounded(&bytes.bytes).and_then(decode_image_bytes),
        };
        if let Ok(image) = &result {
            image.content_hash();
        }
        Outcome {
            encoded: match self.input {
                JobInput::Bytes(bytes) => Some(bytes),
                JobInput::File(_) => None,
            },
            source: self.source,
            job: self.job,
            result,
        }
    }
}

fn readable_file(metadata: std::io::Result<std::fs::Metadata>) -> Result<(), String> {
    let reason = match metadata {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "not found",
        Err(_) => "unreadable",
        Ok(metadata) if !metadata.is_file() => "not a file",
        Ok(metadata) if metadata.len() > MAX_IMAGE_BYTES as u64 => TOO_LARGE,
        Ok(_) => return Ok(()),
    };
    Err(reason.to_string())
}

pub(crate) fn read_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let unreadable = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => "not found".to_string(),
        _ => "unreadable".to_string(),
    };
    let file = std::fs::File::open(path).map_err(unreadable)?;
    let mut bytes = Vec::new();
    // The file can grow after its length was checked.
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    if bytes.len() as u64 > max_bytes {
        return Err(TOO_LARGE.to_string());
    }
    Ok(bytes)
}

/// The size of the image in a file, or a short reason why it isn't one.
pub(crate) fn file_size(path: &Path) -> Result<PixelSize, String> {
    let file = std::fs::File::open(path).map_err(|_| "unreadable".to_string())?;
    header_size(std::io::BufReader::new(file))
}

fn bounded(bytes: &[u8]) -> Result<&[u8], String> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(TOO_LARGE.to_string());
    }
    Ok(bytes)
}

pub(crate) fn encoded_size(bytes: &[u8]) -> Result<PixelSize, String> {
    header_size(Cursor::new(bytes))
}

fn header_size(encoded: impl std::io::BufRead + std::io::Seek) -> Result<PixelSize, String> {
    let dimensions = crate::recovered_panic::catch(|| {
        image::ImageReader::new(encoded)
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()
    });
    match dimensions.flatten() {
        Some((width, height))
            if (1..=MAX_IMAGE_EDGE).contains(&width) && (1..=MAX_IMAGE_EDGE).contains(&height) =>
        {
            Ok(PixelSize { width, height })
        }
        _ => Err(UNSUPPORTED.to_string()),
    }
}

async fn fetch_remote(url: &str) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| "download unavailable".to_string())?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|_| "download failed".to_string())?;
    if !response.status().is_success() {
        return Err(format!("http {}", response.status()));
    }
    read_bounded_body(response, MAX_IMAGE_BYTES).await
}

/// Reads the body in chunks and stops as soon as it passes `max_bytes`.
async fn read_bounded_body(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "download failed".to_string())?
    {
        if !append_bounded(&mut bytes, &chunk, max_bytes) {
            return Err(TOO_LARGE.to_string());
        }
    }
    Ok(bytes)
}

fn append_bounded(bytes: &mut Vec<u8>, chunk: &[u8], max_bytes: usize) -> bool {
    if bytes.len().saturating_add(chunk.len()) > max_bytes {
        return false;
    }
    bytes.extend_from_slice(chunk);
    true
}

pub(crate) fn decode_image_bytes(bytes: &[u8]) -> Result<DecodedImage, String> {
    // A damaged file can make a decoder panic instead of returning an error.
    crate::recovered_panic::catch(|| decode_image(bytes))
        .unwrap_or_else(|| Err(UNSUPPORTED.to_string()))
}

fn decode_image(bytes: &[u8]) -> Result<DecodedImage, String> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| UNSUPPORTED.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_EDGE);
    limits.max_image_height = Some(MAX_IMAGE_EDGE);
    limits.max_alloc = Some(MAX_DECODER_BYTES);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| UNSUPPORTED.to_string())?;
    let rgba = decoded.to_rgba8();
    if rgba.width() == 0 || rgba.height() == 0 {
        return Err(UNSUPPORTED.to_string());
    }
    let (width, height) = rgba.dimensions();
    Ok(DecodedImage::new(width, height, rgba.into_raw()))
}

#[cfg(test)]
mod tests {
    use image::ImageEncoder as _;

    use super::*;

    #[test]
    fn decodes_a_generated_png() {
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[0, 255, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let decoded = decode_image_bytes(&png).unwrap();
        assert_eq!((decoded.width, decoded.height), (1, 1));
        assert_eq!(&decoded.rgba[..3], &[0, 255, 0]);
    }

    /// A 64 by 64 palette PNG with correct checksums whose palette ends inside its
    /// second color: signature, `IHDR`, `PLTE`, `tRNS`, `IDAT` and `IEND`.
    fn png_with_a_cut_off_palette() -> Vec<u8> {
        [
            b"\x89PNG\x0d\x0a\x1a\x0a".as_slice(),
            b"\x00\x00\x00\x0dIHDR\x00\x00\x00\x40\x00\x00\x00\x40\x08\x03\x00\x00\x00\x9d\xb7\x81\xec".as_slice(),
            b"\x00\x00\x00\x05PLTE\xff\x00\x00\x00\xff\x85\x00\xfc\x00".as_slice(),
            b"\x00\x00\x00\x03tRNS\x00\x00\x00\xfav\xc4\xde".as_slice(),
            b"\x00\x00\x00\x1bIDATx\xda\xed\xc1\x81\x00\x00\x00\x00\xc3\xa0\xf9S\xdf\xe0\x04U\x01\x00\x00\x00\x7c\x03\x10\x40\x00\x01\xbd\x3c\xb7\x8f".as_slice(),
            b"\x00\x00\x00\x00IEND\xaeB\x60\x82".as_slice(),
        ]
        .concat()
    }

    /// A picture of one gray, so that equal sizes can have different pixels.
    fn png(width: u32, height: u32, gray: u8) -> Vec<u8> {
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                &vec![gray; (width * height) as usize],
                width,
                height,
                image::ExtendedColorType::L8,
            )
            .unwrap();
        png
    }

    fn bytes(png: Vec<u8>) -> ImageSource {
        ImageSource::Bytes(png.into())
    }

    fn failure(store: &ImageStore, source: &ImageSource) -> Option<String> {
        match store.state(source) {
            ImageState::Failed(reason) => Some(reason),
            _ => None,
        }
    }

    #[test]
    fn a_png_with_a_cut_off_palette_is_an_unsupported_image() {
        let png = png_with_a_cut_off_palette();
        assert_eq!(decode_image_bytes(&png).unwrap_err(), UNSUPPORTED);

        // Files and encoded bytes both end up as a note next to the alt text.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("damaged.png");
        std::fs::write(&path, &png).unwrap();
        let mut store = ImageStore::new();
        for source in [ImageSource::File(path), bytes(png)] {
            assert!(store.paint(&source).is_none());
            store.finish_loading();
            assert_eq!(failure(&store, &source).as_deref(), Some(UNSUPPORTED));
            assert_eq!(store.size(&source), None);
        }
    }

    #[test]
    fn the_size_is_known_before_the_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        std::fs::write(&path, png(30, 20, 9)).unwrap();
        let mut store = ImageStore::new();
        for source in [ImageSource::File(path), bytes(png(30, 20, 8))] {
            let size = PixelSize {
                width: 30,
                height: 20,
            };
            store.track(&source);
            assert_eq!(store.size(&source), Some(size));
            assert!(matches!(store.state(&source), ImageState::Idle));
            store.prefetch(&source);
            assert!(matches!(store.state(&source), ImageState::Loading));
            store.finish_loading();
            assert_eq!(store.paint(&source).unwrap().size(), size);
        }
    }

    #[test]
    fn files_that_cannot_be_images_say_why() {
        let dir = tempfile::tempdir().unwrap();
        let large = dir.path().join("large.png");
        let file = std::fs::File::create(&large).unwrap();
        file.set_len(MAX_IMAGE_BYTES as u64 + 1).unwrap();
        let text = dir.path().join("text.png");
        std::fs::write(&text, "not a picture").unwrap();
        let mut store = ImageStore::new();
        for (path, reason) in [
            (dir.path().join("missing.png"), "not found"),
            (dir.path().to_path_buf(), "not a file"),
            (large, TOO_LARGE),
            (text, UNSUPPORTED),
        ] {
            let source = ImageSource::File(path);
            store.track(&source);
            assert_eq!(failure(&store, &source).as_deref(), Some(reason));
        }
    }

    #[test]
    fn a_changed_file_is_read_again_and_an_old_answer_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        let source = ImageSource::File(path.clone());
        let mut store = ImageStore::new();
        assert!(store.paint(&source).is_none());
        assert_eq!(failure(&store, &source).as_deref(), Some("not found"));

        std::fs::write(&path, png(10, 10, 1)).unwrap();
        assert!(store.paint(&source).is_none());
        assert_eq!(
            failure(&store, &source).as_deref(),
            Some("not found"),
            "one look per frame"
        );
        store.begin_frame();
        assert!(store.paint(&source).is_none());
        // The first job is still on its way when the file changes again.
        let old = store.outcomes.1.recv().unwrap();
        std::fs::write(&path, png(40, 10, 2)).unwrap();
        store.begin_frame();
        assert!(store.paint(&source).is_none());
        assert!(!store.finish(old));
        store.finish_loading();
        assert_eq!(store.paint(&source).unwrap().width, 40);
    }

    #[test]
    fn a_file_that_goes_bad_while_it_loads_does_not_show_its_old_picture() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        let source = ImageSource::File(path.clone());
        let mut store = ImageStore::new();
        for (damage, reason) in [(None, "not found"), (Some("damaged"), UNSUPPORTED)] {
            std::fs::write(&path, png(10, 10, 1)).unwrap();
            store.begin_frame();
            assert!(store.paint(&source).is_none());
            let old = store.outcomes.1.recv().unwrap();
            match damage {
                Some(text) => std::fs::write(&path, text).unwrap(),
                None => std::fs::remove_file(&path).unwrap(),
            }
            store.begin_frame();
            assert!(store.paint(&source).is_none());
            assert!(!store.finish(old));
            assert_eq!(failure(&store, &source).as_deref(), Some(reason));
            assert_eq!(store.size(&source), None);
        }
    }

    #[test]
    fn pixels_painted_longest_ago_make_room_and_come_back() {
        let one = PixelSize {
            width: 10,
            height: 10,
        }
        .rgba_bytes();
        let encoded: Vec<_> = (0..3).map(|gray| png(10, 10, gray)).collect();
        let kept = encoded.iter().map(Vec::len).sum::<usize>();
        let mut store = ImageStore::with_budget(2 * one + kept);
        let images: Vec<_> = encoded.into_iter().map(bytes).collect();
        for image in &images {
            store.begin_frame();
            store.paint(image);
            store.finish_loading();
        }
        assert!(matches!(store.state(&images[0]), ImageState::Idle));
        assert!(matches!(store.state(&images[1]), ImageState::Ready(_)));
        assert!(store.size(&images[0]).is_some(), "its rows stay reserved");

        // Loading ahead doesn't push out anything, so a long document settles.
        store.prefetch(&images[0]);
        assert!(matches!(store.state(&images[0]), ImageState::Idle));

        store.begin_frame();
        assert!(store.paint(&images[0]).is_none());
        store.finish_loading();
        assert_eq!(store.paint(&images[0]).unwrap().rgba[0], 0);
        assert!(matches!(store.state(&images[1]), ImageState::Idle));

        // What one frame shows stays, even over the budget.
        store.begin_frame();
        for image in &images {
            store.paint(image);
        }
        store.finish_loading();
        assert!(images.iter().all(|image| store.paint(image).is_some()));
    }

    #[test]
    fn an_image_without_a_file_counts_and_is_forgotten_when_memory_runs_short() {
        let encoded = png(10, 10, 1);
        let first = bytes(encoded.clone());
        let mut store = ImageStore::with_budget(encoded.len());
        store.track(&first);
        assert_eq!(store.used_bytes(), encoded.len());
        store.paint(&first);
        store.finish_loading();
        assert!(store.used_bytes() > encoded.len());

        store.begin_frame();
        let second = bytes(png(10, 10, 2));
        store.paint(&second);
        store.finish_loading();
        assert_eq!(store.entries.len(), 1, "only the visible one is left");
        assert!(store.size(&first).is_none());
        store.paint(&first);
        store.finish_loading();
        assert_eq!(store.paint(&first).unwrap().rgba[0], 1);
    }

    #[test]
    fn a_download_needs_the_background_runtime() {
        let mut store = ImageStore::new();
        let source = ImageSource::Url("https://example.invalid/a.png".to_string());
        store.prefetch(&source);
        store.finish_loading();
        assert_eq!(
            failure(&store, &source).as_deref(),
            Some("download unavailable")
        );
    }

    #[test]
    fn bounded_append_stops_before_the_cap() {
        let mut bytes = vec![1, 2, 3];
        assert!(append_bounded(&mut bytes, &[4, 5], 5));
        assert_eq!(bytes, vec![1, 2, 3, 4, 5]);
        assert!(!append_bounded(&mut bytes, &[6], 5));
        assert_eq!(bytes, vec![1, 2, 3, 4, 5]);
    }

    #[tokio::test]
    async fn remote_body_stops_when_it_exceeds_the_image_cap() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = socket.read(&mut buf).await;
            let body = "x".repeat(48);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let response = client
            .get(format!("http://{addr}/a.png"))
            .send()
            .await
            .unwrap();
        let error = read_bounded_body(response, 16).await.unwrap_err();
        assert_eq!(error, "too large");
        server.await.unwrap();
    }
}
