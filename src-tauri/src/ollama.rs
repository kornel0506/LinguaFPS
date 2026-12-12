use crate::{
    config::{PROMPT, Settings, valid_model},
    subtitle,
};
use reqwest::{Client, Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{net::IpAddr, time::Duration};
use tokio_util::sync::CancellationToken;

pub fn endpoint(raw: &str) -> Result<Url, String> {
    let mut url = Url::parse(raw).map_err(|_| "Enter a valid Ollama URL.".to_string())?;
    let host = url.host_str().unwrap_or("").trim_matches(['[', ']']);
    if !matches!(url.scheme(), "http" | "https")
        || !(host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err("Use a loopback Ollama URL, such as http://localhost:11434.".into());
    }
    url.set_path("/");
    Ok(url)
}

#[derive(Clone)]
pub struct Ollama(Client);

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub name: String,
    pub size: u64,
    pub digest: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Translation {
    pub text: String,
    pub inference_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub cached_input: u64,
}

impl TokenUsage {
    pub fn add(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cached_input: self.cached_input.saturating_add(other.cached_input),
        }
    }
}

#[derive(Deserialize)]
struct Chat {
    message: ChatMessage,
    done: bool,
    done_reason: Option<String>,
    eval_duration: Option<u64>,
}

#[derive(Deserialize)]
struct ChatMessage {
    content: String,
}

fn translate_gemma(model: &str) -> bool {
    model
        .rsplit('/')
        .next()
        .and_then(|name| name.split(':').next())
        == Some("translategemma")
}

fn language_code(value: &str) -> Option<(String, String)> {
    use windows::{Globalization::Language, core::HSTRING};
    let input = value.trim().to_lowercase();
    let code = match input.as_str() {
        "english" => "en",
        "hungarian" | "magyar" => "hu",
        "german" => "de",
        "spanish" => "es",
        "french" => "fr",
        "italian" => "it",
        "japanese" => "ja",
        "korean" => "ko",
        "chinese" => "zh",
        "portuguese" => "pt",
        "russian" => "ru",
        "polish" => "pl",
        "romanian" => "ro",
        "ukrainian" => "uk",
        "slovak" => "sk",
        "czech" => "cs",
        "dutch" => "nl",
        "arabic" => "ar",
        "turkish" => "tr",
        "hindi" => "hi",
        "swedish" => "sv",
        "danish" => "da",
        "finnish" => "fi",
        "greek" => "el",
        "catalan" => "ca",
        "bulgarian" => "bg",
        "croatian" => "hr",
        "slovenian" => "sl",
        "serbian" => "sr",
        "hebrew" => "he",
        "thai" => "th",
        "vietnamese" => "vi",
        "indonesian" => "id",
        "norwegian" => "nb",
        "auto" => return None,
        code if code.split(['-', '_']).next().is_some_and(|part| {
            (2..=3).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphabetic())
        }) =>
        {
            code
        }
        _ => return None,
    };
    let language = Language::CreateLanguage(&HSTRING::from(code.replace('_', "-"))).ok()?;
    let tag = language.LanguageTag().ok()?.to_string_lossy();
    let name = match tag.split('-').next()? {
        "en" => "English".into(),
        "hu" => "Hungarian".into(),
        _ => language.NativeName().ok()?.to_string_lossy(),
    };
    Some((name.split('(').next()?.trim().into(), tag))
}

fn translate_gemma_prompt(settings: &Settings, source: &str) -> Result<String, String> {
    let from = if settings.source_language.trim().eq_ignore_ascii_case("auto") {
        &settings.ocr_language
    } else {
        &settings.source_language
    };
    let (from, from_code) =
        language_code(from).ok_or("Choose a source language such as en-US for TranslateGemma.")?;
    let (to, to_code) = language_code(&settings.target_language)
        .ok_or("Choose a target language such as hu for TranslateGemma.")?;
    let register = if to_code.split('-').next() == Some("hu") {
        " Use conversational Hungarian tegeződés throughout. Address a single listener as te and multiple listeners as ti. Use informal second-person verb forms (várj, mondd, gyere), including in polite requests. Keep the original details and do not add greetings or any extra dialogue."
    } else {
        ""
    };
    Ok(format!(
        "You are a professional {from} ({from_code}) to {to} ({to_code}) translator. Your goal is to accurately convey the meaning and nuances of the original {from} text while adhering to {to} grammar, vocabulary, and cultural sensitivities.{register}\nProduce only the {to} translation, without any additional explanations or commentary. Please translate the following {from} text into {to}:\n\n\n{source}"
    ))
}

pub(crate) fn english_to_hungarian(settings: &Settings) -> bool {
    let source = settings.source_language.trim().to_ascii_lowercase();
    let target = settings.target_language.trim().to_lowercase();
    (matches!(source.as_str(), "en" | "english" | "auto") || source.starts_with("en-"))
        && (matches!(target.as_str(), "hu" | "hungarian" | "magyar") || target.starts_with("hu-"))
}

fn normalized_words(text: &str) -> String {
    let text: String = text
        .chars()
        .flat_map(char::to_lowercase)
        .map(|ch| match ch {
            '’' => '\'',
            ch if ch.is_alphanumeric() || ch == '\'' => ch,
            _ => ' ',
        })
        .collect();
    format!(
        " {} ",
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    )
}

fn prepare_specialized_source(source: &str, settings: &Settings) -> String {
    if !english_to_hungarian(settings) {
        return source.into();
    }
    const IDIOMS: &[(&str, &str)] = &[
        ("i got your back", "you can count on me"),
        ("i've got your back", "you can count on me"),
        ("we just got played", "we've been conned"),
        ("we got played", "we've been conned"),
        ("that's rich coming from you", "you're one to talk"),
        (
            "you dropped the ball on that one",
            "you made a mistake there",
        ),
        (
            "you really dropped the ball on that one",
            "you made a big mistake there",
        ),
        ("don't rat me out", "don't tell on me"),
        ("gives me the creeps", "makes me feel uneasy"),
        ("dude,", "buddy,"),
        (", bro.", ", buddy."),
        (", bro!", ", buddy!"),
    ];
    let keys: Vec<_> = settings
        .glossary
        .keys()
        .map(|term| normalized_words(term))
        .collect();
    let mut text = source.replace('’', "'");
    for &(phrase, plain) in IDIOMS {
        let key = normalized_words(phrase);
        if keys
            .iter()
            .any(|user| key.contains(user) || user.contains(&key))
        {
            continue;
        }
        let lower = text.to_ascii_lowercase();
        let is_word = |ch: char| ch.is_alphanumeric() || ch == '\'';
        if let Some((start, _)) = lower.match_indices(phrase).find(|(start, _)| {
            (!phrase.starts_with(is_word)
                || !lower[..*start].chars().next_back().is_some_and(is_word))
                && (!phrase.ends_with(is_word)
                    || !lower[*start + phrase.len()..]
                        .chars()
                        .next()
                        .is_some_and(is_word))
        }) {
            let actual = &text[start..start + phrase.len()];
            let mut replacement = plain.to_owned();
            if actual.starts_with(char::is_uppercase) {
                replacement[..1].make_ascii_uppercase();
            }
            text.replace_range(start..start + phrase.len(), &replacement);
        }
    }
    text
}

pub(crate) fn spoken_body<'a>(text: &'a str, expected: Option<&str>) -> &'a str {
    let Some(expected) = expected else {
        return text;
    };
    let Some((prefix, body)) = text.split_once([':', '：']) else {
        return text;
    };
    let prefix = prefix.trim();
    let short_token = !prefix.is_empty()
        && prefix.chars().count() <= 20
        && !prefix.chars().any(char::is_whitespace);
    if subtitle::same_caption(prefix, expected)
        || subtitle::speaker_label(text).is_some()
        || short_token
    {
        body.trim_start()
    } else {
        text
    }
}

pub(crate) fn left_in_english(settings: &Settings, source: &str, translated: &str) -> bool {
    if !english_to_hungarian(settings)
        || settings.source_language.trim().eq_ignore_ascii_case("auto")
    {
        return false;
    }
    let label = subtitle::speaker_label(source);
    let original = label.map_or(source, |(_, body)| body);
    let translated = spoken_body(translated, label.map(|(name, _)| name));
    let english = [
        "the", "and", "you", "your", "this", "that", "will", "have", "don't", "we", "to", "of",
        "it's", "are", "must", "can", "should", "here",
    ];
    let untranslated = [
        "wait",
        "stop",
        "run",
        "go",
        "leave",
        "look",
        "bridge",
        "gate",
        "warehouse",
        "dude",
        "bro",
        "elevator",
        "open",
        "close",
        "move",
        "hide",
        "follow",
        "ready",
        "get",
        "downstairs",
        "upstairs",
        "badass",
        "buddy",
    ];
    let input = normalized_words(original);
    let output = normalized_words(translated);
    let mut allowed: Vec<_> = settings
        .glossary
        .values()
        .map(|word| normalized_words(word))
        .collect();
    for word in original.split_whitespace().skip(1) {
        let word = word.trim_matches(|ch: char| !ch.is_alphanumeric());
        if word.starts_with(char::is_uppercase)
            && translated.split_whitespace().any(|output| {
                let output = output.trim_matches(|ch: char| !ch.is_alphanumeric());
                output == word
                    || output
                        .strip_prefix(word)
                        .is_some_and(|suffix| suffix.starts_with('-'))
            })
        {
            allowed.push(normalized_words(word));
        }
    }
    let contains = |line: &str, word: &str| line.contains(&format!(" {word} "));
    let protected = |word: &str| allowed.iter().any(|value| contains(value, word));
    if subtitle::same_caption(original, translated)
        && input.split_whitespace().any(|word| {
            (english.contains(&word) || untranslated.contains(&word)) && !protected(word)
        })
    {
        return true;
    }
    let words: Vec<_> = output.split_whitespace().collect();
    if words.windows(3).any(|window| {
        window.iter().any(|word| english.contains(word))
            && !window.iter().any(|word| protected(word))
            && contains(&input, &window.join(" "))
    }) {
        return true;
    }
    words
        .iter()
        .any(|word| untranslated.contains(word) && contains(&input, word) && !protected(word))
}

fn slang_notes(source: &str, settings: &Settings) -> Vec<String> {
    const NOTES: &[(&str, &str)] = &[
        (
            "pain in the ass",
            "rohadt idegesítő, teher vagy nyűg, személytől vagy helyzettől függően",
        ),
        ("gonna bail", "lelépek"),
        ("gives me the creeps", "kiráz tőle a hideg"),
        ("got played", "átvertek minket"),
        ("rich coming from you", "pont te beszélsz"),
        ("we're toast", "nekünk annyi"),
        ("cops roll up", "megjelennek a zsaruk"),
        ("rat me out", "beköpsz vagy beárulsz"),
        ("dropped the ball", "elszúrta, ha hibázott"),
        ("not buying it", "ha hitetlenkedik: ezt nem veszem be"),
        ("badass", "nagyon menő, elismerésként"),
        ("busting my balls", "szekálsz vagy basztatsz"),
        (
            "got your back",
            "fedezlek vagy számíthatsz rám. A beszélő segít a hallgatónak",
        ),
        ("screw it", "a francba vele"),
        ("leg it", "tűnjünk innen"),
        (
            "make it count",
            "használd ki a lehetőséget, vagy tegyél róla, hogy megérje",
        ),
        (
            "keep your head down",
            "lapulj, maradj fedezékben, vagy kerüld a feltűnést",
        ),
        ("stick to the plan", "tartsd magad a tervhez"),
        ("lay low", "lapulni, meghúzni magad"),
        ("my bad", "bocsi, az én hibám"),
        ("you got this", "menni fog"),
        ("i'm screwed", "nekem annyi"),
        ("what's the catch", "mi benne a bökkenő"),
        ("cut the crap", "hagyd a mellébeszélést, elég a hülyeségből"),
        ("blow our cover", "leleplezni minket"),
        ("get a grip", "szedd össze magad"),
        ("spill the beans", "elárulni a titkot, kibökni"),
        ("hit the road", "induljunk; felszólításként: tűnj el"),
        ("that's on me", "ez az én hibám; fizetésnél: ezt én állom"),
        (
            "give me a break",
            "hagyjál már; kérésként: hagyj egy kis nyugtot",
        ),
        ("get out of here", "menj innen; hitetlenkedve: ne már"),
        (
            "gate",
            "fizikai bejáratnál: kapu; repülőtéren: beszállókapu; a helyneveket őrizd meg",
        ),
        ("dude", "megszólításként: haver"),
        ("bro", "megszólításként: haver, testvér"),
    ];
    let source = normalized_words(source);
    let glossary: Vec<_> = settings
        .glossary
        .keys()
        .map(|key| normalized_words(key))
        .collect();
    NOTES
        .iter()
        .filter_map(|&(phrase, meaning)| {
            let term = format!(" {phrase} ");
            (source.contains(&term)
                && !glossary
                    .iter()
                    .any(|key| source.contains(key) && (key.contains(&term) || term.contains(key))))
            .then(|| format!("{phrase} = {meaning}"))
        })
        .take(4)
        .collect()
}

pub(crate) fn translation_messages(
    settings: &Settings,
    source: &str,
    context: &[String],
) -> (String, String) {
    let (from, to) = (&settings.source_language, &settings.target_language);
    let use_hungarian = english_to_hungarian(settings);
    let mut prompt = if settings.prompt == PROMPT
        && use_hungarian
        && !from.eq_ignore_ascii_case("auto")
    {
        if settings.model.split(':').next() == Some("qwen3.5") {
            "Fordítsd le az aktuális angol játékfeliratot természetes, nyelvtanilag helyes magyar beszédre. Add vissza a szleng értelmét és a beszélő hangnemét. A korábbi mondatok csak támpontok. Őrizd meg a neveket és a konkrét részleteket. A translation mezőbe csak a magyar felirat kerüljön.".to_owned()
        } else {
            "You are a professional English to Hungarian game translator. Translate the current line only. Write natural spoken Hungarian. Translate the meaning of slang and idioms in context. Keep names, speaker labels, details and tone. Use preceding dialogue only to understand context. Return the translation.".to_owned()
        }
    } else {
        format!(
            "{}\nSource language: {from}. Target language: {to}. Use preceding dialogue only as context. Return the final subtitle in the translation field.",
            settings.prompt
        )
    };
    let mut parts = Vec::new();
    if !settings.context_note.is_empty() {
        parts.push(format!("Scene: {}", settings.context_note));
    }
    if !context.is_empty() {
        parts.push(format!("Context: {}", context.join("\n")));
    }
    if !settings.glossary.is_empty() {
        prompt.push_str(" Follow the user glossary.");
        parts.push(format!("User glossary: {}", json!(settings.glossary)));
    }
    if use_hungarian {
        let notes = slang_notes(source, settings);
        if !notes.is_empty() {
            parts.push(format!("In this context: {}", notes.join("; ")));
        }
    }
    let language = if use_hungarian { "Hungarian" } else { to };
    let prepared = live_source(settings, source);
    parts.push(format!(
        "Translate this subtitle into {language}: {prepared}"
    ));
    (prompt, parts.join("\n"))
}

fn live_source(settings: &Settings, source: &str) -> String {
    if settings.model.split(':').next() != Some("qwen3.5") {
        return source.into();
    }
    if let Some((speaker, body)) = subtitle::speaker_label(source) {
        format!("{speaker}: {}", prepare_specialized_source(body, settings))
    } else {
        prepare_specialized_source(source, settings)
    }
}

fn chat_context_size(settings: &Settings) -> u32 {
    let config_bytes = settings.prompt.len()
        + settings.context_note.len()
        + settings
            .glossary
            .iter()
            .map(|(a, b)| a.len() + b.len())
            .sum::<usize>();
    if config_bytes < 1600 { 2048 } else { 8192 }
}

impl Ollama {
    pub(crate) async fn translate_batch(
        &self,
        settings: &Settings,
        lines: &[&str],
        context: &[String],
    ) -> Result<Vec<String>, String> {
        if !(2..=4).contains(&lines.len()) || translate_gemma(&settings.model) {
            return Err("This model uses independent subtitle translation.".into());
        }
        let input: Vec<_> = lines
            .iter()
            .enumerate()
            .map(|(i, line)| json!({"id":i+1,"text":line,"idiomHints":slang_notes(line,settings)}))
            .collect();
        let prompt = format!(
            "Translate each item from {} to natural spoken {} game dialogue. Translate slang and idioms by meaning. Preserve intent, tone, names and details. Prior dialogue is background only. Return one translation per input in the same order with matching IDs.",
            settings.source_language, settings.target_language
        );
        let body = json!({
            "model":settings.model,"stream":false,"think":false,"keep_alive":settings.keep_alive,
            "options":{"temperature":settings.temperature,"num_ctx":chat_context_size(settings),
                "num_predict":(lines.iter().map(|line|line.chars().count()).sum::<usize>()+100).clamp(128,640)},
            "format":{"type":"object","required":["lines"],"properties":{"lines":{"type":"array",
                "items":{"type":"object","required":["id","translation"],"properties":{
                    "id":{"type":"integer"},"translation":{"type":"string"}}}}}},
            "messages":[{"role":"system","content":prompt},{"role":"user","content":json!({"priorDialogue":context,"lines":input}).to_string()}]
        });
        let chat = receive_chat(
            self.0
                .post(Self::url(&settings.endpoint, "api/chat")?)
                .timeout(Duration::from_secs(settings.timeout_seconds))
                .json(&body)
                .send()
                .await,
        )
        .await?;
        if !chat.done || chat.done_reason.as_deref() == Some("length") {
            return Err("Incomplete batch translation.".into());
        }
        batch_reply(&chat.message.content, lines)
    }
    pub fn new() -> Result<Self, String> {
        Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map(Self)
            .map_err(|e| e.to_string())
    }

    fn url(raw: &str, path: &str) -> Result<Url, String> {
        endpoint(raw)?.join(path).map_err(|e| e.to_string())
    }

    pub async fn preload(&self, settings: &Settings) -> Result<(), String> {
        let specialized = translate_gemma(&settings.model);
        let endpoint = if specialized {
            "api/generate"
        } else {
            "api/chat"
        };
        let context = if specialized {
            2048
        } else {
            chat_context_size(settings)
        };
        self.0
            .post(Self::url(&settings.endpoint, endpoint)?)
            .timeout(Duration::from_secs(settings.timeout_seconds))
            .json(&json!({
                "model": settings.model, "stream": false, "keep_alive": settings.keep_alive,
                "options": {"num_ctx": context}
            }))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub async fn models(&self, raw: &str) -> Result<Vec<Model>, String> {
        #[derive(Deserialize)]
        struct Tags {
            models: Vec<Model>,
        }
        let response = self
            .0
            .get(Self::url(raw, "api/tags")?)
            .timeout(Duration::from_secs(4))
            .send()
            .await;
        let result: Tags = read(response)
            .await?
            .json()
            .await
            .map_err(|e| format!("Invalid model list: {e}"))?;
        Ok(result
            .models
            .into_iter()
            .filter(|model| valid_model(&model.name) && model.size > 0)
            .collect())
    }

    pub async fn translate(
        &self,
        settings: &Settings,
        source: &str,
        context: &[String],
    ) -> Result<Translation, String> {
        let source = subtitle::clean(source);
        let parts = subtitle::utterances(&source);
        if parts.is_empty() {
            return Err("Enter subtitle text to translate.".into());
        }
        let mut lines = Vec::new();
        let mut inference_ms = None;
        for part in parts {
            let translated = if translate_gemma(&settings.model) {
                self.translate_specialized(settings, &part.body).await?
            } else {
                self.translate_line(settings, &part.text(), context).await?
            };
            if let Some(ms) = translated.inference_ms {
                inference_ms = Some(inference_ms.unwrap_or(0.0) + ms);
            }
            let body = spoken_body(&translated.text, part.speaker);
            if body.trim().is_empty() {
                return Err("The model did not return a usable subtitle.".into());
            }
            let line = subtitle::Utterance {
                speaker: part.speaker,
                body: body.to_owned(),
            };
            lines.push(line.text());
        }
        Ok(Translation {
            text: lines.join("\n"),
            inference_ms,
            usage: None,
        })
    }

    async fn translate_specialized(
        &self,
        settings: &Settings,
        source: &str,
    ) -> Result<Translation, String> {
        let prepared = prepare_specialized_source(source, settings);
        let prompt = translate_gemma_prompt(settings, &prepared)?;
        let mut body = json!({
            "model":settings.model, "stream":false, "keep_alive":settings.keep_alive,
            "options":{"temperature":0, "num_ctx":2048, "num_predict":(source.chars().count()+80).clamp(128,640)},
            "messages":[{"role":"user","content":prompt}]
        });
        let url = Self::url(&settings.endpoint, "api/chat")?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(settings.timeout_seconds);
        for _ in 0..2 {
            let response = self
                .0
                .post(url.clone())
                .timeout(deadline.saturating_duration_since(tokio::time::Instant::now()))
                .json(&body)
                .send()
                .await;
            let chat = receive_chat(response).await?;
            if chat.done
                && chat.done_reason.as_deref() != Some("length")
                && let Ok(text) = dialogue_only(&chat.message.content, source)
                && !left_in_english(settings, source, &text)
                && !left_in_english(settings, &prepared, &text)
            {
                return Ok(Translation {
                    text,
                    inference_ms: chat.eval_duration.map(|ns| ns as f64 / 1_000_000.0),
                    usage: None,
                });
            }
            body["options"]["temperature"] = json!(0.2);
        }
        Err("The model did not return a usable subtitle.".into())
    }

    async fn translate_line(
        &self,
        settings: &Settings,
        source: &str,
        context: &[String],
    ) -> Result<Translation, String> {
        let token_budget = (source.chars().count() + 80).clamp(128, 640);
        let prepared = live_source(settings, source);
        let (mut prompt, data) = translation_messages(settings, source, context);
        prompt.push_str(" Return one translation only, with no notes or alternative wordings.");
        // Keep the allocation fixed as the live dialogue grows or shrinks.
        let context_size = chat_context_size(settings);
        let mut body = json!({
            "model":settings.model,"stream":false,"think":false,"keep_alive":settings.keep_alive,
            "options":{"temperature":settings.temperature,"num_predict":token_budget,"num_ctx":context_size},
            "format":{
                "type":"object",
                "properties":{"translation":{"type":"string"}},
                "required":["translation"],
                "additionalProperties":false
            },
            "messages":[{"role":"system","content":prompt},{"role":"user","content":data}]
        });
        let verify_language = english_to_hungarian(settings)
            && !settings.source_language.trim().eq_ignore_ascii_case("auto")
            && source.split_whitespace().count() >= 1;
        let url = Self::url(&settings.endpoint, "api/chat")?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(settings.timeout_seconds);
        let mut elapsed = None;
        for attempt in 0..2 {
            let response = self
                .0
                .post(url.clone())
                .timeout(deadline.saturating_duration_since(tokio::time::Instant::now()))
                .json(&body)
                .send()
                .await;
            let chat = receive_chat(response).await?;
            if let Some(ns) = chat.eval_duration {
                elapsed = Some(elapsed.unwrap_or(0.0) + ns as f64 / 1_000_000.0);
            }
            if chat.done
                && chat.done_reason.as_deref() != Some("length")
                && let Ok(text) = parse_subtitle(&chat.message.content, source)
            {
                if !left_in_english(settings, source, &text)
                    && (prepared == source || !left_in_english(settings, &prepared, &text))
                {
                    return Ok(Translation {
                        text,
                        inference_ms: elapsed,
                        usage: None,
                    });
                }
            }
            if attempt == 0 {
                let mut retry_prompt = format!(
                    "{prompt}\nPut only the spoken dialogue in the target language in the translation field."
                );
                let (_, mut retry_data) = translation_messages(settings, source, &[]);
                if verify_language
                    && settings.prompt == PROMPT
                    && settings.glossary.is_empty()
                    && settings.context_note.is_empty()
                {
                    retry_prompt = "Fordítsd magyarra az angol játékszöveget. Csak a magyar mondatot írd a translation mezőbe.".into();
                    let mut chars = prepared.chars();
                    let mut line = chars
                        .next()
                        .expect("A subtitle is never empty")
                        .to_uppercase()
                        .collect::<String>();
                    line.push_str(chars.as_str());
                    if !line.ends_with(['.', '!', '?', '…', '"', '”']) {
                        line.push('.');
                    }
                    retry_data = format!("Irány a magyar fordítás: {line}");
                }
                body["messages"][0]["content"] = json!(retry_prompt);
                body["messages"][1]["content"] = json!(retry_data);
                body["options"]["num_predict"] = json!((token_budget + 96).min(640));
            }
        }
        Err("The model did not return a usable subtitle.".into())
    }

    pub async fn pull(
        &self,
        raw: &str,
        model: &str,
        cancel: CancellationToken,
        progress: impl Fn(Value),
    ) -> Result<(), String> {
        if !valid_model(model) {
            return Err("Invalid local model name.".into());
        }
        let mut response = read(
            self.0
                .post(Self::url(raw, "api/pull")?)
                .json(&json!({ "model": model, "stream": true }))
                .send()
                .await,
        )
        .await?;
        let mut buffer = Vec::new();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err("Download cancelled.".into()),
                next = tokio::time::timeout(Duration::from_secs(120),response.chunk()) =>
                    next.map_err(|_|"Model download stalled.".to_string())?.map_err(|e|e.to_string())?,
            };
            let Some(chunk) = chunk else {
                break;
            };
            buffer.extend_from_slice(&chunk);
            while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
                let line = buffer.drain(..=end).collect::<Vec<_>>();
                if line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                let value: Value = serde_json::from_slice(&line).map_err(|e| e.to_string())?;
                if let Some(e) = value["error"].as_str() {
                    return Err(e.into());
                }
                let done = value["status"] == "success";
                progress(value);
                if done {
                    return Ok(());
                }
            }
            if buffer.len() > 256_000 {
                return Err("Unexpected Ollama download response.".into());
            }
        }
        Err("Ollama ended the download before reporting success.".into())
    }

    pub async fn delete(&self, raw: &str, model: &str) -> Result<(), String> {
        if !valid_model(model) {
            return Err("Invalid local model name.".into());
        }
        read(
            self.0
                .delete(Self::url(raw, "api/delete")?)
                .timeout(Duration::from_secs(10))
                .json(&json!({"model":model}))
                .send()
                .await,
        )
        .await?;
        Ok(())
    }
}

async fn read(response: Result<Response, reqwest::Error>) -> Result<Response, String> {
    let response = response.map_err(|e| {
        if e.is_connect() {
            "Cannot reach Ollama. Start the local Ollama application and check the endpoint."
                .to_string()
        } else if e.is_timeout() {
            "Ollama timed out. Increase the timeout or select a smaller model.".to_string()
        } else {
            format!("Ollama request failed: {e}")
        }
    })?;
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let details = response.json::<Value>().await.ok().and_then(|body| {
        body["error"]
            .as_str()
            .map(|s| s.chars().take(360).collect::<String>())
    });
    Err(format!(
        "Ollama returned {status}{}",
        details
            .map(|message| format!(": {message}"))
            .unwrap_or_default()
    ))
}

async fn receive_chat(response: Result<Response, reqwest::Error>) -> Result<Chat, String> {
    let response = read(response).await.map_err(|error| {
        log::debug!("Translation request: {error}");
        "The local model request failed. Check Ollama and try again.".to_string()
    })?;
    response.json().await.map_err(|error| {
        log::debug!("Translation response: {error}");
        "The model did not return a usable subtitle.".into()
    })
}

fn batch_reply(raw: &str, lines: &[&str]) -> Result<Vec<String>, String> {
    let response: Value = serde_json::from_str(raw).map_err(|_| "Invalid batch translation.")?;
    let results = response["lines"]
        .as_array()
        .filter(|items| items.len() == lines.len())
        .ok_or("Batch translation length mismatch.")?;
    results
        .iter()
        .zip(lines)
        .enumerate()
        .map(|(index, (item, source))| {
            if item["id"].as_u64() != Some(index as u64 + 1) {
                return Err("Batch translation order mismatch.".into());
            }
            let text = item["translation"]
                .as_str()
                .ok_or("Missing batch translation.")?;
            parse_subtitle(&json!({"translation":text}).to_string(), source)
        })
        .collect()
}

fn parse_subtitle(raw: &str, source: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Subtitle {
        translation: String,
    }
    if raw.len() > 16_000 {
        return Err("The model response was too long.".into());
    }
    let result: Subtitle = serde_json::from_str(raw)
        .map_err(|_| "The model response did not contain a valid subtitle.".to_string())?;
    dialogue_only(&result.translation, source)
}

pub(crate) fn dialogue_only(raw: &str, source: &str) -> Result<String, String> {
    if raw.contains('\u{fffd}') {
        return Err("The model did not return a usable subtitle.".into());
    }
    let text = strip_annotations(&sanitize(raw)?, source);
    let text = text
        .lines()
        .take_while(|line| !model_commentary(line))
        .collect::<Vec<_>>()
        .join("\n");
    let text = subtitle::clean(&text);
    if text.is_empty() {
        return Err("The model returned commentary instead of dialogue.".into());
    }
    Ok(text)
}

fn strip_annotations(text: &str, source: &str) -> String {
    let bracket = |ch| match ch {
        '(' | '（' => Some((0, true)),
        ')' | '）' => Some((0, false)),
        '[' | '［' => Some((1, true)),
        ']' | '］' => Some((1, false)),
        _ => None,
    };
    let mut counts = [[0u32; 2]; 2];
    for ch in source.chars() {
        if let Some((kind, open)) = bracket(ch) {
            counts[kind][usize::from(open)] += 1;
        }
    }
    let mut available = counts.map(|[close, open]| close.min(open));
    let mut stack = Vec::new();
    let mut group = String::new();
    let mut keep = false;
    let mut output = String::new();
    for ch in text.chars() {
        match bracket(ch) {
            Some((kind, true)) => {
                if stack.is_empty() {
                    keep = available[kind] > 0;
                    group.clear();
                }
                stack.push(kind);
                group.push(ch);
            }
            Some((kind, false)) if stack.last() == Some(&kind) => {
                stack.pop();
                group.push(ch);
                if stack.is_empty() && keep {
                    let inner = group.trim_matches(['(', ')', '[', ']', '（', '）', '［', '］']);
                    if !model_commentary(inner)
                        && ![
                            "alternatív",
                            "szó szerint",
                            "vagy így",
                            "alternative",
                            "literally",
                        ]
                        .iter()
                        .any(|prefix| inner.trim().to_lowercase().starts_with(prefix))
                    {
                        output.push_str(&group);
                        available[kind] -= 1;
                    }
                }
            }
            Some(_) => (),
            None if stack.is_empty() => output.push(ch),
            None => group.push(ch),
        }
    }
    for mark in ['.', ',', '!', '?', '…', ':', ';'] {
        output = output.replace(&format!(" {mark}"), &mark.to_string());
    }
    output
}

fn model_commentary(line: &str) -> bool {
    let diagnostic = |line: &str| {
        let text = line
            .trim_start_matches(['"', '„', '“', '-', '—', '*', '#', ' '])
            .to_lowercase();
        [
            "corrupted string",
            "invalid utf-8",
            "invalid utf8",
            "token limit exceeded",
            "malformed unicode",
            "unicode decode error",
            "<|assistant|>",
        ]
        .iter()
        .any(|indicator| text.contains(indicator))
            || [
                "az angol felirat maradt",
                "az angol felirat angolul maradt",
                "a felirat angolul maradt",
                "az eredeti angol felirat",
                "a korábbi válasz angol",
                "az előző válasz angol",
                "az eredeti szöveg angolul maradt",
                "a fordítás helyett az eredeti",
                "a modell nem",
                "a modell túl",
                "az llm túl",
                "az llm nem",
                "az llm hib",
                "llm error",
                "llm failed",
                "hibás a szöveg",
                "a szöveg hibás",
                "a megadott szöveg hibás",
                "a forrásszöveg hibás",
                "invalid input",
                "the input text is invalid",
                "the source text is invalid",
                "the text is invalid",
                "nem sikerült lefordítani",
                "cannot translate the provided",
                "i cannot translate the provided",
                "alternatív fordítás",
                "alternatíva:",
                "másképp:",
                "másik fordítás",
                "lehetséges fordítás",
                "alternative translation",
                "alternative:",
                "the previous answer remained in english",
                "the original english subtitle",
                "the subtitle remains in english",
                "the model returned",
                "as an ai language model",
                "here is the translation",
                "itt a fordítás",
                "íme a fordítás",
            ]
            .iter()
            .any(|prefix| text.starts_with(prefix))
            || (text.starts_with("llm")
                && [
                    "hib",
                    "túl hosszú",
                    "túl rövid",
                    "too long",
                    "error",
                    "invalid",
                    "timeout",
                ]
                .iter()
                .any(|word| text.contains(word)))
    };
    diagnostic(line) || subtitle::speaker_label(line).is_some_and(|(_, text)| diagnostic(text))
}

fn sanitize(raw: &str) -> Result<String, String> {
    if raw.len() > 8000 {
        return Err("The model response was too long.".into());
    }
    let mut text = raw.trim().to_string();
    for (open, close) in [("<think>", "</think>"), ("<analysis>", "</analysis>")] {
        while let Some(start) = text.to_ascii_lowercase().find(open) {
            let end = text[start..]
                .to_ascii_lowercase()
                .find(close)
                .ok_or_else(|| "The model returned unfinished reasoning.".to_string())?;
            text.replace_range(start..start + end + close.len(), "");
        }
        if let Some(end) = text.to_ascii_lowercase().rfind(close) {
            text = text[end + close.len()..].into();
        }
    }
    let mut text = text.trim();
    for prefix in ["translation:", "hungarian:", "fordítás:", "magyarul:"] {
        if text.to_lowercase().starts_with(prefix) {
            text = text[prefix.len()..].trim();
            break;
        }
    }
    let cleaned = subtitle::clean(text.trim_matches(['"', '“', '”', '„']));
    if cleaned.is_empty() {
        return Err("The model returned an empty subtitle.".into());
    }
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slang_hints_match_words_in_the_current_english_subtitle_and_yield_to_the_glossary() {
        let mut settings = Settings::default();
        let line = "We’re toast if the cops roll up.";
        let (_, text) = translation_messages(&settings, line, &["That's badass!".into()]);
        assert!(text.contains("we're toast = nekünk annyi"));
        assert!(text.contains("cops roll up = megjelennek a zsaruk"));
        assert!(!text.contains("badass ="));
        assert!(text.ends_with(line));
        settings
            .glossary
            .insert("We're toast".into(), "Végünk van".into());
        let (_, text) = translation_messages(&settings, line, &[]);
        assert!(!text.contains("we're toast ="));
        assert!(text.contains("Végünk van"));
        settings.target_language = "Spanish".into();
        assert!(
            !translation_messages(&settings, line, &[])
                .1
                .contains("megjelennek")
        );
    }

    #[tokio::test]
    #[ignore = "requires a running local Ollama and LINGUAPLAY_TEST_MODEL"]
    async fn samples_local_hungarian_slang_translation() {
        let settings = Settings {
            model: std::env::var("LINGUAPLAY_TEST_MODEL").expect("set LINGUAPLAY_TEST_MODEL"),
            endpoint: std::env::var("LINGUAPLAY_TEST_ENDPOINT")
                .unwrap_or_else(|_| Settings::default().endpoint),
            ..Settings::default()
        };
        let ollama = Ollama::new().unwrap();
        ollama
            .translate(&settings, "The gate is open.", &[])
            .await
            .unwrap();
        for (line, earlier) in [
            ("Dude, we just got played.", "The dealer set us up."),
            (
                "That's rich coming from you.",
                "You've never once been on time.",
            ),
            ("We're toast if the cops roll up.", "Hide the loot."),
            (
                "I'm not buying it.",
                "He said the package vanished on its own.",
            ),
            (
                "Whoa, that was badass!",
                "She just took out three guards on her own.",
            ),
            (
                "I got your back, bro.",
                "We'll get through the ambush together.",
            ),
            (
                "You really dropped the ball on that one.",
                "Everyone was counting on you.",
            ),
            (
                "The gate has been open since midnight.",
                "You should have locked it before leaving.",
            ),
        ] {
            let start = std::time::Instant::now();
            let result = ollama.translate(&settings, line, &[earlier.into()]).await;
            println!(
                "{line} | {:.0} ms | {}",
                start.elapsed().as_secs_f64() * 1000.0,
                result.map_or_else(|error| error, |result| result.text)
            );
        }
    }
    #[test]
    fn strips_reasoning_and_prefixes() {
        assert_eq!(
            sanitize("<think>do not show</think>\nFordítás: „Várj!”").unwrap(),
            "Várj!"
        );
        assert!(sanitize("<think>unfinished").is_err());
    }

    #[test]
    fn rejects_model_commentary_inside_otherwise_valid_json() {
        for text in [
            "Az angol felirat maradt, lefordítom.",
            "A korábbi válasz angolul maradt.",
        ] {
            assert!(parse_subtitle(&json!({"translation":text}).to_string(), "Wait!").is_err());
        }
        assert_eq!(
            parse_subtitle(r#"{"translation":"Cal: Várj itt!"}"#, "Cal: Wait here!").unwrap(),
            "Cal: Várj itt!"
        );
    }

    #[test]
    fn keeps_only_spoken_text_and_brackets_supported_by_the_source() {
        assert_eq!(
            dialogue_only(
                "Ne mozdulj (maradj ott)!\nAz LLM túl hosszú (a szöveg hibás)",
                "Don't move!"
            )
            .unwrap(),
            "Ne mozdulj!"
        );
        assert_eq!(
            dialogue_only(
                "(suttogva) Maradj itt. (Alternatív fordítás: Várj itt.)",
                "(whispering) Stay here."
            )
            .unwrap(),
            "(suttogva) Maradj itt."
        );
        assert_eq!(
            dialogue_only("Várj! (maradj\n ott)", "Wait!").unwrap(),
            "Várj!"
        );
        assert!(dialogue_only("LLM: Hibás a szöveg (invalid input)", "Wait!").is_err());
    }

    #[test]
    fn uses_translate_gemma_language_codes_and_template() {
        let settings = Settings::default();
        let prompt = translate_gemma_prompt(&settings, "Stay here.").unwrap();
        assert!(
            prompt.contains("English (en-US) to Hungarian (hu)"),
            "{prompt}"
        );
        assert!(prompt.ends_with("\n\n\nStay here."));
        assert!(prompt.contains("Hungarian tegeződés"));
        let other = Settings {
            target_language: "German".into(),
            ..settings
        };
        assert!(
            !translate_gemma_prompt(&other, "Stay here.")
                .unwrap()
                .contains("tegeződés")
        );
        assert!(translate_gemma("translategemma:12b"));
        assert!(!translate_gemma("gemma3:12b"));
    }

    #[test]
    fn blocks_diagnostic_tails_and_english_leakage_without_rejecting_names() {
        assert!(
            dialogue_only(
                "Corrupted string: details\nand more diagnostics follow",
                "Wait!"
            )
            .is_err()
        );
        assert!(dialogue_only("Bad UTF-8 �", "Wait!").is_err());
        assert_eq!(
            dialogue_only("Várj!\nError: corrupted string\ninternal result", "Wait!").unwrap(),
            "Várj!"
        );
        assert_eq!(
            spoken_body("C@l7: Várj meg itt!", Some("Cal")),
            "Várj meg itt!"
        );
        let mut settings = Settings::default();
        assert!(left_in_english(&settings, "Cal: Wait!", "Cal: Wait!"));
        assert!(left_in_english(
            &settings,
            "Open the gate.",
            "Nyisd ki a gate-et."
        ));
        assert!(left_in_english(
            &settings,
            "I said you have to wait here.",
            "Azt mondtam, you have to wait here."
        ));
        assert!(!left_in_english(
            &settings,
            "Meet me at Golden Gate.",
            "Találkozzunk a Golden Gate-nél."
        ));
        settings.glossary.insert("gate".into(), "Gate".into());
        assert!(!left_in_english(
            &settings,
            "Open the gate.",
            "Nyisd ki a Gate ajtaját."
        ));
    }

    #[test]
    fn prepares_known_idioms_without_reversing_the_speakers_roles() {
        let mut settings = Settings::default();
        assert_eq!(
            prepare_specialized_source("I’ve got your back, bro.", &settings),
            "You can count on me, buddy."
        );
        assert_eq!(
            prepare_specialized_source("He dropped the ball during practice.", &settings),
            "He dropped the ball during practice."
        );
        settings
            .glossary
            .insert("got your back".into(), "Segítelek".into());
        assert_eq!(
            prepare_specialized_source("I got your back.", &settings),
            "I got your back."
        );
    }
    #[test]
    fn accepts_only_the_structured_translation_field() {
        assert_eq!(
            parse_subtitle(r#"{"translation":"Várj!"}"#, "Wait!").unwrap(),
            "Várj!"
        );
        assert!(parse_subtitle(r#"{"reasoning":"We need to translate."}"#, "Wait!").is_err());
        assert!(parse_subtitle(r#"{"translation":""}"#, "Wait!").is_err());
        assert!(parse_subtitle("Let me think through this.", "Wait!").is_err());
    }

    #[test]
    fn only_accepts_loopback_endpoints() {
        for url in [
            "http://localhost:11434",
            "http://[::1]:11434",
            "http://127.0.0.1:11434",
        ] {
            assert!(endpoint(url).is_ok(), "{url}");
        }
        for url in [
            "https://ollama.com",
            "http://localhost.evil.test",
            "http://localhost:11434/api",
            "http://u@localhost",
        ] {
            assert!(endpoint(url).is_err(), "{url}");
        }
    }

    #[tokio::test]
    #[ignore = "requires a running local Ollama and an installed model"]
    async fn measures_short_dialogue_context_on_a_warm_model() {
        use std::time::Instant;
        let ollama = Ollama::new().unwrap();
        let settings = Settings {
            model: std::env::var("LINGUAPLAY_TEST_MODEL").unwrap_or_else(|_| "qwen3:4b".into()),
            temperature: 0.0,
            ..Settings::default()
        };
        ollama
            .translate(&settings, "Wait here.", &[])
            .await
            .unwrap();
        let samples = [
            (
                "Don't drop the bass.",
                [
                    "This is the biggest fish I've ever caught.",
                    "Hold it with both hands.",
                ],
            ),
            (
                "Take the bat.",
                [
                    "The baseball game starts in five minutes.",
                    "You'll swing first.",
                ],
            ),
            (
                "The seal is broken.",
                [
                    "Nobody has opened the king's letter.",
                    "Look closely at the wax.",
                ],
            ),
            (
                "It's too light.",
                ["I bought this armor to protect you.", "Try picking it up."],
            ),
            (
                "Leave the draft here.",
                [
                    "The editor will meet us tomorrow.",
                    "She wants to read the unfinished manuscript.",
                ],
            ),
            (
                "I need a new mouse.",
                [
                    "The computer still turns on.",
                    "The cursor won't move when I push this around.",
                ],
            ),
        ];
        let mut times = [Vec::new(), Vec::new()];
        for (index, (source, dialogue)) in samples.into_iter().enumerate() {
            let context = dialogue.map(str::to_owned);
            for offset in 0..2 {
                let arm = (index + offset) % 2;
                let preceding: &[String] = if arm == 0 { &[] } else { &context };
                let started = Instant::now();
                let output = ollama
                    .translate(&settings, source, preceding)
                    .await
                    .unwrap();
                let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                times[arm].push(elapsed);
                println!(
                    "{elapsed:.0} ms (context={arm}) {source} -> {}",
                    output.text
                );
            }
        }
        let median = times.map(|mut values| {
            values.sort_by(f64::total_cmp);
            (values[2] + values[3]) / 2.0
        });
        println!(
            "Warm median: {:.0} ms without context, {:.0} ms with two preceding lines.",
            median[0], median[1]
        );
    }
}
