use crate::display::{ai, geometry::Detection};
use image::{RgbImage, imageops};
use ort::{session::Session, value::Tensor};
use std::sync::{Mutex, OnceLock};

static RECOGNIZER: OnceLock<Result<Mutex<Session>, String>> = OnceLock::new();
const LABELS: &str = include_str!("../../ai/en_ppocrv5_chars.txt");
const HEIGHT: u32 = 48;

pub fn refine(image: &RgbImage, detection: &mut Detection) {
    if detection.lines.is_empty() {
        return;
    }
    let Ok(path) = ai::resources() else {
        return;
    };
    let engine = RECOGNIZER.get_or_init(|| {
        ai::initialize_runtime(path)?;
        let session = Session::builder()
            .and_then(|builder| builder.with_intra_threads(2))
            .and_then(|builder| builder.commit_from_file(path.join("en_ppocrv5.onnx")))
            .map_err(|error| error.to_string())?;
        Ok(Mutex::new(session))
    });
    let Ok(engine) = engine else {
        return;
    };
    let Ok(mut session) = engine.lock() else {
        return;
    };
    let (width, height) = image.dimensions();
    let mut selected = detection
        .lines
        .iter_mut()
        .filter(|line| line.text.chars().filter(|ch| ch.is_alphabetic()).count() >= 4)
        .collect::<Vec<_>>();
    selected.sort_by(|a, b| b.rect.width.total_cmp(&a.rect.width));
    for line in selected.into_iter().take(4) {
        let (x, y, r, b) = line.rect.pixels(width, height);
        let padding = ((b - y) / 6).clamp(2, 8);
        let (x, y, r, b) = (
            x.saturating_sub(padding),
            y.saturating_sub(padding),
            r.saturating_add(padding).min(width),
            b.saturating_add(padding).min(height),
        );
        let part = imageops::crop_imm(image, x, y, r - x, b - y).to_image();
        let Ok((candidate, score)) = read(&mut session, &part) else {
            continue;
        };
        if score < 0.88 || !agrees_with_geometry(&line.text, &candidate) {
            continue;
        }
        let candidate = match (
            crate::subtitle::speaker_label(&line.text),
            crate::subtitle::speaker_label(&candidate),
        ) {
            (Some((original, _)), Some((_, refined))) => format!("{original}: {refined}"),
            (Some(_), None) => continue,
            _ => candidate,
        };
        let words = candidate.split_whitespace().collect::<Vec<_>>();
        if words.len() == line.words.len() {
            for (word, read) in line.words.iter_mut().zip(words) {
                word.text = read.to_string();
            }
        }
        line.text = candidate;
    }
}

fn agrees_with_geometry(windows: &str, paddle: &str) -> bool {
    let signature = |value: &str| {
        value
            .chars()
            .filter(|ch| ch.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let (a, b) = (signature(windows), signature(paddle));
    !b.is_empty() && strsim::normalized_levenshtein(&a, &b) >= 0.67
}

fn read(session: &mut Session, image: &RgbImage) -> Result<(String, f32), String> {
    let width = (f64::from(image.width()) * f64::from(HEIGHT) / f64::from(image.height()))
        .ceil()
        .clamp(1.0, 1280.0) as u32;
    let padded = width.max(160).next_multiple_of(8);
    let small = imageops::resize(image, width, HEIGHT, imageops::FilterType::Triangle);
    let plane = (padded * HEIGHT) as usize;
    let mut data = vec![0.0f32; plane * 3];
    for (x, y, pixel) in small.enumerate_pixels() {
        let offset = (y * padded + x) as usize;
        for channel in 0..3 {
            data[channel * plane + offset] = f32::from(pixel[2 - channel]) / 127.5 - 1.0;
        }
    }
    let tensor = Tensor::from_array((
        [1, 3, HEIGHT as usize, padded as usize],
        data.into_boxed_slice(),
    ))
    .map_err(|error| error.to_string())?;
    let result = session
        .run(ort::inputs![tensor])
        .map_err(|error| error.to_string())?;
    let (shape, scores) = result[0]
        .try_extract_tensor::<f32>()
        .map_err(|error| error.to_string())?;
    let labels = LABELS.lines().collect::<Vec<_>>();
    let classes = labels.len() + 1;
    if shape.len() != 3 || shape[0] != 1 || shape[2] != classes as i64 {
        return Err(format!("Unexpected PP-OCR output shape: {shape:?}"));
    }
    Ok(decode(scores, &labels))
}

fn decode(scores: &[f32], labels: &[&str]) -> (String, f32) {
    let mut text = String::new();
    let mut confidence = 0.0;
    let mut count = 0;
    let mut previous = 0;
    for step in scores.chunks_exact(labels.len() + 1) {
        let Some((index, &best)) = step.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)) else {
            continue;
        };
        if index != previous && index != 0 {
            text.push_str(labels[index - 1]);
            confidence += best;
            count += 1;
        }
        previous = index;
    }
    (
        crate::subtitle::clean(&text),
        confidence / count.max(1) as f32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the bundled PaddleOCR model, Windows OCR and a subtitle fixture"]
    fn recognizes_english_subtitle_lines_with_the_bundled_model() {
        use crate::{
            config::Settings,
            native::ocr::{OcrBackend, WindowsOcr},
            preprocess,
        };
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        ai::set_resources(dir.join("ai"));
        let path = std::env::var_os("LINGUAPLAY_OCR_FIXTURE").expect("set LINGUAPLAY_OCR_FIXTURE");
        let image = image::open(path).unwrap().into_rgb8();
        let settings = Settings::default();
        let ocr = WindowsOcr::open("auto", "en-US").unwrap();
        let mut detection = ocr
            .recognize(&preprocess::apply(
                &image,
                &settings.preprocess,
                ocr.max_dimension(),
            ))
            .unwrap();
        refine(&image, &mut detection);
        let mut engine = RECOGNIZER.get().unwrap().as_ref().unwrap().lock().unwrap();
        let mut found = Vec::new();
        for line in &detection.lines {
            let (x, y, r, b) = line.rect.pixels(image.width(), image.height());
            let piece = imageops::crop_imm(&image, x, y, r - x, b - y).to_image();
            let start = std::time::Instant::now();
            let (text, score) = read(&mut engine, &piece).unwrap();
            println!("PP-OCR {score:.3}, {:?} {text}", start.elapsed());
            if score > 0.80 {
                found.push(text);
            }
        }
        let result = found.join("\n").to_ascii_lowercase();
        assert!(
            result.contains("the bridge") && result.contains("get to the gate"),
            "{result}"
        );
    }
}
