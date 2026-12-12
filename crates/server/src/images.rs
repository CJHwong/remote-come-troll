//! Only compact PNG or JPEG bytes travel to a pane's machine. Both transmission
//! paths use the same validation and private, expiring store.
use image::{
    DynamicImage, ImageFormat, ImageReader, codecs::jpeg::JpegEncoder, imageops::FilterType,
};
use std::{
    fs,
    io::{self, Cursor, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;

pub const MAX_EDGE: u32 = 1280;
pub const MAX_BYTES: usize = 256 * 1024;
pub const MAX_SOURCE: usize = 25 * 1024 * 1024;
pub const MAX_COUNT: usize = 4;
const DAY: Duration = Duration::from_secs(86400);
const INVALID: &str = "Use a readable PNG or JPEG image.";

fn decode(data: &[u8], edge: u32, max_pixels: u64) -> Result<(DynamicImage, ImageFormat), String> {
    let format = image::guess_format(data).map_err(|_| INVALID)?;
    if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png) {
        return Err(INVALID.into());
    }
    let reader = || ImageReader::with_format(Cursor::new(data), format);
    let (w, h) = reader().into_dimensions().map_err(|_| INVALID)?;
    if w == 0 || h == 0 || w.max(h) > edge || u64::from(w) * u64::from(h) > max_pixels {
        return Err("Image dimensions exceed the limit.".into());
    }
    let mut r = reader();
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(edge);
    limits.max_image_height = Some(edge);
    limits.max_alloc = Some(max_pixels * 8 + 16 * 1024 * 1024);
    r.limits(limits);
    Ok((r.decode().map_err(|_| INVALID)?, format))
}

fn flatten(image: &DynamicImage) -> image::RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let mut rgb = image::RgbImage::from_pixel(image.width(), image.height(), image::Rgb([255; 3]));
    for (out, src) in rgb.pixels_mut().zip(image.to_rgba8().pixels()) {
        let a = u16::from(src[3]);
        for c in 0..3 {
            out[c] = ((u16::from(src[c]) * a + 255 * (255 - a) + 127) / 255) as u8;
        }
    }
    rgb
}

/// Encode again even for a small clipboard image so metadata stays local.
/// A screenshot with large solid areas can be smaller and sharper as PNG.
pub fn compact(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() > MAX_SOURCE {
        return Err("The clipboard image exceeds 25 MiB.".into());
    }
    let (source, format) = decode(data, 16384, 64_000_000)?;
    let mut frame = if source.width().max(source.height()) > MAX_EDGE {
        source.resize(MAX_EDGE, MAX_EDGE, FilterType::Triangle)
    } else {
        source
    };
    for quality in [76, 68, 62, 56, 50] {
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode_image(&flatten(&frame))
            .map_err(|_| INVALID)?;
        if quality == 76 && format == ImageFormat::Png {
            let mut png = Cursor::new(Vec::new());
            frame
                .write_to(&mut png, ImageFormat::Png)
                .map_err(|_| INVALID)?;
            let png = png.into_inner();
            if png.len() <= MAX_BYTES
                && (png.len() < jpeg.len()
                    || (frame.color().has_alpha() && png.len() <= jpeg.len() + 4096))
            {
                return Ok(png);
            }
        }
        if jpeg.len() <= MAX_BYTES {
            return Ok(jpeg);
        }
        let edge = (frame.width().max(frame.height()) * 4 / 5).max(1);
        frame = frame.resize(edge, edge, FilterType::Triangle);
    }
    Err("Could not compress this image within 256 KiB.".into())
}

pub struct Attachment {
    pub(crate) bytes: Vec<u8>,
    extension: &'static str,
}
impl Attachment {
    pub fn checked(bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.is_empty() || bytes.len() > MAX_BYTES {
            return Err("Each prepared image must fit in 256 KiB.".into());
        }
        let (_, fmt) = decode(&bytes, MAX_EDGE, u64::from(MAX_EDGE).pow(2))?;
        Ok(Self {
            bytes,
            extension: if fmt == ImageFormat::Jpeg {
                "jpg"
            } else {
                "png"
            },
        })
    }
    pub fn stage(&self) -> Result<NamedTempFile, String> {
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("Missing home directory.")?);
        self.stage_in(&home.join(".local/state/rc-troll/images"))
            .map_err(|_| "Could not save the image in the private image directory.".into())
    }
    fn stage_in(&self, dir: &Path) -> io::Result<NamedTempFile> {
        if !dir.is_absolute() || dir.to_str().is_none_or(|s| s.chars().any(char::is_control)) {
            return Err(io::Error::other("Invalid image directory"));
        }
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)?;
        let metadata = dir.symlink_metadata()?;
        // SAFETY: geteuid takes no arguments and returns the effective user ID.
        let uid = unsafe { libc::geteuid() };
        if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
            return Err(io::Error::other("Unsafe image directory"));
        }
        for entry in fs::read_dir(dir)?.flatten() {
            let path = entry.path();
            if is_image_name(&path)
                && let Ok(m) = path.symlink_metadata()
                && m.is_file()
                && m.modified()?.elapsed().is_ok_and(|age| age > DAY)
            {
                let _ = fs::remove_file(path);
            }
        }
        let mut file = tempfile::Builder::new()
            .prefix("paste-")
            .rand_bytes(20)
            .suffix(&format!(".{}", self.extension))
            .tempfile_in(dir)?;
        file.write_all(&self.bytes)?;
        file.flush()?;
        Ok(file)
    }
}
pub(crate) fn is_image_name(path: &Path) -> bool {
    path.file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("paste-"))
        .is_some_and(|s| s.len() == 20 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        && matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("png" | "jpg")
        )
}

/// The remote web delivery command reads one bounded image and returns only
/// the private filename. No file path is accepted from the HTTP client.
pub fn store_stdin() -> Result<(), String> {
    let mut bytes = Vec::new();
    io::stdin()
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    let file = Attachment::checked(bytes)?.stage()?;
    let path = file
        .into_temp_path()
        .keep()
        .map_err(|_| "Could not retain image")?;
    println!("{}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::new_rgba8(w, h)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }
    #[test]
    fn small_images_remain_sharp_and_large_ones_are_bounded() {
        let small = compact(&png(82, 39)).unwrap();
        assert_eq!(image::load_from_memory(&small).unwrap().width(), 82);
        let wide = compact(&png(2560, 640)).unwrap();
        let decoded = image::load_from_memory(&wide).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (1280, 320));
        assert!(Attachment::checked(wide).is_ok());
        assert!(Attachment::checked(png(1281, 1)).is_err());
        assert!(Attachment::checked(vec![0; MAX_BYTES + 1]).is_err());
        assert!(Attachment::checked(b"\x89PNG\r\n\x1a\nbad".to_vec()).is_err());
    }
    #[test]
    fn photo_like_clipboard_is_reduced_before_network_io() {
        let mut seed = 17u32;
        let noise = image::RgbImage::from_fn(1920, 1080, |_, _| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let [r, g, b, _] = seed.to_be_bytes();
            image::Rgb([r, g, b])
        });
        let mut source = Cursor::new(Vec::new());
        noise.write_to(&mut source, ImageFormat::Png).unwrap();
        let reduced = compact(source.get_ref()).unwrap();
        assert!(reduced.len() <= MAX_BYTES && reduced.len() * 10 < source.get_ref().len());
        let image = image::load_from_memory(&reduced).unwrap();
        assert!(
            image.width() <= MAX_EDGE
                && (image.width() as f32 / image.height() as f32 - 16. / 9.).abs() < 0.01
        );
    }

    #[test]
    fn private_random_files_reap_only_old_generated_images() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("images");
        let image = Attachment::checked(png(2, 2)).unwrap();
        let first = image.stage_in(&root).unwrap();
        assert!(is_image_name(first.path()));
        assert_eq!(first.path().metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(root.metadata().unwrap().mode() & 0o777, 0o700);
        first
            .as_file()
            .set_modified(std::time::SystemTime::now() - DAY - DAY)
            .unwrap();
        let other = root.join("report.png");
        fs::write(&other, b"keep").unwrap();
        let next = image.stage_in(&root).unwrap();
        assert!(next.path().is_file() && !first.path().exists() && other.exists());
        let link = tmp.path().join("link");
        symlink(&root, &link).unwrap();
        assert!(image.stage_in(&link).is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(image.stage_in(&root).is_err());
    }
}
