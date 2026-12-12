use crate::{
    cloud::{self, Cloud, Options, Provider},
    config::{Region, Settings, valid_model},
    db::Database,
    display::{
        geometry,
        style::{self, DetectedStyle, StyleMatch},
        tracking::{Search, Tracker},
    },
    native::ocr::{WindowsOcr, corrected_text, recognize_frame},
    ollama::{Ollama, endpoint},
    pipeline::{cache_key, cache_scope},
    subtitle,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::watch, task::JoinHandle};

const MAX_PIXELS: u32 = 2_500_000;

#[derive(Deserialize)]
struct Header {
    epoch: u32,
    width: u32,
    height: u32,
    bgra: bool,
    #[serde(default)]
    captured_us: i64,
}

struct Sample {
    header: Header,
    rgba: Vec<u8>,
    queued: Instant,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Reply<'a> {
    epoch: u32,
    text: &'a str,
    bounds: Option<Region>,
    observed_us: i64,
    cue_start_us: i64,
    cue_end_us: i64,
    stream_only: bool,
    style: Option<&'a DetectedStyle>,
    ocr_ms: f64,
    queue_ms: f64,
    api_ms: Option<f64>,
    translation_ms: Option<f64>,
    cached: bool,
    error: Option<&'a str>,
}

struct EndedCue {
    task: JoinHandle<Result<Translation, String>>,
    start_us: i64,
    end_us: i64,
    bounds: Option<Region>,
    style: Option<DetectedStyle>,
    ended: Instant,
}

fn finish_cue(
    task: &mut Option<JoinHandle<Result<Translation, String>>>,
    ended: &mut Vec<EndedCue>,
    start_us: i64,
    end_us: i64,
    bounds: Option<Region>,
    style: Option<DetectedStyle>,
) {
    if let Some(task) = task.take() {
        if start_us > 0 && end_us > start_us {
            if ended.len() == 2 {
                ended.remove(0).task.abort();
            }
            ended.push(EndedCue { task, start_us, end_us, bounds, style, ended: Instant::now() });
        } else {
            task.abort();
        }
    }
}

fn reply(message: Reply<'_>) -> io::Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &message)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn read_samples(out: watch::Sender<Option<Arc<Sample>>>) -> io::Result<()> {
    let mut input = io::stdin().lock();
    loop {
        let mut line = Vec::new();
        if (&mut input).take(256).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let header: Header = serde_json::from_slice(&line)?;
        let pixels = header
            .width
            .checked_mul(header.height)
            .filter(|n| (1..=MAX_PIXELS).contains(n));
        let size = pixels
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid OCR sample size"))?
            as usize
            * 4;
        let mut rgba = vec![0; size];
        input.read_exact(&mut rgba)?;
        if out
            .send(Some(Arc::new(Sample {
                header,
                rgba,
                queued: Instant::now(),
            })))
            .is_err()
        {
            return Ok(());
        }
    }
}

struct Translation {
    text: String,
    cached: bool,
    elapsed: f64,
    api_ms: f64,
}

#[derive(Clone)]
enum Engine {
    Local(Ollama),
    OpenAi(Cloud),
    DeepL {
        client: reqwest::Client,
        key: reqwest::header::HeaderValue,
        pro: bool,
    },
}

fn deep_l_body(settings: &Settings, text: &str, context: &[String]) -> Value {
    let target = match settings.target_language.to_ascii_lowercase().as_str() {
        "hungarian" | "magyar" => "HU".into(),
        "english" | "en" => "EN-US".into(),
        "german" => "DE".into(),
        "french" => "FR".into(),
        "spanish" => "ES".into(),
        "japanese" => "JA".into(),
        "polish" => "PL".into(),
        "portuguese" => "PT-BR".into(),
        _ => settings.target_language.to_ascii_uppercase(),
    };
    json!({"text":[text], "target_lang":target, "context":context.join("\n")})
}

fn deep_l_result(body: Value) -> Result<String, String> {
    let text = body["translations"][0]["text"]
        .as_str()
        .map(subtitle::clean)
        .filter(|text| !text.is_empty())
        .ok_or("DeepL returned an empty translation.")?;
    Ok(text)
}

impl Engine {
    fn open(db: &Database, settings: &Settings, provider: &str) -> Result<Self, String> {
        match provider {
            "openai" => Ok(Self::OpenAi(Cloud::open(
                cloud::client()?,
                db,
                &openai(settings),
            )?)),
            "deepl-free" | "deepl-pro" => {
                let encrypted = db
                    .cloud_secret(provider)?
                    .ok_or("Save a DeepL API key first.")?;
                let mut raw = cloud::protect(&encrypted, false)?;
                let mut header = b"DeepL-Auth-Key ".to_vec();
                header.extend_from_slice(&raw);
                raw.fill(0);
                let parsed = reqwest::header::HeaderValue::from_bytes(&header);
                header.fill(0);
                let mut key = parsed.map_err(|_| "Invalid saved DeepL key.")?;
                key.set_sensitive(true);
                Ok(Self::DeepL {
                    client: cloud::client()?,
                    key,
                    pro: provider == "deepl-pro",
                })
            }
            "ollama" => Ok(Self::Local(Ollama::new()?)),
            _ => Err("Unknown translation provider.".into()),
        }
    }

    async fn translate(
        &self,
        settings: &Settings,
        line: &str,
        context: &[String],
    ) -> Result<String, String> {
        match self {
            Self::Local(llm) => Ok(llm.translate(settings, line, context).await?.text),
            Self::OpenAi(llm) => Ok(llm.translate(settings, line, context).await?.text),
            Self::DeepL { client, key, pro } => {
                let url = if *pro {
                    "https://api.deepl.com/v2/translate"
                } else {
                    "https://api-free.deepl.com/v2/translate"
                };
                let (speaker, body) = subtitle::speaker_label(line)
                    .map_or((None, line), |(name, body)| (Some(name), body));
                let mut payload = deep_l_body(settings, body, context);
                if *pro {
                    payload["model_type"] = json!("latency_optimized");
                }
                let response = client
                    .post(url)
                    .header("Authorization", key.clone())
                    .json(&payload)
                    .timeout(Duration::from_secs(12))
                    .send()
                    .await
                    .map_err(|_| "DeepL connection failed.")?;
                if !response.status().is_success() {
                    return Err(format!("DeepL HTTP {}.", response.status().as_u16()));
                }
                let text = deep_l_result(
                    response
                        .json()
                        .await
                        .map_err(|_| "Invalid DeepL response.")?,
                )?;
                Ok(speaker.map_or_else(|| text.clone(), |name| format!("{name}: {text}")))
            }
        }
    }
}

fn openai(settings: &Settings) -> Options {
    Options {
        provider: Provider::Openai,
        model: settings.model.clone(),
        ..Options::default()
    }
}

fn control(path: &Path) -> Result<(), String> {
    let mut line = String::new();
    io::stdin()
        .lock()
        .take(16384)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let request: Value = serde_json::from_str(&line).map_err(|_| "Invalid control request.")?;
    line.clear();
    let field = |key: &str| request[key].as_str().unwrap_or("");
    let settings = Settings {
        model: field("model").into(),
        endpoint: field("endpoint").into(),
        ..Settings::default()
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let result: Result<Value, String> = runtime.block_on(async {
        let provider=field("provider");
        match field("action") {
            "list" => {
                let models=Ollama::new()?.models(&settings.endpoint).await
                    .map_err(|_|"Ollama is unreachable. Install it from ollama.com and start Ollama or run ollama serve.".to_string())?;
                Ok(json!({"models":models}))
            }
            "pull" => {
                Ollama::new()?.pull(&settings.endpoint,&settings.model,Default::default(),|event| {
                    println!("{}",json!({"progress":event}));
                }).await?;
                Ok(json!({}))
            }
            "delete" => {
                Ollama::new()?.delete(&settings.endpoint,&settings.model).await?;
                Ok(json!({}))
            }
            "warm" => {
                Ollama::new()?.preload(&settings).await?;
                Ok(json!({}))
            }
            "benchmark" => {
                let local=Ollama::new()?;
                let warm=Instant::now();
                local.preload(&settings).await?;
                let warm_ms=warm.elapsed().as_secs_f64()*1000.;
                let corpus=[
                    "Then let's make it count!",
                    "Keep your head down. The guards are everywhere.",
                    "They played us. Let's lay low till sunrise.",
                    "I've got your back. Stick to the plan.",
                ];
                let mut rows=Vec::new();
                for source in corpus {
                    let start=Instant::now();
                    let result=local.translate(&settings,source,&[]).await;
                    let elapsed=start.elapsed().as_secs_f64()*1000.;
                    rows.push(match result {
                        Ok(value)=>json!({"source":source,"translation":value.text,"ms":elapsed}),
                        Err(error)=>json!({"source":source,"error":error,"ms":elapsed}),
                    });
                }
                let start=Instant::now();
                let batch=local.translate_batch(&settings,&corpus[..2],&[]).await;
                Ok(json!({"warmMs":warm_ms,"rows":rows,"pairMs":start.elapsed().as_secs_f64()*1000.,
                    "pair":batch.ok()}))
            }
            "key" | "test" => {
                std::fs::create_dir_all(path).map_err(|e|e.to_string())?;
                let db=Database::open(&path.join("translation.sqlite3"))?;
                if field("action")=="test" {
                    let result=Engine::open(&db,&settings,provider)?.translate(&settings,"Hello!",&[]).await?;
                    return Ok(json!({"test":result}));
                }
                let key=field("key").trim();
                if key.len()>4096 || !key.bytes().all(|c|c.is_ascii_graphic()) {
                    return Err("Enter a valid API key.".into());
                }
                match provider {
                    "openai" => cloud::update_key(&db,&openai(&settings),(!key.is_empty()).then_some(key))?,
                    "deepl-free" | "deepl-pro" => {
                        let encrypted=(!key.is_empty()).then(||cloud::protect(key.as_bytes(),true)).transpose()?;
                        db.save_cloud_secret(provider,encrypted.as_ref())?;
                    }
                    _ => return Err("Choose an API provider.".into()),
                }
                Ok(json!({}))
            }
            _ => Err("Unknown control request.".into()),
        }
    });
    match result {
        Ok(mut data) => {
            data["done"] = json!(true);
            println!("{data}");
        }
        Err(error) => println!("{}", json!({"error":error})),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepl_maps_hungarian_sends_context_and_parses_reply() {
        let body = deep_l_body(&Settings::default(), "Wait!", &["We need to talk.".into()]);
        assert_eq!(body["target_lang"], "HU");
        assert_eq!(body["context"], "We need to talk.");
        assert_eq!(
            deep_l_result(json!({"translations":[{"text":"Várj!"}]})).unwrap(),
            "Várj!"
        );
        assert!(deep_l_result(json!({"translations":[]})).is_err());
    }
}

async fn translate(
    db: Arc<Database>,
    llm: Engine,
    provider: Arc<str>,
    settings: Arc<Settings>,
    source: String,
    context: Vec<String>,
    recent: Vec<(String, String)>,
) -> Result<Translation, String> {
    let started = Instant::now();
    let mut text = Vec::new();
    let mut pending = Vec::new();
    let mut cached = true;
    let mut api_ms = 0.;
    let utterances = subtitle::utterances(&source);
    // Keep an overlap between speakers from being treated as a continuation
    // of the previous cue by small local models.
    let context: Vec<_> = context
        .into_iter()
        .rev()
        .take(2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    for utterance in utterances {
        let line = utterance.text();
        let revision = format!("{provider}-subtitle-v3");
        let key = cache_key(&settings, &revision, &line, &context);
        let scope = cache_scope(&settings, &revision, &context);
        if let Some(value) = db.cached(&key)? {
            text.push(Some(value));
            continue;
        }
        if let Some(value) = db.fuzzy_cached(&scope, &line)? {
            text.push(Some(value));
            continue;
        }
        cached = false;
        pending.push((text.len(), line, key, scope));
        text.push(None);
    }
    let body = |line: &str| {
        subtitle::speaker_label(line)
            .map_or(line, |(_, speech)| speech)
            .to_owned()
    };
    let speeches: Vec<_> = pending.iter().map(|item| body(&item.1)).collect();
    let batch_started = Instant::now();
    let batch = match &llm {
        Engine::Local(local) if (2..=4).contains(&speeches.len()) => {
            let inputs: Vec<_> = speeches.iter().map(String::as_str).collect();
            let result = local
                .translate_batch(&settings, &inputs, &context)
                .await
                .ok();
            api_ms += batch_started.elapsed().as_secs_f64() * 1000.;
            result
        }
        _ => None,
    };
    for (number, (position, line, key, scope)) in pending.into_iter().enumerate() {
        let request = Instant::now();
        let (speaker, speech) = subtitle::speaker_label(&line)
            .map_or((None, line.as_str()), |(name, body)| (Some(name), body));
        let mut spoken = match &batch {
            Some(results) => results[number].clone(),
            None => {
                llm.translate(
                    &settings,
                    speech,
                    if speeches.len() > 1 { &[] } else { &context },
                )
                .await?
            }
        };
        // A small model can echo an earlier subtitle from the context window.
        // Retry only suspicious matches and keep that result out of memory.
        if !context.is_empty()
            && recent.iter().any(|(original, prior)| {
                let original_body = body(original);
                let prior_body = body(prior);
                !subtitle::same_caption(&original_body, speech)
                    && (subtitle::same_caption(&prior_body, &spoken)
                        || subtitle::similar(&prior_body, &spoken, 0.82))
            })
        {
            spoken = llm.translate(&settings, speech, &[]).await?;
        }
        let value = speaker.map_or_else(|| spoken.clone(), |name| format!("{name}: {spoken}"));
        api_ms += request.elapsed().as_secs_f64() * 1000.;
        db.cache(&key, &value)?;
        db.remember_translation(&scope, &line, &value)?;
        text[position] = Some(value);
    }
    Ok(Translation {
        text: text.into_iter().flatten().collect::<Vec<_>>().join("\n"),
        cached,
        elapsed: started.elapsed().as_secs_f64() * 1000.,
        api_ms,
    })
}

fn image(sample: &Sample) -> image::RgbImage {
    let Sample { header, rgba, .. } = sample;
    let rgb = rgba
        .chunks_exact(4)
        .flat_map(|p| {
            if header.bgra {
                [p[2], p[1], p[0]]
            } else {
                [p[0], p[1], p[2]]
            }
        })
        .collect();
    image::RgbImage::from_raw(header.width, header.height, rgb).expect("validated dimensions")
}

async fn process(
    path: &Path,
    settings: Settings,
    provider: Arc<str>,
    automatic: bool,
    auto_style: bool,
) -> Result<(), String> {
    std::fs::create_dir_all(path).map_err(|error| error.to_string())?;
    let db = Arc::new(Database::open(&path.join("translation.sqlite3"))?);
    let ocr = WindowsOcr::open(&settings.ocr_language, &settings.source_language)?;
    let llm = Engine::open(&db, &settings, &provider)?;
    let settings = Arc::new(settings);
    let (writer, mut reader) = watch::channel(None);
    std::thread::spawn(move || {
        if let Err(error) = read_samples(writer) {
            eprintln!("{error}");
        }
    });
    let mut task: Option<JoinHandle<Result<Translation, String>>> = None;
    let mut epoch = 0;
    let mut active = String::new();
    let mut translated = String::new();
    let mut context: Vec<String> = Vec::new();
    let mut bounds = None;
    let mut ocr_ms = 0.;
    let mut queue_ms = 0.;
    let mut cached = false;
    let mut missing = 0;
    let mut stabilizer = subtitle::Stabilizer::default();
    let mut tracker = Tracker::default();
    let mut matched_style = StyleMatch::default();
    let mut cue_style = None;
    let roi = Region {
        x: 0.08,
        y: 0.64,
        width: 0.84,
        height: 0.34,
    };
    let full = Region {
        x: 0.,
        y: 0.,
        width: 1.,
        height: 1.,
    };
    let mut current_matches = false;
    let mut recent = Vec::<(String, String)>::new();
    let mut retry_at = Instant::now();
    let mut observed_us=0;
    let mut cue_start_us=0;
    let mut candidate_us=0;
    let mut candidate_text=String::new();
    let mut ended: Vec<EndedCue> = Vec::new();
    let mut first_missing_us = 0;
    loop {
        let message = tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(12)), if !ended.is_empty() => {
                if let Some(index) = ended.iter().position(|cue| cue.task.is_finished() || cue.ended.elapsed()>Duration::from_secs(10)) {
                    let cue = ended.remove(index);
                    if !cue.task.is_finished() {
                        cue.task.abort();
                    } else if let Ok(Ok(value)) = cue.task.await {
                        reply(Reply { epoch, text:&value.text, bounds:cue.bounds, observed_us,
                            cue_start_us:cue.start_us, cue_end_us:cue.end_us, stream_only:true, style:cue.style.as_ref(),
                            ocr_ms, queue_ms, api_ms:Some(value.api_ms), translation_ms:Some(value.elapsed),
                            cached:value.cached, error:None }).map_err(|error| error.to_string())?;
                    }
                }
                continue;
            }
            result = reader.changed() => {
                if result.is_err() { break; }
                let Some(sample) = reader.borrow_and_update().clone() else { continue; };
                let started = Instant::now();
                let before = observed_us;
                observed_us=sample.header.captured_us;
                if before == 0 && observed_us > 0 && !active.is_empty() {
                    cue_start_us=observed_us;
                }
                queue_ms=sample.queued.elapsed().as_secs_f64()*1000.;
                if sample.header.epoch != epoch {
                    if let Some(old) = task.take() { old.abort(); }
                    for cue in ended.drain(..) { cue.task.abort(); }
                    epoch = sample.header.epoch;
                    active.clear();
                    translated.clear();
                    context.clear();
                    bounds = None;
                    missing = 0;
                    stabilizer = subtitle::Stabilizer::default();
                    tracker=Tracker::default();
                    matched_style=StyleMatch::default();
                    cue_style=None;
                    recent.clear();
                    cue_start_us=0;candidate_us=0;candidate_text.clear();
                }
                let pixels=image(&sample);
                let mut detection = recognize_frame(&ocr, &pixels, &settings)?;
                let mut anchor = detection.bounds;
                if automatic {
                    if let Some(found) = tracker.observe(detection,roi,sample.header.height,Search {
                        min_y:0.64, viewport:Some(full), objective_view:Some(full)
                    },0.24,started) {
                        let b=found.anchor.bounds;
                        anchor=Some(Region { x:(b.x-roi.x)/roi.width, y:(b.y-roi.y)/roi.height,
                            width:b.width/roi.width, height:b.height/roi.height });
                        detection=found.detection;
                    } else {
                        detection=Default::default();
                        anchor=None;
                    }
                }
                let source = subtitle::clean(&corrected_text(&detection));
                if !subtitle::same_screen(&candidate_text,&source) {
                    candidate_text.clone_from(&source);
                    candidate_us=observed_us;
                }
                ocr_ms = started.elapsed().as_secs_f64() * 1000.;
                let mut closed_at = 0;
                if source.is_empty() || anchor.is_none() {
                    if missing == 0 { first_missing_us = observed_us; }
                    stabilizer.missing(Instant::now());
                    missing += 1;
                    current_matches=false;
                    if missing < 2 || active.is_empty() { continue; }
                    closed_at = first_missing_us;
                    finish_cue(&mut task, &mut ended, cue_start_us, closed_at, bounds, cue_style.clone());
                    active.clear();
                    translated.clear();
                    bounds = None;
                    stabilizer = subtitle::Stabilizer::default();
                } else {
                    missing = 0;
                    current_matches=subtitle::same_screen(&active,&source);
                    let now = Instant::now();
                    if let Some(confirmed) = stabilizer.observe(source.clone(), 2, 0.88, now) {
                        closed_at = candidate_us;
                        finish_cue(&mut task, &mut ended, cue_start_us, closed_at, bounds, cue_style.clone());
                        active = confirmed;
                        cue_start_us=candidate_us;
                        translated.clear();
                        bounds = anchor;
                        if auto_style && matched_style.accepts(&active,true) {
                            let unit=Region {x:0.,y:0.,width:1.,height:1.};
                            if let Some(measured)=geometry::anchor(&detection,unit)
                                .and_then(|anchor|style::detect(&pixels,&detection,&anchor,true)) {
                                matched_style.observe(active.clone(),measured);
                            }
                        }
                        cue_style=matched_style.confirmed().cloned();
                        current_matches=true;
                        if let Some((_,value))=recent.iter().rev().find(|(line,_)|subtitle::same_screen(line,&active)) {
                            translated.clone_from(value);
                            cached=true;
                        }
                        retry_at = Instant::now();
                    }
                    if task.is_none() && !active.is_empty() && subtitle::same_screen(&active, &source)
                        && translated.is_empty() && now >= retry_at {
                        task = Some(tokio::spawn(translate(db.clone(), llm.clone(), provider.clone(), settings.clone(), active.clone(), context.clone(),recent.clone())));
                    }
                }
                Reply { epoch, text: if current_matches { &translated } else { "" }, bounds, observed_us, cue_start_us, cue_end_us:closed_at, stream_only:false, style:cue_style.as_ref(), ocr_ms, queue_ms, api_ms:None, translation_ms: None, cached, error: None }
            }
            result = async { task.as_mut().expect("pending translation").await }, if task.is_some() => {
                task = None;
                match result.map_err(|error| error.to_string()).and_then(|value| value) {
                    Ok(value) => {
                        translated = value.text;
                        cached = value.cached;
                        if current_matches { recent.push((active.clone(),translated.clone())); }
                        if recent.len()>24 { recent.remove(0); }
                        if current_matches && context.last() != Some(&active) {
                            context.push(active.clone());
                            if context.len() > settings.context_lines { context.remove(0); }
                        }
                        let subtitle_end = if missing > 0 { first_missing_us } else { candidate_us };
                        let stream_only = !current_matches && cue_start_us > 0 && subtitle_end > cue_start_us;
                        Reply { epoch, text: if current_matches || stream_only { &translated } else { "" }, bounds, observed_us, cue_start_us,
                            cue_end_us:if stream_only { subtitle_end } else { 0 }, stream_only,
                            style:cue_style.as_ref(), ocr_ms, queue_ms, api_ms:Some(value.api_ms), translation_ms: Some(value.elapsed), cached, error: None }
                    }
                    Err(error) => {
                        retry_at = Instant::now() + Duration::from_secs(2);
                        reply(Reply { epoch, text: "", bounds: None, observed_us, cue_start_us, cue_end_us:0, stream_only:false, style:None, ocr_ms, queue_ms, api_ms:None, translation_ms: None, cached: false, error: Some(&error) })
                            .map_err(|io| io.to_string())?;
                        continue;
                    }
                }
            }
        };
        reply(message).map_err(|error| error.to_string())?;
    }
    for cue in ended { cue.task.abort(); }
    if let Some(old) = task {
        old.abort();
    }
    Ok(())
}

pub fn run() -> i32 {
    let execute = || -> Result<(), String> {
        let mut args = std::env::args_os().skip(2);
        let path = PathBuf::from(args.next().ok_or("Missing translation data directory")?);
        let mut next = || {
            args.next()
                .and_then(|value| value.into_string().ok())
                .ok_or("Invalid translation options")
        };
        let mut settings = Settings::default();
        let mode = next()?;
        if mode == "control" {
            return control(&path);
        }
        settings.model = mode;
        settings.endpoint = next()?;
        settings.ocr_language = next()?;
        settings.source_language = next()?;
        settings.target_language = next()?;
        settings.refine_english_ocr = false;
        settings.preprocess.upscale = 1;
        let provider: Arc<str> = next().unwrap_or_else(|_| "ollama".into()).into();
        let automatic = next().is_ok_and(|value| value == "auto");
        let auto_style = next().is_ok_and(|value| value == "style");
        if &*provider == "ollama" && !valid_model(&settings.model) {
            return Err("Invalid Ollama model name".into());
        }
        if &*provider == "ollama" {
            endpoint(&settings.endpoint)?;
        }
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?
            .block_on(process(&path, settings, provider, automatic, auto_style))
    };
    match execute() {
        Ok(()) => 0,
        Err(error) => {
            let _ = reply(Reply {
                epoch: 0,
                text: "",
                bounds: None,
                observed_us:0,
                cue_start_us:0,
                cue_end_us:0,
                stream_only:false,
                style: None,
                ocr_ms: 0.,
                queue_ms: 0.,
                api_ms: None,
                translation_ms: None,
                cached: false,
                error: Some(&error),
            });
            1
        }
    }
}
