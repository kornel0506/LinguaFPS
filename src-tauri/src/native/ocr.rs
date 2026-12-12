use crate::{
    config::Settings,
    display::geometry::{self, Detection, Line, Word},
    preprocess::OcrImage,
};
use windows::{
    Globalization::Language,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::System::Com::{
        CO_MTA_USAGE_COOKIE, COINIT_MULTITHREADED, CoDecrementMTAUsage, CoIncrementMTAUsage,
        CoInitializeEx, CoUninitialize,
    },
    core::HSTRING,
};

struct Apartment(bool);
impl Apartment {
    fn init() -> windows::core::Result<Self> {
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if result.0 == 0x80010106_u32 as i32 {
            return Ok(Self(false));
        }
        result.ok()?;
        Ok(Self(true))
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() }
        };
    }
}

// Keep the process MTA alive while the agile engine moves between workers.
// COM permits releasing this cookie on a different thread.
struct MtaUsage(usize);
impl MtaUsage {
    fn acquire() -> windows::core::Result<Self> {
        unsafe { CoIncrementMTAUsage().map(|cookie| Self(cookie.0 as usize)) }
    }
}
impl Drop for MtaUsage {
    fn drop(&mut self) {
        let _ = unsafe { CoDecrementMTAUsage(CO_MTA_USAGE_COOKIE(self.0 as *mut _)) };
    }
}

pub trait OcrBackend: Send + Sync {
    fn recognize(&self, image: &OcrImage) -> Result<Detection, String>;
    fn max_dimension(&self) -> u32;
}

pub fn recognize_frame(
    backend: &dyn OcrBackend,
    image: &image::RgbImage,
    settings: &Settings,
) -> Result<Detection, String> {
    let mut detection = recognize_geometry(backend, image, settings)?;
    refine_frame(image, settings, &mut detection);
    Ok(detection)
}

pub fn recognize_geometry(
    backend: &dyn OcrBackend,
    image: &image::RgbImage,
    settings: &Settings,
) -> Result<Detection, String> {
    let prepared = crate::preprocess::apply(image, &settings.preprocess, backend.max_dimension());
    backend.recognize(&prepared)
}

pub fn refine_frame(image: &image::RgbImage, settings: &Settings, detection: &mut Detection) {
    let is_english = |language: &str| {
        language.eq_ignore_ascii_case("English")
            || language
                .split(['-', '_'])
                .next()
                .is_some_and(|first| first.eq_ignore_ascii_case("en"))
    };
    if settings.refine_english_ocr
        && is_english(&settings.source_language)
        && (settings.ocr_language == "auto" || is_english(&settings.ocr_language))
    {
        super::paddle::refine(image, detection);
    }
}

pub fn corrected_text(detection: &Detection) -> String {
    detection
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}
pub struct WindowsOcr {
    engine: OcrEngine,
    limit: u32,
    _mta: MtaUsage,
}
impl WindowsOcr {
    pub fn open(language: &str, source: &str) -> Result<Self, String> {
        let _apartment = Apartment::init().map_err(|e| e.to_string())?;
        let mta = MtaUsage::acquire().map_err(|e| e.to_string())?;
        let try_language = |tag: &str| {
            let language = Language::CreateLanguage(&HSTRING::from(tag))?;
            OcrEngine::TryCreateFromLanguage(&language)
        };
        let engine = if language == "auto" {
            try_language(source).or_else(|_| OcrEngine::TryCreateFromUserProfileLanguages()).or_else(|_| {
                let available = OcrEngine::AvailableRecognizerLanguages()?;
                OcrEngine::TryCreateFromLanguage(&available.GetAt(0)?)
            })
        } else {
            try_language(language)
        }.map_err(|_|"Windows OCR has no usable recognizer for this setting. Install the language with Basic typing in Windows Settings, or choose an installed OCR language.".to_string())?;
        let limit = OcrEngine::MaxImageDimension().map_err(|e| e.to_string())?;
        Ok(Self {
            engine,
            limit,
            _mta: mta,
        })
    }
}
impl OcrBackend for WindowsOcr {
    fn recognize(&self, image: &OcrImage) -> Result<Detection, String> {
        let _apartment = Apartment::init().map_err(|e| e.to_string())?;
        self.recognize_inner(image)
            .map_err(|e| format!("Windows OCR: {e}"))
    }
    fn max_dimension(&self) -> u32 {
        self.limit
    }
}
impl WindowsOcr {
    fn recognize_inner(&self, image: &OcrImage) -> windows::core::Result<Detection> {
        let writer = DataWriter::new()?;
        let (format, width, height) = match image {
            OcrImage::Gray(gray) => {
                writer.WriteBytes(gray.as_raw())?;
                (BitmapPixelFormat::Gray8, gray.width(), gray.height())
            }
            OcrImage::Color(color) => {
                let pixels: Vec<_> = color
                    .pixels()
                    .flat_map(|p| [p[2], p[1], p[0], 255])
                    .collect();
                writer.WriteBytes(&pixels)?;
                (BitmapPixelFormat::Bgra8, color.width(), color.height())
            }
        };
        let bytes = writer.DetachBuffer()?;
        let bitmap =
            SoftwareBitmap::CreateCopyFromBuffer(&bytes, format, width as i32, height as i32)?;
        let result = self.engine.RecognizeAsync(&bitmap)?.join()?;
        let mut lines = Vec::new();
        let mut text = Vec::new();
        for line in result.Lines()? {
            let line_text = line.Text()?.to_string_lossy();
            text.push(line_text.clone());
            let mut words = Vec::new();
            for word in line.Words()? {
                let px = word.BoundingRect()?;
                if let Some(rect) = geometry::from_pixels(
                    px.X.into(),
                    px.Y.into(),
                    px.Width.into(),
                    px.Height.into(),
                    width as u32,
                    height as u32,
                ) {
                    words.push(Word {
                        text: word.Text()?.to_string_lossy(),
                        rect,
                    });
                }
            }
            if let Some(rect) = words.iter().map(|word| word.rect).reduce(geometry::union) {
                lines.push(Line {
                    text: line_text,
                    words,
                    rect,
                });
            }
        }
        let bounds = lines.iter().map(|line| line.rect).reduce(geometry::union);
        Ok(Detection {
            text: text.join("\n"),
            lines,
            bounds,
        })
    }
}
pub fn languages() -> Result<Vec<String>, String> {
    let _apartment = Apartment::init().map_err(|e| e.to_string())?;
    OcrEngine::AvailableRecognizerLanguages()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|l| {
            l.LanguageTag()
                .map(|s| s.to_string_lossy())
                .map_err(|e| e.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a Windows OCR language pack and a local subtitle JPEG"]
    fn recognizes_grayscale_fixture_with_windows_ocr() {
        let fixture =
            std::env::var_os("LINGUAPLAY_OCR_FIXTURE").expect("set LINGUAPLAY_OCR_FIXTURE");
        let image = image::open(fixture).unwrap().into_rgb8();
        let engine = WindowsOcr::open("auto", "en-US").unwrap();
        for upscale in [1, 2, 2] {
            let settings = crate::config::Preprocess {
                upscale,
                ..Default::default()
            };
            let start = std::time::Instant::now();
            let image = crate::preprocess::apply(&image, &settings, engine.max_dimension());
            assert!(matches!(image, OcrImage::Gray(_)));
            let result = engine.recognize(&image).unwrap();
            assert!(result.text.contains("The bridge"), "{result:?}");
            assert!(result.text.contains("Get to the gate"), "{result:?}");
            assert!(
                result.bounds.is_some()
                    && result.lines.len() >= 2
                    && !result.lines[0].words.is_empty()
            );
            eprintln!(
                "preprocessing + Windows OCR ({upscale}×): {:.1?}",
                start.elapsed()
            );
        }
    }
}
