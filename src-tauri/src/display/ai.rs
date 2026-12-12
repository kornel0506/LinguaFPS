use image::{GrayImage, RgbImage};
use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library,
};
use ort::{execution_providers::DirectMLExecutionProvider, session::Session, value::Tensor};
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

static RESOURCES: OnceLock<PathBuf> = OnceLock::new();
static RUNTIME: OnceLock<Result<Library, String>> = OnceLock::new();
static ENGINE: OnceLock<Result<Mutex<Model>, String>> = OnceLock::new();

pub fn set_resources(path: PathBuf) {
    let _ = RESOURCES.set(path);
}

pub(crate) fn resources() -> Result<&'static Path, String> {
    RESOURCES
        .get()
        .map(PathBuf::as_path)
        .ok_or_else(|| "AI resources are unavailable.".into())
}

pub(crate) fn initialize_runtime(path: &Path) -> Result<(), String> {
    RUNTIME
        .get_or_init(|| {
            let runtime = path.join("onnxruntime.dll");
            // Load the app's private runtime and its sibling DirectML DLL from the same directory.
            let library = unsafe {
                Library::load_with_flags(
                    &runtime,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
                )
            }
            .map_err(|error| error.to_string())?;
            ort::init_from(runtime.to_string_lossy())
                .with_telemetry(false)
                .commit()
                .map_err(|error| error.to_string())?;
            Ok(library)
        })
        .as_ref()
        .map(|_| ())
        .map_err(Clone::clone)
}

pub fn restore(image: &RgbImage, mask: &GrayImage) -> Result<(RgbImage, &'static str), String> {
    let engine = ENGINE.get_or_init(|| Model::open(resources()?).map(Mutex::new));
    let mut engine = engine
        .as_ref()
        .map_err(Clone::clone)?
        .lock()
        .map_err(|error| error.to_string())?;
    let result = engine.restore(image, mask)?;
    Ok((result, engine.provider))
}

struct Model {
    session: Session,
    provider: &'static str,
}

impl Model {
    fn open(path: &Path) -> Result<Self, String> {
        initialize_runtime(path)?;
        let model = path.join("migan_pipeline_v2.onnx");
        let gpu = (|| -> ort::Result<Session> {
            Session::builder()?
                .with_memory_pattern(false)?
                .with_parallel_execution(false)?
                .with_intra_threads(2)?
                .with_execution_providers([DirectMLExecutionProvider::default()
                    .build()
                    .error_on_failure()])?
                .commit_from_file(&model)
        })();
        let (session, provider) = match gpu {
            Ok(session) => (session, "MI-GAN · DirectML"),
            Err(error) => {
                log::info!("MI-GAN DirectML unavailable, using CPU: {error}");
                let cpu = Session::builder()
                    .and_then(|builder| builder.with_intra_threads(3))
                    .and_then(|builder| builder.commit_from_file(&model))
                    .map_err(|error| error.to_string())?;
                (cpu, "MI-GAN · CPU")
            }
        };
        Ok(Self { session, provider })
    }

    fn restore(&mut self, image: &RgbImage, mask: &GrayImage) -> Result<RgbImage, String> {
        let (width, height) = image.dimensions();
        let pixels = (width * height) as usize;
        let mut rgb = vec![0; 3 * pixels];
        for (index, value) in image.pixels().enumerate() {
            for channel in 0..3 {
                rgb[channel * pixels + index] = value[channel];
            }
        }
        let known: Vec<_> = mask
            .as_raw()
            .iter()
            .map(|&value| if value == 0 { 255u8 } else { 0 })
            .collect();
        let input = Tensor::from_array((
            [1, 3, height as usize, width as usize],
            rgb.into_boxed_slice(),
        ))
        .map_err(|error| error.to_string())?;
        let mask_input = Tensor::from_array((
            [1, 1, height as usize, width as usize],
            known.into_boxed_slice(),
        ))
        .map_err(|error| error.to_string())?;
        let output = self
            .session
            .run(ort::inputs!["image"=>input,"mask"=>mask_input])
            .map_err(|error| error.to_string())?;
        let (shape, data) = output[0]
            .try_extract_tensor::<u8>()
            .map_err(|error| error.to_string())?;
        if shape.as_ref() != [1, 3, i64::from(height), i64::from(width)] || data.len() != 3 * pixels
        {
            return Err(format!("Unexpected MI-GAN output shape: {shape:?}"));
        }
        Ok(RgbImage::from_fn(width, height, |x, y| {
            if mask.get_pixel(x, y)[0] == 0 {
                return *image.get_pixel(x, y);
            }
            let i = (y * width + x) as usize;
            image::Rgb([data[i], data[pixels + i], data[2 * pixels + i]])
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the bundled MI-GAN and ONNX Runtime files and a Windows GPU for DirectML"]
    fn restores_masked_background_with_the_bundled_model() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("ai");
        let mut model = Model::open(&path).unwrap();
        let mut mask = GrayImage::new(448, 110);
        let background = RgbImage::from_fn(448, 110, |x, y| {
            let band = ((x + y * 2) / 25) % 2;
            image::Rgb(if band == 0 {
                [46, 71, 98]
            } else {
                [135, 91, 57]
            })
        });
        let mut frame = background.clone();
        for y in 43..65 {
            for x in 26..416 {
                if x % 23 < 6 || y % 8 < 3 {
                    mask.put_pixel(x, y, image::Luma([255]));
                    frame.put_pixel(x, y, image::Rgb([247; 3]));
                }
            }
        }
        let mut duration = Vec::new();
        for _ in 0..7 {
            let start = std::time::Instant::now();
            let output = model.restore(&frame, &mask).unwrap();
            duration.push(start.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(output.dimensions(), frame.dimensions());
            assert_eq!(output.get_pixel(0, 0), frame.get_pixel(0, 0));
            assert_ne!(output.get_pixel(46, 44), frame.get_pixel(46, 44));
        }
        duration.remove(0);
        duration.sort_by(f64::total_cmp);
        println!(
            "{} median {:.1} ms for 448 × 110 source pixels",
            model.provider,
            (duration[2] + duration[3]) / 2.0
        );
    }
}
