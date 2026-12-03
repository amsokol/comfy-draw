//! What happens to a picture after ComfyUI has drawn it: the full PNG is saved
//! to disk, and a smaller JPEG is sent to Claude.

use std::io::{Cursor, ErrorKind};
use std::path::{Path, PathBuf};

use image::ImageFormat;
use image::codecs::jpeg::JpegEncoder;
use tokio::io::AsyncWriteExt as _;

/// The longest side of the preview Claude sees. Larger pictures cost more of its
/// context and show it nothing more it can judge.
pub(crate) const PREVIEW_MAX_SIDE: u32 = 1024;
const PREVIEW_JPEG_QUALITY: u8 = 85;
/// How many file names `save` tries before it gives up.
const MAX_NAME_TRIES: u32 = 1000;

#[derive(Debug, thiserror::Error)]
pub(crate) enum OutputError {
    #[error("save_to must be an absolute path (got {0})")]
    RelativePath(PathBuf),
    #[error("save_to must be a .png file or a folder (got {0})")]
    NotPng(PathBuf),
    #[error("could not save the picture to {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("could not read the picture ComfyUI sent: {0}")]
    Decode(image::ImageError),
    #[error("could not make the preview: {0}")]
    Encode(image::ImageError),
}

/// The default folder for pictures: `~/Pictures/comfy-draw`, or the folder in
/// `COMFY_DRAW_OUTPUT_DIR`.
pub(crate) fn default_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("COMFY_DRAW_OUTPUT_DIR") {
        return PathBuf::from(dir);
    }
    std::env::home_dir()
        .map_or_else(std::env::temp_dir, |home| home.join("Pictures"))
        .join("comfy-draw")
}

/// Where a picture goes. `save_to` names a file when it ends in `.png`, and a
/// folder when it has no extension or is an existing folder; without it, the
/// picture goes to `default_dir`. A file name made here holds the local time and
/// the seed.
pub(crate) fn target_path(
    save_to: Option<&Path>,
    default_dir: &Path,
    seed: u64,
) -> Result<PathBuf, OutputError> {
    let generated = || {
        let stamp = jiff::ZonedDateTime::now()
            .strftime("%Y%m%d-%H%M%S")
            .to_string();
        format!("{stamp}-{seed}.png")
    };
    let Some(save_to) = save_to else {
        return Ok(default_dir.join(generated()));
    };
    if !save_to.is_absolute() {
        return Err(OutputError::RelativePath(save_to.to_owned()));
    }
    let names_a_png = save_to
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
    if names_a_png {
        Ok(save_to.to_owned())
    } else if save_to.extension().is_none() || save_to.is_dir() {
        Ok(save_to.join(generated()))
    } else {
        Err(OutputError::NotPng(save_to.to_owned()))
    }
}

/// Writes the PNG, creating the folders it needs, and returns where it went. It
/// never overwrites: when `path` is taken, a number is added to the name
/// (`fox.png`, `fox-2.png`, ...).
pub(crate) async fn save(path: &Path, png: &[u8]) -> Result<PathBuf, OutputError> {
    let write_error = |source| OutputError::Write {
        path: path.to_owned(),
        source,
    };
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(write_error)?;
    }
    for number in 1..=MAX_NAME_TRIES {
        let candidate = numbered(path, number);
        let opened = tokio::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&candidate)
            .await;
        match opened {
            Ok(mut file) => {
                file.write_all(png).await.map_err(write_error)?;
                file.flush().await.map_err(write_error)?;
                return Ok(candidate);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(write_error(error)),
        }
    }
    Err(write_error(ErrorKind::AlreadyExists.into()))
}

/// The `number`th name to try: `path` itself first, then `<stem>-<number>.<ext>`.
fn numbered(path: &Path, number: u32) -> PathBuf {
    if number == 1 {
        return path.to_owned();
    }
    let mut name = path.file_stem().unwrap_or_default().to_os_string();
    name.push(format!("-{number}"));
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    path.with_file_name(name)
}

/// A JPEG of the picture, no larger than `PREVIEW_MAX_SIDE`, and the size of
/// the full picture.
pub(crate) fn preview(png: &[u8]) -> Result<(Vec<u8>, (u32, u32)), OutputError> {
    let picture =
        image::load_from_memory_with_format(png, ImageFormat::Png).map_err(OutputError::Decode)?;
    let size = (picture.width(), picture.height());
    let small = if size.0 > PREVIEW_MAX_SIDE || size.1 > PREVIEW_MAX_SIDE {
        picture.thumbnail(PREVIEW_MAX_SIDE, PREVIEW_MAX_SIDE)
    } else {
        picture
    };
    let mut jpeg = Cursor::new(Vec::new());
    let encoder = JpegEncoder::new_with_quality(&mut jpeg, PREVIEW_JPEG_QUALITY);
    small
        .to_rgb8()
        .write_with_encoder(encoder)
        .map_err(OutputError::Encode)?;
    Ok((jpeg.into_inner(), size))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::Path;

    use image::{ImageFormat, RgbImage};

    use super::{OutputError, preview, save, target_path};

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        RgbImage::new(width, height)
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn preview_scales_a_large_picture_down() {
        let (jpeg, size) = preview(&png(2048, 1024)).unwrap();
        assert_eq!(size, (2048, 1024));
        let small = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg).unwrap();
        assert_eq!((small.width(), small.height()), (1024, 512));
    }

    #[test]
    fn preview_keeps_a_small_picture_as_is() {
        let (jpeg, size) = preview(&png(768, 512)).unwrap();
        assert_eq!(size, (768, 512));
        let same = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg).unwrap();
        assert_eq!((same.width(), same.height()), (768, 512));
    }

    #[test]
    fn target_path_uses_a_png_name_as_is() {
        let path = target_path(Some(Path::new("/tmp/x/fox.PNG")), Path::new("/d"), 7).unwrap();
        assert_eq!(path, Path::new("/tmp/x/fox.PNG"));
    }

    #[test]
    fn target_path_names_the_file_in_a_folder() {
        let path = target_path(Some(Path::new("/tmp/x")), Path::new("/d"), 7).unwrap();
        assert_eq!(path.parent(), Some(Path::new("/tmp/x")));
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(name.ends_with("-7.png"), "{name}");

        let path = target_path(None, Path::new("/d"), 7).unwrap();
        assert_eq!(path.parent(), Some(Path::new("/d")));
    }

    #[tokio::test]
    async fn save_never_overwrites() {
        let dir = std::env::temp_dir().join(format!(
            "comfy-draw-test-{}-{}",
            std::process::id(),
            getrandom::u64().unwrap()
        ));
        let wanted = dir.join("new/fox.png");

        let first = save(&wanted, b"one").await.unwrap();
        let second = save(&wanted, b"two").await.unwrap();
        let third = save(&wanted, b"three").await.unwrap();

        assert_eq!(first, wanted);
        assert_eq!(second, dir.join("new/fox-2.png"));
        assert_eq!(third, dir.join("new/fox-3.png"));
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn target_path_rejects_another_extension() {
        assert!(matches!(
            target_path(Some(Path::new("/nowhere/fox.jpg")), Path::new("/d"), 7),
            Err(OutputError::NotPng(_))
        ));
    }

    #[test]
    fn target_path_rejects_a_relative_path() {
        assert!(matches!(
            target_path(Some(Path::new("pics/fox.png")), Path::new("/d"), 7),
            Err(OutputError::RelativePath(_))
        ));
    }
}
