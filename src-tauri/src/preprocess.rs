use crate::config::Preprocess;
use image::{GrayImage, ImageBuffer, Pixel, Rgb, RgbImage, imageops};

pub enum OcrImage {
    Gray(GrayImage),
    Color(RgbImage),
}

pub fn apply(image: &RgbImage, settings: &Preprocess, limit: u32) -> OcrImage {
    if settings.grayscale || settings.threshold > 0 {
        // Reduce to one channel before resampling. Expand to the native bitmap
        // format only at the Windows OCR boundary.
        let grayscale = ImageBuffer::from_fn(image.width(), image.height(), |x, y| {
            let pixel = image.get_pixel(x, y);
            if settings.bright_text && pixel.0.iter().any(|&channel| channel < 130) {
                image::Luma([0])
            } else {
                pixel.to_luma()
            }
        });
        let mut gray = scale(grayscale, settings.upscale, limit);
        if settings.denoise {
            gray = imageops::blur(&gray, 0.6);
        }
        if settings.contrast != 0.0 {
            gray = imageops::contrast(&gray, settings.contrast);
        }
        if settings.threshold > 0 {
            for pixel in gray.pixels_mut() {
                pixel.0[0] = if pixel.0[0] >= settings.threshold {
                    255
                } else {
                    0
                };
            }
        }
        return OcrImage::Gray(gray);
    }

    let mut color = scale(image.clone(), settings.upscale, limit);
    if settings.denoise {
        color = imageops::blur(&color, 0.6);
    }
    if settings.bright_text {
        for pixel in color.pixels_mut() {
            if pixel.0.iter().any(|&channel| channel < 130) {
                *pixel = Rgb([0; 3]);
            }
        }
    }
    if settings.contrast != 0.0 {
        color = imageops::contrast(&color, settings.contrast);
    }
    OcrImage::Color(color)
}

fn scale<P: Pixel<Subpixel = u8> + 'static>(
    image: ImageBuffer<P, Vec<u8>>,
    upscale: u8,
    limit: u32,
) -> ImageBuffer<P, Vec<u8>> {
    let longest = image.width().max(image.height());
    let ratio = (upscale as f64).min(limit as f64 / longest as f64);
    if (ratio - 1.0).abs() < 0.01 {
        image
    } else {
        imageops::resize(
            &image,
            (image.width() as f64 * ratio).max(1.0) as u32,
            (image.height() as f64 * ratio).max(1.0) as u32,
            imageops::FilterType::Triangle,
        )
    }
}
