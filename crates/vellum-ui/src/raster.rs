//! Pure-Rust raster image decoding (PNG, JPEG, BMP) with strict dimension and
//! byte-count limits, plus a lightweight per-key `egui::TextureHandle` cache
//! so apps avoid re-decoding images on every frame.

use eframe::egui;
use image::{ImageFormat, ImageReader, Limits};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;

/// Maximum allowed raster width or height in pixels.
pub const MAX_RASTER_DIM: u32 = 8192;

/// Maximum allowed encoded file/payload size and decoded RGBA buffer size in bytes (32 MiB).
pub const MAX_RASTER_BYTES: usize = 32 * 1024 * 1024;

/// A decoded 8-bit unmultiplied RGBA image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DecodedImage {
    /// Converts the RGBA buffer to packed RGB bytes (for PDF embedding APIs such as
    /// `vellum-pdf::draw_image_rgb`).
    pub fn to_rgb(&self) -> Vec<u8> {
        let pixel_count = self.rgba.len() / 4;
        let mut rgb = Vec::with_capacity(pixel_count * 3);
        for px in self.rgba.chunks_exact(4) {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        }
        rgb
    }

    /// Converts this image into an `egui::ColorImage`.
    pub fn to_color_image(&self) -> egui::ColorImage {
        egui::ColorImage::from_rgba_unmultiplied(
            [self.width as usize, self.height as usize],
            &self.rgba,
        )
    }
}

fn validate_dimensions(width: u32, height: u32) -> Result<usize, String> {
    if width == 0 || height == 0 {
        return Err("image has zero width or height".to_string());
    }
    if width > MAX_RASTER_DIM || height > MAX_RASTER_DIM {
        return Err(format!(
            "image dimensions {width}x{height} exceed limit of {MAX_RASTER_DIM}px"
        ));
    }
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "image dimensions overflow".to_string())?;
    let byte_count = pixel_count
        .checked_mul(4)
        .ok_or_else(|| "image RGBA byte count overflow".to_string())?;
    if byte_count > MAX_RASTER_BYTES {
        return Err(format!(
            "decoded image size ({byte_count} bytes) exceeds limit of {MAX_RASTER_BYTES} bytes"
        ));
    }
    Ok(byte_count)
}

fn strict_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_RASTER_DIM);
    limits.max_image_height = Some(MAX_RASTER_DIM);
    limits.max_alloc = Some(MAX_RASTER_BYTES as u64);
    limits
}

/// Decodes a PNG, JPEG, or BMP image from raw bytes into RGBA8, enforcing
/// [`MAX_RASTER_DIM`] and [`MAX_RASTER_BYTES`] bounds to guard against
/// decompression bombs and OOM allocations.
pub fn decode_image_bytes(bytes: &[u8]) -> Result<DecodedImage, String> {
    if bytes.is_empty() {
        return Err("image data is empty".to_string());
    }
    if bytes.len() > MAX_RASTER_BYTES {
        return Err(format!(
            "encoded image size ({} bytes) exceeds limit of {MAX_RASTER_BYTES} bytes",
            bytes.len()
        ));
    }

    let guessed = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("failed to detect image format: {e}"))?;
    let format = guessed
        .format()
        .ok_or_else(|| "unrecognized or unsupported image format".to_string())?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp
    ) {
        return Err(format!("unsupported image format: {format:?}"));
    }

    let mut dim_reader = ImageReader::with_format(Cursor::new(bytes), format);
    dim_reader.limits(strict_limits());
    let (width, height) = dim_reader
        .into_dimensions()
        .map_err(|e| format!("failed to read image dimensions: {e}"))?;
    let expected_bytes = validate_dimensions(width, height)?;

    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(strict_limits());
    let dynamic = reader
        .decode()
        .map_err(|e| format!("failed to decode image: {e}"))?;

    let rgba_img = dynamic.into_rgba8();
    let (actual_w, actual_h) = rgba_img.dimensions();
    if actual_w != width || actual_h != height {
        return Err(format!(
            "decoded dimensions {actual_w}x{actual_h} did not match header {width}x{height}"
        ));
    }
    let rgba = rgba_img.into_raw();
    if rgba.len() != expected_bytes {
        return Err(format!(
            "decoded byte count {} did not match expected {expected_bytes}",
            rgba.len()
        ));
    }

    Ok(DecodedImage {
        width,
        height,
        rgba,
    })
}

/// Reads and decodes a PNG, JPEG, or BMP file from disk, checking the file size
/// against [`MAX_RASTER_BYTES`] before loading it into memory.
pub fn decode_image_file(path: &Path) -> Result<DecodedImage, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("failed to stat image '{}': {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "image path '{}' is not a regular file",
            path.display()
        ));
    }
    if meta.len() > MAX_RASTER_BYTES as u64 {
        return Err(format!(
            "image file '{}' ({} bytes) exceeds limit of {MAX_RASTER_BYTES} bytes",
            path.display(),
            meta.len()
        ));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| format!("failed to read image '{}': {e}", path.display()))?;
    decode_image_bytes(&bytes)
}

/// Caches uploaded `egui::TextureHandle` entries by string key so raster images
/// are decoded and uploaded once rather than every frame.
#[derive(Default)]
pub struct ImageTextureCache {
    textures: HashMap<String, egui::TextureHandle>,
}

impl ImageTextureCache {
    /// Creates an empty texture cache.
    pub fn new() -> Self {
        Self {
            textures: HashMap::new(),
        }
    }

    /// Returns the cached texture for `key`, or decodes `bytes` and uploads it once.
    pub fn get_or_load_bytes(
        &mut self,
        ctx: &egui::Context,
        key: &str,
        bytes: &[u8],
    ) -> Result<&egui::TextureHandle, String> {
        if !self.textures.contains_key(key) {
            let decoded = decode_image_bytes(bytes)?;
            let handle =
                ctx.load_texture(key, decoded.to_color_image(), egui::TextureOptions::LINEAR);
            self.textures.insert(key.to_string(), handle);
        }
        Ok(self.textures.get(key).expect("texture just inserted"))
    }

    /// Returns the cached texture for `path`, or reads, decodes, and uploads it once.
    pub fn get_or_load_file(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
    ) -> Result<&egui::TextureHandle, String> {
        let key = path.to_string_lossy().into_owned();
        if !self.textures.contains_key(&key) {
            let decoded = decode_image_file(path)?;
            let handle =
                ctx.load_texture(&key, decoded.to_color_image(), egui::TextureOptions::LINEAR);
            self.textures.insert(key.clone(), handle);
        }
        Ok(self.textures.get(&key).expect("texture just inserted"))
    }

    /// Removes a single cached texture by key.
    pub fn remove(&mut self, key: &str) -> Option<egui::TextureHandle> {
        self.textures.remove(key)
    }

    /// Clears all cached textures.
    pub fn clear(&mut self) {
        self.textures.clear();
    }

    /// Returns the number of cached textures.
    pub fn len(&self) -> usize {
        self.textures.len()
    }

    /// Returns `true` if no textures are cached.
    pub fn is_empty(&self) -> bool {
        self.textures.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::png::PngEncoder;
    use image::{ColorType, ImageEncoder};
    use std::path::PathBuf;

    fn encode_test_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        PngEncoder::new(&mut buf)
            .write_image(rgba, width, height, ColorType::Rgba8.into())
            .expect("encode test PNG");
        buf
    }

    #[test]
    fn decode_2x2_png_roundtrip() {
        let rgba = [
            255, 0, 0, 255, // red
            0, 255, 0, 128, // green semi-transparent
            0, 0, 255, 255, // blue
            10, 20, 30, 0, // dark transparent
        ];
        let png = encode_test_png(2, 2, &rgba);
        let decoded = decode_image_bytes(&png).expect("decode valid 2x2 PNG");
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 2);
        assert_eq!(decoded.rgba, rgba);
        assert_eq!(
            decoded.to_rgb(),
            vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 10, 20, 30]
        );
    }

    #[test]
    fn decode_corrupt_and_truncated_bytes_return_err() {
        assert!(decode_image_bytes(&[]).is_err());
        assert!(decode_image_bytes(b"not an image at all").is_err());

        let valid_png = encode_test_png(2, 2, &[0u8; 16]);
        let truncated = &valid_png[..valid_png.len() / 2];
        assert!(decode_image_bytes(truncated).is_err());
        assert!(decode_image_bytes(&valid_png[..8]).is_err());
    }

    #[test]
    fn decode_invalid_bmp_jpeg_and_missing_file_return_err() {
        let bad_bmp = b"BM\x00\x00\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00truncated";
        assert!(decode_image_bytes(bad_bmp).is_err());

        let bad_jpeg = b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00\x01truncated";
        assert!(decode_image_bytes(bad_jpeg).is_err());

        let missing = PathBuf::from("nonexistent_vellum_test_image_12345.png");
        assert!(decode_image_file(&missing).is_err());
    }

    #[test]
    fn texture_cache_basics() {
        let mut cache = ImageTextureCache::new();
        assert_eq!(cache.len(), 0);
        assert!(cache.is_empty());
        assert!(cache.remove("missing").is_none());
        cache.clear();
        assert_eq!(cache.len(), 0);
        assert!(cache.is_empty());
    }
}
