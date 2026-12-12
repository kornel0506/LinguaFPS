use crate::{
    config::Settings,
    db::Database,
    ollama::{self, TokenUsage, Translation},
    subtitle,
};
use reqwest::{
    Client, Request, StatusCode, Url,
    header::{AUTHORIZATION, HeaderValue, RETRY_AFTER},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    },
    core::PCWSTR,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Ollama,
    Openai,
    Gemini,
    Compatible,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    pub provider: Provider,
    pub model: String,
    pub base_url: String,
    pub saved_models: BTreeMap<Provider, String>,
}

impl Options {
    pub fn validate(&self) -> Result<(), String> {
        if self.provider == Provider::Ollama {
            return Ok(());
        }
        if !self.model.trim().is_empty() {
            self.model_id()?;
        }
        if self.provider == Provider::Compatible && !self.base_url.trim().is_empty() {
            self.base()?;
        }
        Ok(())
    }

    fn model_id(&self) -> Result<&str, String> {
        let model = self.model.trim();
        let model = if self.provider == Provider::Gemini {
            model.strip_prefix("models/").unwrap_or(model)
        } else {
            model
        };
        if model.is_empty()
            || model.len() > 200
            || !model.bytes().all(|ch| {
                ch.is_ascii_alphanumeric()
                    || b"-_.".contains(&ch)
                    || (self.provider != Provider::Gemini && b":@/".contains(&ch))
            })
            || (self.provider == Provider::Gemini && matches!(model, "." | ".."))
        {
            return Err("Enter a valid online model ID.".into());
        }
        Ok(model)
    }

    fn base(&self) -> Result<Url, String> {
        match self.provider {
            Provider::Openai => Ok(Url::parse("https://api.openai.com/v1/").unwrap()),
            Provider::Gemini => {
                Ok(Url::parse("https://generativelanguage.googleapis.com/v1beta/").unwrap())
            }
            Provider::Compatible => {
                let error = "Enter a valid HTTPS API base URL.";
                let mut url = Url::parse(self.base_url.trim()).map_err(|_| error.to_string())?;
                if url.scheme() != "https"
                    || url.host_str().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(error.into());
                }
                let path = url.path().trim_end_matches('/');
                let path = path.strip_suffix("/chat/completions").unwrap_or(path);
                url.set_path(&format!("{path}/"));
                Ok(url)
            }
            Provider::Ollama => Err("Select an online provider first.".into()),
        }
    }

    fn key_slot(&self) -> Result<String, String> {
        let base = self.base()?;
        Ok(format!(
            "{:x}",
            Sha256::digest(format!("{:?}:{base}", self.provider))
        ))
    }
}

pub(crate) fn protect(input: &[u8], encrypt: bool) -> Result<Vec<u8>, String> {
    let source = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        let result = if encrypt {
            CryptProtectData(
                &source,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &source,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        result.map_err(|_| "Windows could not access the protected API key.".to_string())?;
        if output.pbData.is_null() {
            return Err("Windows could not access the protected API key.".into());
        }
        let bytes = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = bytes.to_vec();
        bytes.fill(0);
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(result)
    }
}

pub fn key_present(db: &Database, options: &Options) -> Result<bool, String> {
    Ok(db.cloud_secret(&options.key_slot()?)?.is_some())
}

pub fn update_key(db: &Database, options: &Options, key: Option<&str>) -> Result<(), String> {
    let slot = options.key_slot()?;
    let Some(key) = key.map(str::trim) else {
        return db.save_cloud_secret(&slot, None);
    };
    if key.is_empty() || key.len() > 4096 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("Enter a valid API key.".into());
    }
    let encrypted = protect(key.as_bytes(), true)?;
    db.save_cloud_secret(&slot, Some(&encrypted))
}

pub fn client() -> Result<Client, String> {
    Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .pool_idle_timeout(Duration::from_secs(600))
        .tcp_keepalive(Duration::from_secs(30))
        .build()
        .map_err(|_| "Could not initialize the online API connection.".into())
}

#[derive(Clone)]
pub struct Cloud {
    client: Client,
    provider: Provider,
    model: String,
    url: Url,
    auth: HeaderValue,
    retry_at: Arc<Mutex<Option<Instant>>>,
}

impl Cloud {
    pub fn open(client: Client, db: &Database, options: &Options) -> Result<Self, String> {
        let encrypted = db
            .cloud_secret(&options.key_slot()?)?
            .ok_or("Save an API key for this provider in AI Models.")?;
        let mut key = protect(&encrypted, false)?;
        let result = Self::from_key(client, options, &key);
        key.fill(0);
        result
    }

    fn from_key(client: Client, options: &Options, key: &[u8]) -> Result<Self, String> {
        let model = options.model_id()?;
        let route = if options.provider == Provider::Gemini {
            format!("models/{model}:generateContent")
        } else {
            "chat/completions".into()
        };
        let url = options
            .base()?
            .join(&route)
            .map_err(|_| "Enter a valid HTTPS API base URL.")?;
        let mut bytes = Vec::new();
        if options.provider != Provider::Gemini {
            bytes.extend_from_slice(b"Bearer ");
        }
        bytes.extend_from_slice(key);
        let auth = HeaderValue::from_bytes(&bytes);
        bytes.fill(0);
        let mut auth = auth.map_err(|_| "Enter a valid API key.")?;
        auth.set_sensitive(true);
        Ok(Self {
            client,
            provider: options.provider,
            model: model.into(),
            url,
            auth,
            retry_at: Arc::new(Mutex::new(None)),
        })
    }

    pub fn identity(&self) -> String {
        format!("cloud-v1/{:?}/{}/{}", self.provider, self.url, self.model)
    }

    fn request(&self, prompt: &str, input: &str, timeout_seconds: u64) -> Result<Request, String> {
        let request = self
            .client
            .post(self.url.clone())
            .timeout(Duration::from_secs(timeout_seconds));
        let request = if self.provider == Provider::Gemini {
            let mut config = json!({"maxOutputTokens": 2048});
            match self.model.as_str() {
                "gemini-3.1-flash-lite" | "gemini-3.5-flash-lite" => {
                    config["thinkingConfig"] = json!({"thinkingLevel": "MINIMAL"});
                }
                "gemini-3.8-flash" => {
                    config["thinkingConfig"] = json!({"thinkingLevel": "LOW"});
                }
                _ => {}
            }
            request
                .header("x-goog-api-key", self.auth.clone())
                .json(&json!({
                    "systemInstruction":{"parts":[{"text":prompt}]},
                    "contents":[{"role":"user","parts":[{"text":input}]}],
                    "generationConfig":config
                }))
        } else {
            let mut body = json!({
                "model":self.model,
                "messages":[{"role":"system","content":prompt},{"role":"user","content":input}]
            });
            body[if self.provider == Provider::Openai {
                "max_completion_tokens"
            } else {
                "max_tokens"
            }] = json!(768);
            if self.provider == Provider::Openai
                && matches!(
                    self.model.as_str(),
                    "gpt-6-luna" | "gpt-5.4-mini" | "gpt-6.1-terra"
                )
            {
                body["reasoning_effort"] = json!("none");
            }
            request.header(AUTHORIZATION, self.auth.clone()).json(&body)
        };
        request
            .build()
            .map_err(|_| "Could not prepare the online translation request.".into())
    }

    pub async fn translate(
        &self,
        settings: &Settings,
        source: &str,
        context: &[String],
    ) -> Result<Translation, String> {
        let source = subtitle::clean(source);
        if source.is_empty() {
            return Err("Enter subtitle text to translate.".into());
        }
        let mut preferences = settings.clone();
        preferences.model.clone_from(&self.model);
        let lines = subtitle::utterances(&source);
        let results = if lines.len() == 2 {
            // Two simultaneous speakers are independent requests. Run them
            // together so the slower line does not add its full latency on top.
            let (first, second) = tokio::join!(
                self.translate_utterance(&preferences, &lines[0], context, settings),
                self.translate_utterance(&preferences, &lines[1], context, settings),
            );
            vec![first, second]
        } else {
            let mut results = Vec::with_capacity(lines.len());
            for line in &lines {
                results.push(
                    self.translate_utterance(&preferences, line, context, settings)
                        .await,
                );
            }
            results
        };
        let mut translated = Vec::with_capacity(lines.len());
        let mut usage = Some(TokenUsage::default());
        for result in results {
            let (text, stats) = result?;
            usage = usage.zip(stats).map(|(total, part)| total.add(part));
            translated.push(text);
        }
        Ok(Translation {
            text: translated.join("\n"),
            inference_ms: None,
            usage,
        })
    }

    async fn translate_utterance(
        &self,
        preferences: &Settings,
        line: &subtitle::Utterance<'_>,
        context: &[String],
        settings: &Settings,
    ) -> Result<(String, Option<TokenUsage>), String> {
        let (mut prompt, input) = ollama::translation_messages(preferences, &line.body, context);
        if ollama::english_to_hungarian(settings) {
            prompt.push_str(" Use natural informal Hungarian (tegeződés) unless formality is explicit in the source.");
        }
        let (raw, stats) = self
            .complete(&prompt, &input, settings.timeout_seconds)
            .await?;
        let text = ollama::dialogue_only(&raw, &line.body)?;
        let body = ollama::spoken_body(&text, line.speaker);
        if body.is_empty() || ollama::left_in_english(settings, &line.body, body) {
            return Err("The online model did not return a usable subtitle.".into());
        }
        Ok((
            subtitle::Utterance {
                speaker: line.speaker,
                body: body.into(),
            }
            .text(),
            stats,
        ))
    }

    async fn complete(
        &self,
        prompt: &str,
        input: &str,
        timeout_seconds: u64,
    ) -> Result<(String, Option<TokenUsage>), String> {
        if self
            .retry_at
            .lock()
            .ok()
            .and_then(|deadline| *deadline)
            .is_some_and(|at| at > Instant::now())
        {
            return Err("The online API limit was reached. Try again shortly.".into());
        }
        let request = self.request(prompt, input, timeout_seconds)?;
        let mut response = self.client.execute(request).await.map_err(|error| {
            if error.is_timeout() {
                "The online API request timed out."
            } else {
                "Could not reach the online API."
            }
        })?;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            let retry = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(12)
                .clamp(2, 90);
            if let Ok(mut at) = self.retry_at.lock() {
                *at = Some(Instant::now() + Duration::from_secs(retry));
            }
        }
        if !response.status().is_success() {
            return Err(api_error(response.status()).into());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Could not read the online API response.")?
        {
            if bytes.len() + chunk.len() > 192 * 1024 {
                return Err("The online API response is too large.".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let reply = serde_json::from_slice(&bytes)
            .map_err(|_| "The online API returned an unexpected response.")?;
        Ok((
            response_text(self.provider, &reply)?,
            response_usage(self.provider, &reply),
        ))
    }
}

fn response_usage(provider: Provider, reply: &Value) -> Option<TokenUsage> {
    let (input, output, cached) = if provider == Provider::Gemini {
        let usage = &reply["usageMetadata"];
        let input = usage["promptTokenCount"].as_u64()?;
        let thoughts = usage["thoughtsTokenCount"].as_u64().unwrap_or_default();
        let output = usage["candidatesTokenCount"]
            .as_u64()
            .map(|count| count.saturating_add(thoughts))
            .or_else(|| usage["totalTokenCount"].as_u64()?.checked_sub(input))?;
        (input, output, usage["cachedContentTokenCount"].as_u64())
    } else {
        let usage = &reply["usage"];
        (
            usage["prompt_tokens"].as_u64()?,
            usage["completion_tokens"].as_u64()?,
            usage["prompt_tokens_details"]["cached_tokens"].as_u64(),
        )
    };
    Some(TokenUsage {
        input,
        output,
        cached_input: cached.unwrap_or_default().min(input),
    })
}

fn api_error(status: StatusCode) -> &'static str {
    match status.as_u16() {
        401 | 403 => "The online API rejected the key or access to this model.",
        402 => "The online API requires billing or available credits.",
        404 => "The online API could not find the model or endpoint.",
        429 => "The online API limit was reached. Try again shortly.",
        500..=599 => "The online provider is temporarily unavailable.",
        _ => "The online API rejected the request. Check the model and endpoint.",
    }
}

fn response_text(provider: Provider, reply: &Value) -> Result<String, String> {
    let error = "The online model did not return a usable subtitle.";
    let text = if provider == Provider::Gemini {
        let candidate = &reply["candidates"][0];
        if candidate["finishReason"]
            .as_str()
            .is_some_and(|reason| reason != "STOP")
        {
            return Err(error.into());
        }
        candidate["content"]["parts"]
            .as_array()
            .ok_or(error)?
            .iter()
            .filter(|part| part["thought"].as_bool() != Some(true))
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("")
    } else {
        let choice = &reply["choices"][0];
        if choice["finish_reason"]
            .as_str()
            .is_some_and(|reason| reason != "stop")
        {
            return Err(error.into());
        }
        choice["message"]["content"]
            .as_str()
            .ok_or(error)?
            .to_owned()
    };
    if text.trim().is_empty() {
        Err(error.into())
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn options(provider: Provider, model: &str) -> Options {
        Options {
            provider,
            model: model.into(),
            base_url: "https://test.example/v1".into(),
            ..Options::default()
        }
    }

    #[test]
    fn prepares_the_three_https_wire_formats() {
        for (provider, model, expected, header) in [
            (
                Provider::Openai,
                "gpt-5.4-mini",
                "https://api.openai.com/v1/chat/completions",
                "authorization",
            ),
            (
                Provider::Gemini,
                "models/gemini-3.8-flash",
                "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.8-flash:generateContent",
                "x-goog-api-key",
            ),
            (
                Provider::Compatible,
                "vendor/model",
                "https://test.example/v1/chat/completions",
                "authorization",
            ),
        ] {
            let cloud = Cloud::from_key(
                client().unwrap(),
                &options(provider, model),
                b"fake-test-key",
            )
            .unwrap();
            let request = cloud.request("Prompt", "Wait here.", 12).unwrap();
            assert_eq!(request.url().as_str(), expected);
            assert!(request.headers()[header].is_sensitive());
            let body: Value =
                serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
            if provider == Provider::Gemini {
                assert_eq!(body["systemInstruction"]["parts"][0]["text"], "Prompt");
                assert_eq!(body["contents"][0]["parts"][0]["text"], "Wait here.");
            } else {
                assert_eq!(body["messages"][0]["content"], "Prompt");
                assert_eq!(body["messages"][1]["content"], "Wait here.");
                assert_eq!(body["model"], model);
            }
            assert!(!body.to_string().contains("fake-test-key"));
        }
    }

    #[test]
    fn keeps_reasoning_low_for_listed_cloud_models() {
        for (provider, model, setting) in [
            (Provider::Openai, "gpt-6-luna", "none"),
            (Provider::Openai, "gpt-5.4-mini", "none"),
            (Provider::Openai, "gpt-6.1-terra", "none"),
            (Provider::Gemini, "gemini-3.1-flash-lite", "MINIMAL"),
            (Provider::Gemini, "gemini-3.5-flash-lite", "MINIMAL"),
            (Provider::Gemini, "gemini-3.8-flash", "LOW"),
        ] {
            let cloud =
                Cloud::from_key(client().unwrap(), &options(provider, model), b"test").unwrap();
            let request = cloud.request("Translate", "Wait here.", 5).unwrap();
            let body: Value =
                serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
            let effort = if provider == Provider::Gemini {
                &body["generationConfig"]["thinkingConfig"]["thinkingLevel"]
            } else {
                &body["reasoning_effort"]
            };
            assert_eq!(effort, setting, "{model}");
        }
    }

    #[test]
    fn counts_paid_output_including_thinking_and_handles_missing_usage() {
        let usage = response_usage(
            Provider::Gemini,
            &json!({"usageMetadata":{
                "promptTokenCount":253,"candidatesTokenCount":37,"thoughtsTokenCount":19,
                "cachedContentTokenCount":20,"totalTokenCount":309,
            }}),
        )
        .unwrap();
        assert_eq!(
            usage,
            TokenUsage {
                input: 253,
                output: 56,
                cached_input: 20
            }
        );
        let chat = response_usage(
            Provider::Openai,
            &json!({"usage":{
                "prompt_tokens":200, "completion_tokens":41,
                "completion_tokens_details":{"reasoning_tokens":12},
                "prompt_tokens_details":{"cached_tokens":42},
            }}),
        )
        .unwrap();
        assert_eq!(
            usage.add(chat),
            TokenUsage {
                input: 453,
                output: 97,
                cached_input: 62
            }
        );
        assert!(response_usage(Provider::Compatible, &json!({"usage":null})).is_none());
    }

    #[test]
    fn prevents_credential_reuse_at_another_endpoint() {
        let mut original = options(Provider::Compatible, "vendor/model");
        let slot = original.key_slot().unwrap();
        original.base_url = "https://test.example/v1/chat/completions".into();
        assert_eq!(original.key_slot().unwrap(), slot);
        original.base_url = "https://different.example/v1".into();
        assert_ne!(original.key_slot().unwrap(), slot);
        for invalid in [
            "http://test.example/v1",
            "https://user@test.example/v1",
            "https://test.example/v1?key=abc",
        ] {
            original.base_url = invalid.into();
            assert!(original.validate().is_err());
        }
    }

    #[test]
    fn persists_and_removes_encrypted_keys_without_exposing_them_in_settings() {
        let db = Database::open(Path::new(":memory:")).unwrap();
        let options = options(Provider::Openai, "gpt-5.4-mini");
        let key = "fake-test-credential";
        assert!(!key_present(&db, &options).unwrap());
        update_key(&db, &options, Some(key)).unwrap();
        let stored = db
            .cloud_secret(&options.key_slot().unwrap())
            .unwrap()
            .unwrap();
        assert!(
            !stored
                .windows(key.len())
                .any(|bytes| bytes == key.as_bytes())
        );
        assert!(Cloud::open(client().unwrap(), &db, &options).is_ok());
        assert!(
            !serde_json::to_string(&Settings {
                cloud: options.clone(),
                ..Default::default()
            })
            .unwrap()
            .contains(key)
        );
        assert!(
            !key_present(
                &db,
                &Options {
                    provider: Provider::Gemini,
                    ..options.clone()
                }
            )
            .unwrap()
        );
        update_key(&db, &options, None).unwrap();
        assert!(!key_present(&db, &options).unwrap());
    }

    #[test]
    fn discards_thoughts_and_incomplete_messages() {
        let gemini = json!({"candidates":[{"finishReason":"STOP","content":{"parts":[
            {"thought":true,"text":"internal reasoning"},
            {"text":"Várj"},{"text":" itt."}
        ]}}]});
        assert_eq!(
            response_text(Provider::Gemini, &gemini).unwrap(),
            "Várj itt."
        );
        let chat =
            json!({"choices":[{"finish_reason":"length","message":{"content":"Várj itt."}}]});
        assert!(response_text(Provider::Openai, &chat).is_err());
        assert!(
            response_text(
                Provider::Gemini,
                &json!({"promptFeedback":{"blockReason":"SAFETY"}})
            )
            .is_err()
        );
    }

    #[tokio::test]
    #[ignore = "runs an ephemeral loopback HTTP test server"]
    async fn handles_online_translation_with_mock_providers() {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
        };
        for provider in [Provider::Openai, Provider::Gemini, Provider::Compatible] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = server.local_addr().unwrap();
            let worker = std::thread::spawn(move || {
                let (stream, _) = server.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(stream);
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line);
                }
                let headers = headers.to_ascii_lowercase();
                assert!(headers.contains(if provider == Provider::Gemini {
                    "x-goog-api-key: fake-test-key"
                } else {
                    "authorization: bearer fake-test-key"
                }));
                let length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                assert!(body.contains("Wait here."));
                assert!(body.contains("The bridge is unsafe."));
                assert!(!body.contains("fake-test-key"));
                let response = if provider == Provider::Gemini {
                    json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"Várj itt."}]}}],
                        "usageMetadata":{"promptTokenCount":85,"candidatesTokenCount":5,"thoughtsTokenCount":1}})
                } else {
                    json!({"choices":[{"finish_reason":"stop","message":{"content":"Várj itt."}}],
                        "usage":{"prompt_tokens":85,"completion_tokens":6}})
                }.to_string();
                write!(reader.get_mut(), "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).unwrap();
            });
            let client = Client::builder().no_proxy().build().unwrap();
            let mut cloud =
                Cloud::from_key(client, &options(provider, "test-model"), b"fake-test-key")
                    .unwrap();
            cloud.url = Url::parse(&format!("http://{address}/test")).unwrap();
            let settings = Settings {
                timeout_seconds: 4,
                ..Default::default()
            };
            let translated = cloud
                .translate(
                    &settings,
                    "Cal: Wait here.",
                    &["The bridge is unsafe.".into()],
                )
                .await
                .unwrap();
            assert_eq!(translated.text, "Cal: Várj itt.");
            assert_eq!(
                translated.usage,
                Some(TokenUsage {
                    input: 85,
                    output: 6,
                    cached_input: 0
                })
            );
            worker.join().unwrap();
        }
    }
}
