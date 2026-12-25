//! Image uploads. Every image is converted to a small grayscale PNG dithered to
//! 16 gray levels, which is what most e-ink panels can show, so pictures look
//! the same on a Kindle-style screen as on a phone.

use std::path::PathBuf;

use image::{GrayImage, ImageDecoder, ImageReader, Luma, imageops::FilterType};
use serde::Serialize;

use crate::{
    App,
    auth::Access,
    error::{AppError, Result},
    now, num,
};

pub const MAX_UPLOAD_BYTES: usize = 15 * 1024 * 1024;

/// The one size check (and wording) for every image upload.
pub fn check_size(data: &[u8]) -> Result<(), AppError> {
    if data.len() > MAX_UPLOAD_BYTES {
        return Err(AppError::bad(format!(
            "images must be smaller than {} MB",
            MAX_UPLOAD_BYTES / (1024 * 1024)
        )));
    }
    Ok(())
}
const MAX_DIMENSION: u32 = 1200;
/// Largest image we are willing to decode at all.
const MAX_DECODE_DIMENSION: u32 = 10_000;
const GRAY_LEVELS: u8 = 16;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Media {
    pub id: String,
    #[serde(skip)]
    pub user_id: i64,
    pub mime: String,
    pub width: i64,
    pub height: i64,
    pub bytes: i64,
    pub created_at: i64,
}

/// Floyd–Steinberg error diffusion to `levels` evenly spaced grays.
#[expect(
    clippy::indexing_slicing,
    reason = "error diffusion: each neighbour is bounds-checked against w and h first"
)]
fn dither(img: &mut GrayImage, levels: u8) {
    let (w, h) = img.dimensions();
    let (w, h) = (w as usize, h as usize);
    let step = 255.0 / f32::from(levels - 1);
    let mut buf: Vec<f32> = img.pixels().map(|p| f32::from(p.0[0])).collect();
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let old = buf[i].clamp(0.0, 255.0);
            let new = (old / step).round() * step;
            buf[i] = new;
            let err = old - new;
            if x + 1 < w {
                buf[i + 1] += err * 7.0 / 16.0;
            }
            if y + 1 < h {
                if x > 0 {
                    buf[i + w - 1] += err * 3.0 / 16.0;
                }
                buf[i + w] += err * 5.0 / 16.0;
                if x + 1 < w {
                    buf[i + w + 1] += err * 1.0 / 16.0;
                }
            }
        }
    }
    for (p, v) in img.pixels_mut().zip(buf) {
        *p = Luma([num::f32_u8(v)]);
    }
}

/// Decode, downscale, grayscale, dither and re-encode as PNG.
pub fn process_image(data: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
    let mut reader = ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|_| AppError::bad("could not read image"))?;
    // A tiny file can claim enormous dimensions (decompression bomb).
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_DECODE_DIMENSION);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let broken = |e: image::ImageError| {
        AppError::bad(format!("unsupported or broken image: {e}"))
    };
    let mut decoder = reader.into_decoder().map_err(broken)?;
    // Phones store photos as the sensor saw them plus a note on how to turn
    // them; without it a portrait photo lies on its side.
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(broken)?;
    img.apply_orientation(orientation);
    let img = if img.width() > MAX_DIMENSION || img.height() > MAX_DIMENSION {
        img.resize(MAX_DIMENSION, MAX_DIMENSION, FilterType::Lanczos3)
    } else {
        img
    };
    // Flatten transparency onto white before converting.
    let rgba = img.to_rgba8();
    let mut gray = GrayImage::new(rgba.width(), rgba.height());
    for (x, y, p) in rgba.enumerate_pixels() {
        let [r, g, b, a] = p.0;
        let a = f32::from(a) / 255.0;
        let l: f32 = [0.2126, 0.7152, 0.0722]
            .iter()
            .zip([r, g, b])
            .map(|(w, c)| w * f32::from(c))
            .sum();
        gray.put_pixel(
            x,
            y,
            Luma([num::f32_u8(255.0f32.mul_add(1.0 - a, l * a).round())]),
        );
    }
    dither(&mut gray, GRAY_LEVELS);
    let mut out = Vec::new();
    gray.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|e| AppError::Internal(e.into()))?;
    Ok((out, gray.width(), gray.height()))
}

impl App {
    pub fn media_path(&self, id: &str) -> PathBuf {
        self.config.data_dir.join("media").join(format!("{id}.png"))
    }

    /// # Errors
    ///
    /// - `Forbidden` if the token is read-only.
    /// - `BadRequest` if the data is too large, no image, or broken.
    /// - `Internal` if the database or the data folder fails.
    pub async fn store_image(
        &self,
        access: &Access,
        data: Vec<u8>,
    ) -> Result<Media> {
        access.require_write()?;
        check_size(&data)?;
        self.store_image_for(access.user_id(), data).await
    }

    pub(crate) async fn store_image_for(
        &self,
        user_id: i64,
        data: Vec<u8>,
    ) -> Result<Media> {
        let (png, w, h) =
            tokio::task::spawn_blocking(move || process_image(&data))
                .await
                .map_err(|e| AppError::Internal(e.into()))??;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let path = self.media_path(&id);
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        tokio::fs::write(&path, &png).await?;
        sqlx::query(
            "INSERT INTO media (id, user_id, mime, width, height, bytes, created_at)
             VALUES (?, ?, 'image/png', ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(user_id)
        .bind(i64::from(w))
        .bind(i64::from(h))
        .bind(num::usize_i64(png.len()))
        .bind(now())
        .execute(&self.db)
        .await?;
        Ok(sqlx::query_as("SELECT * FROM media WHERE id = ?")
            .bind(&id)
            .fetch_one(&self.db)
            .await?)
    }

    /// An image as seen through `access`: tokens limited to some tags only
    /// see images on cards in their reach.
    ///
    /// # Errors
    ///
    /// - `NotFound` if the image isn't the user's, or no card in reach uses it for a token limited to some tags.
    /// - `Internal` if the database or the data folder fails.
    pub async fn media_for(
        &self,
        access: &Access,
        id: &str,
    ) -> Result<(Media, Vec<u8>)> {
        if access.scope().is_some() {
            let seen: bool = sqlx::query_scalar(concat!(
                "SELECT EXISTS (SELECT 1 FROM cards c WHERE user_id = ?1 AND (front_image = ?2 OR back_image = ?2) AND ",
                crate::service::card_in!("c.id", "3"),
                ")"
            ))
            .bind(access.user_id())
            .bind(id)
            .bind(access.scope_json())
            .fetch_one(&self.db)
            .await?;
            if !seen {
                return Err(AppError::NotFound);
            }
        }
        self.media(access.user_id(), id).await
    }

    /// Remove images no card shows any more (replaced, removed, or their
    /// card or deck deleted) that are older than `before`. Newer ones are
    /// kept: an agent uploads first and makes the card after.
    ///
    /// # Errors
    ///
    /// `Internal` if the database or the data folder fails.
    pub async fn delete_unused_images(&self, before: i64) -> Result<usize> {
        let used: std::collections::HashSet<String> = sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "SELECT front_image, back_image FROM cards WHERE front_image IS NOT NULL OR back_image IS NOT NULL",
        )
        .fetch_all(&self.db)
        .await?
        .into_iter()
        .flat_map(<[Option<String>; 2]>::from)
        .flatten()
        .collect();
        let old: Vec<String> =
            sqlx::query_scalar("SELECT id FROM media WHERE created_at < ?")
                .bind(before)
                .fetch_all(&self.db)
                .await?;
        let mut n = 0;
        for id in old.into_iter().filter(|id| !used.contains(id)) {
            // Checked again in the delete, in case a card took it up just
            // now; the row goes first, as a row without its file would show
            // a broken image.
            let gone = sqlx::query(
                "DELETE FROM media WHERE id = ?1
                 AND NOT EXISTS (SELECT 1 FROM cards WHERE front_image = ?1 OR back_image = ?1)",
            )
            .bind(&id)
            .execute(&self.db)
            .await?
            .rows_affected();
            if gone > 0 {
                let _ = tokio::fs::remove_file(self.media_path(&id)).await;
                n += 1;
            }
        }
        Ok(n)
    }

    /// # Errors
    ///
    /// - `NotFound` if the image isn't the user's or its file is gone.
    /// - `Internal` if the database or the data folder fails.
    pub async fn media(
        &self,
        user_id: i64,
        id: &str,
    ) -> Result<(Media, Vec<u8>)> {
        let m: Media =
            sqlx::query_as("SELECT * FROM media WHERE id = ? AND user_id = ?")
                .bind(id)
                .bind(user_id)
                .fetch_one(&self.db)
                .await?;
        let bytes = tokio::fs::read(self.media_path(&m.id))
            .await
            .map_err(|_| AppError::NotFound)?;
        Ok((m, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processes_color_png_to_gray_levels() {
        let mut img = image::RgbaImage::new(2000, 1000);
        for (x, _, p) in img.enumerate_pixels_mut() {
            *p = image::Rgba([u8::try_from(x % 256).unwrap(), 80, 200, 255]);
        }
        let mut png = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut png),
            image::ImageFormat::Png,
        )
        .unwrap();
        let (out, w, h) = process_image(&png).unwrap();
        assert_eq!((w, h), (1200, 600));
        let decoded = image::load_from_memory(&out).unwrap().to_luma8();
        let step = 255 / (u32::from(GRAY_LEVELS) - 1);
        assert!(decoded.pixels().all(|p| u32::from(p.0[0]) % step == 0));
    }

    #[test]
    fn rejects_huge_dimensions() {
        // Cheap to store, but over the decode limit.
        let img = image::GrayImage::new(MAX_DECODE_DIMENSION + 1, 1);
        let mut png = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut png),
            image::ImageFormat::Png,
        )
        .unwrap();
        assert!(png.len() < 100_000);
        assert!(process_image(&png).is_err());
    }

    #[test]
    fn turns_photos_upright() {
        // A 4x2 JPEG whose EXIF says "rotate 90 degrees clockwise".
        let mut img = image::RgbImage::new(4, 2);
        img.put_pixel(0, 0, image::Rgb([255, 255, 255]));
        let mut jpg = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new(&mut jpg);
        // EXIF: big-endian TIFF, one IFD entry: Orientation (0x0112) = 6.
        let exif: Vec<u8> = vec![
            b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1,
            0, 6, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        image::ImageEncoder::set_exif_metadata(&mut enc, exif).unwrap();
        image::ImageEncoder::write_image(
            enc,
            &img,
            4,
            2,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
        let (_, w, h) = process_image(&jpg).unwrap();
        assert_eq!((w, h), (2, 4));
    }

    #[test]
    fn rejects_garbage() {
        assert!(process_image(b"not an image").is_err());
    }
}
