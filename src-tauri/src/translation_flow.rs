use std::future::Future;

use tracing::{info, warn};

use crate::{
    local_dictionary::{
        merge_free_dictionary_supplement, FreeDictionarySupplement, OfflineDictionaryEntry,
    },
    translation_domain::{TranslationConfig, TranslationContent, TranslationResult},
};

pub trait DictionaryGateway: Send + Sync {
    fn lookup_local(&self, text: &str) -> Result<Option<OfflineDictionaryEntry>, String>;

    fn fetch_supplement<'a>(
        &'a self,
        text: &'a str,
    ) -> impl Future<Output = Result<Option<FreeDictionarySupplement>, String>> + Send + 'a;
}

pub trait ProviderGateway: Send + Sync {
    fn translate<'a>(
        &'a self,
        text: &'a str,
        config: &'a TranslationConfig,
    ) -> impl Future<Output = Result<TranslationContent, String>> + Send + 'a;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolutionStage {
    InputAccepted { text: String },
    LocalResultAvailable(TranslationResult, OfflineDictionaryEntry),
    EnrichmentAvailable(TranslationResult),
    RemoteTranslationInProgress,
    Completed(TranslationResult),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolutionError {
    Cancelled,
    Failed(String),
}

impl ResolutionError {
    pub fn into_message(self) -> String {
        match self {
            Self::Cancelled => "翻译请求已取消".to_string(),
            Self::Failed(message) => message,
        }
    }
}

pub async fn resolve_translation<D, P, F, C>(
    dictionary: &D,
    providers: &P,
    config: &TranslationConfig,
    text: &str,
    defer_supplement: bool,
    mut report: F,
    is_cancelled: C,
) -> Result<TranslationResult, ResolutionError>
where
    D: DictionaryGateway,
    P: ProviderGateway,
    F: FnMut(ResolutionStage) -> Result<(), String>,
    C: Fn() -> bool,
{
    let text = text.trim();
    if text.is_empty() {
        return Err(ResolutionError::Failed("输入文本为空".to_string()));
    }

    report_stage(
        &mut report,
        &is_cancelled,
        ResolutionStage::InputAccepted {
            text: text.to_string(),
        },
    )?;

    let is_word = is_single_word(text);
    // 工单03：日志不记录原文，只保留类型和字符数作为诊断信息。
    info!(
        "开始翻译，类型: {}, 字符数: {}",
        if is_word { "单词" } else { "句子" },
        text.chars().count()
    );

    if is_word {
        let local_entry = lookup_local(dictionary, text).map_err(ResolutionError::Failed)?;

        if let Some(entry) = local_entry.filter(|e| !e.translated_text.trim().is_empty()) {
            let local_result = TranslationResult::from_content(
                text.to_string(),
                content_from_dictionary_entry(entry.clone()),
            );
            report_stage(
                &mut report,
                &is_cancelled,
                ResolutionStage::LocalResultAvailable(local_result.clone(), entry.clone()),
            )?;

            if config.suppress_supplement || defer_supplement {
                report_stage(
                    &mut report,
                    &is_cancelled,
                    ResolutionStage::Completed(local_result.clone()),
                )?;
                return Ok(local_result);
            }

            let supplement = dictionary.fetch_supplement(text).await;
            ensure_active(&is_cancelled)?;

            let final_result = match supplement {
                Ok(supplement) => {
                    let merged = merge_free_dictionary_supplement(entry, supplement);
                    let enriched = local_result.with_content(content_from_dictionary_entry(merged));
                    if enriched != local_result {
                        report_stage(
                            &mut report,
                            &is_cancelled,
                            ResolutionStage::EnrichmentAvailable(enriched.clone()),
                        )?;
                        enriched
                    } else {
                        local_result
                    }
                }
                Err(error) => {
                    // 补全错误由 translator 生成且已去除 URL（URL 路径含查询单词）。
                    warn!("Free Dictionary 补全失败: {}", error);
                    local_result
                }
            };

            report_stage(
                &mut report,
                &is_cancelled,
                ResolutionStage::Completed(final_result.clone()),
            )?;
            return Ok(final_result);
        }

        // An English definition or the input itself is not a Chinese translation.
        // Use Free Dictionary only for enriching an existing English local hit.
        let dictionary_error = format!("未找到单词 \"{}\" 的释义", text);
        return resolve_remote(
            providers,
            config,
            text,
            Some(dictionary_error),
            report,
            is_cancelled,
        )
        .await;
    }

    resolve_remote(providers, config, text, None, report, is_cancelled).await
}

async fn resolve_remote<P, F, C>(
    providers: &P,
    config: &TranslationConfig,
    text: &str,
    dictionary_error: Option<String>,
    mut report: F,
    is_cancelled: C,
) -> Result<TranslationResult, ResolutionError>
where
    P: ProviderGateway,
    F: FnMut(ResolutionStage) -> Result<(), String>,
    C: Fn() -> bool,
{
    report_stage(
        &mut report,
        &is_cancelled,
        ResolutionStage::RemoteTranslationInProgress,
    )?;

    let content = providers.translate(text, config).await;
    ensure_active(&is_cancelled)?;

    let content = content.map_err(|remote_error| {
        ResolutionError::Failed(match dictionary_error {
            Some(dictionary_error) => {
                format!("{}；在线翻译回退失败: {}", dictionary_error, remote_error)
            }
            None => remote_error,
        })
    })?;

    let result = TranslationResult::from_content(text.to_string(), content);
    report_stage(
        &mut report,
        &is_cancelled,
        ResolutionStage::Completed(result.clone()),
    )?;
    Ok(result)
}

fn report_stage<F, C>(
    report: &mut F,
    is_cancelled: &C,
    stage: ResolutionStage,
) -> Result<(), ResolutionError>
where
    F: FnMut(ResolutionStage) -> Result<(), String>,
    C: Fn() -> bool,
{
    ensure_active(is_cancelled)?;
    report(stage).map_err(ResolutionError::Failed)
}

fn ensure_active<C>(is_cancelled: &C) -> Result<(), ResolutionError>
where
    C: Fn() -> bool,
{
    if is_cancelled() {
        Err(ResolutionError::Cancelled)
    } else {
        Ok(())
    }
}

fn lookup_local<D>(dictionary: &D, text: &str) -> Result<Option<OfflineDictionaryEntry>, String>
where
    D: DictionaryGateway,
{
    // is_single_word already validated every segment, including contractions.
    dictionary.lookup_local(text)
}

pub fn is_local_dictionary_candidate(text: &str) -> bool {
    !text.is_empty()
        && !text.contains(' ')
        && !text.contains(',')
        && !text.contains('.')
        && text.chars().all(|ch| ch.is_ascii_alphabetic())
}

pub fn is_single_word(text: &str) -> bool {
    let word = text.trim();
    !word.is_empty()
        && !word.bytes().skip(1).any(|b| b.is_ascii_uppercase())
        && word.split(['\'', '-']).all(is_local_dictionary_candidate)
}

pub(crate) fn content_from_dictionary_entry(entry: OfflineDictionaryEntry) -> TranslationContent {
    TranslationContent {
        source_lang: Some("en".to_owned()),
        translated_text: entry.translated_text,
        phonetic: entry.phonetic,
        us_phonetic: entry.us_phonetic,
        uk_phonetic: entry.uk_phonetic,
        audio_url: entry.audio_url,
        explains: entry.explains,
        examples: entry.examples,
        synonyms: entry.synonyms,
        word_type: entry.word_type,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct FakeDictionary {
        local: Option<OfflineDictionaryEntry>,
        local_error: Option<String>,
        supplements: Mutex<VecDeque<Result<Option<FreeDictionarySupplement>, String>>>,
    }

    impl DictionaryGateway for FakeDictionary {
        fn lookup_local(&self, _text: &str) -> Result<Option<OfflineDictionaryEntry>, String> {
            match self.local_error.as_ref() {
                Some(error) => Err(error.clone()),
                None => Ok(self.local.clone()),
            }
        }

        fn fetch_supplement<'a>(
            &'a self,
            _text: &'a str,
        ) -> impl Future<Output = Result<Option<FreeDictionarySupplement>, String>> + Send + 'a
        {
            let result = self.supplements.lock().pop_front().unwrap_or(Ok(None));
            async move { result }
        }
    }

    #[derive(Default)]
    struct FakeProviders {
        calls: Mutex<Vec<String>>,
        youdao: Mutex<VecDeque<Result<TranslationContent, String>>>,
        microsoft: Mutex<VecDeque<Result<TranslationContent, String>>>,
        google: Mutex<VecDeque<Result<TranslationContent, String>>>,
    }

    impl ProviderGateway for FakeProviders {
        fn translate<'a>(
            &'a self,
            _text: &'a str,
            config: &'a TranslationConfig,
        ) -> impl Future<Output = Result<TranslationContent, String>> + Send + 'a {
            let provider = config.provider.trim().to_ascii_lowercase();
            let result = match provider.as_str() {
                "microsoft" => {
                    if config.microsoft_key.trim().is_empty() {
                        Err("使用微软翻译需要配置 Microsoft Translator Key".to_string())
                    } else {
                        self.calls.lock().push("microsoft".to_string());
                        self.microsoft
                            .lock()
                            .pop_front()
                            .unwrap_or_else(|| Err("unexpected microsoft call".to_string()))
                    }
                }
                "google" => {
                    if config.google_api_key.trim().is_empty() {
                        Err("使用 Google 翻译需要配置 API Key，请在设置中配置".to_string())
                    } else {
                        self.calls.lock().push("google".to_string());
                        self.google
                            .lock()
                            .pop_front()
                            .unwrap_or_else(|| Err("unexpected google call".to_string()))
                    }
                }
                _ => {
                    if config.youdao_app_key.trim().is_empty()
                        || config.youdao_app_secret.trim().is_empty()
                    {
                        Err("翻译句子需要配置有道翻译 API，请在设置中配置".to_string())
                    } else {
                        self.calls.lock().push("youdao".to_string());
                        self.youdao
                            .lock()
                            .pop_front()
                            .unwrap_or_else(|| Err("unexpected youdao call".to_string()))
                    }
                }
            };
            async move { result }
        }
    }

    fn local_entry() -> OfflineDictionaryEntry {
        OfflineDictionaryEntry {
            word: "hello".to_string(),
            translated_text: "你好".to_string(),
            phonetic: None,
            us_phonetic: None,
            uk_phonetic: None,
            audio_url: None,
            explains: vec!["int. 你好".to_string()],
            examples: Vec::new(),
            synonyms: Vec::new(),
            word_type: Some("int".to_string()),
        }
    }

    fn supplement() -> FreeDictionarySupplement {
        FreeDictionarySupplement {
            phonetic: Some("/həˈloʊ/".to_string()),
            audio_url: Some("https://example.com/hello.mp3".to_string()),
            explains: vec!["interjection. greeting".to_string()],
            examples: vec!["Hello, world!".to_string()],
            synonyms: vec!["hi".to_string()],
        }
    }

    fn remote_content(text: &str) -> TranslationContent {
        TranslationContent {
            translated_text: text.to_string(),
            ..TranslationContent::default()
        }
    }

    #[test]
    fn single_word_detection_accepts_regular_words_only() {
        assert!(is_single_word("hello"));
        assert!(is_single_word("well-known"));
        assert!(is_single_word("don't"));
        assert!(!is_single_word("hello world"));
        assert!(!is_single_word("camelCase"));
        assert!(!is_single_word(""));
    }

    #[test]
    fn only_local_english_hits_can_request_an_english_supplement() {
        tauri::async_runtime::block_on(async {
            for text in ["おはよう", "上海", "hello", "한글", "---"] {
                let dictionary = FakeDictionary {
                    supplements: Mutex::new(VecDeque::from([Ok(Some(supplement()))])),
                    ..FakeDictionary::default()
                };
                let providers = FakeProviders {
                    google: Mutex::new(VecDeque::from([Ok(remote_content("中文译文"))])),
                    ..FakeProviders::default()
                };
                let config = TranslationConfig {
                    provider: "google".into(),
                    google_api_key: "test".into(),
                    ..TranslationConfig::default()
                };
                let result = resolve_translation(
                    &dictionary,
                    &providers,
                    &config,
                    text,
                    false,
                    |_| Ok(()),
                    || false,
                )
                .await
                .unwrap();
                assert_eq!(result.translated_text, "中文译文");
                assert_eq!(result.source_lang, "auto");
                assert_eq!(dictionary.supplements.lock().len(), 1);
                assert_eq!(providers.calls.lock().len(), 1);
            }
        });
    }

    #[test]
    fn local_lookup_respects_privacy_and_can_finish_before_enrichment() {
        tauri::async_runtime::block_on(async {
            for (suppress_supplement, defer) in [(true, false), (false, true)] {
                let dictionary = FakeDictionary {
                    local: Some(local_entry()),
                    supplements: Mutex::new(VecDeque::from([Ok(Some(supplement()))])),
                    local_error: None,
                };
                let providers = FakeProviders::default();
                let config = TranslationConfig {
                    suppress_supplement,
                    ..TranslationConfig::default()
                };
                let result = resolve_translation(
                    &dictionary,
                    &providers,
                    &config,
                    "hello",
                    defer,
                    |_| Ok(()),
                    || false,
                )
                .await
                .unwrap();
                assert_eq!(result.source_lang, "en");
                assert_eq!(dictionary.supplements.lock().len(), 1);
                assert!(providers.calls.lock().is_empty());
            }
        });
    }

    #[test]
    fn local_result_is_reported_before_enrichment() {
        tauri::async_runtime::block_on(async {
            let dictionary = FakeDictionary {
                local: Some(local_entry()),
                supplements: Mutex::new(VecDeque::from([Ok(Some(supplement()))])),
                local_error: None,
            };
            let providers = FakeProviders::default();
            let mut stages = Vec::new();

            let result = resolve_translation(
                &dictionary,
                &providers,
                &TranslationConfig::default(),
                "hello",
                false,
                |stage| {
                    stages.push(stage);
                    Ok(())
                },
                || false,
            )
            .await
            .unwrap();

            assert_eq!(result.examples, Some(vec!["Hello, world!".to_string()]));
            assert!(matches!(stages[0], ResolutionStage::InputAccepted { .. }));
            assert!(matches!(
                stages[1],
                ResolutionStage::LocalResultAvailable(..)
            ));
            assert!(matches!(stages[2], ResolutionStage::EnrichmentAvailable(_)));
            assert!(matches!(stages[3], ResolutionStage::Completed(_)));
            assert!(providers.calls.lock().is_empty());
        });
    }

    #[test]
    fn empty_local_translation_is_a_miss_not_an_english_gloss() {
        tauri::async_runtime::block_on(async {
            let mut entry = local_entry();
            entry.translated_text.clear();
            entry.explains = vec!["an English gloss".into()];
            let dictionary = FakeDictionary {
                local: Some(entry),
                ..Default::default()
            };
            let providers = FakeProviders {
                google: Mutex::new(VecDeque::from([Ok(remote_content("中文译文"))])),
                ..Default::default()
            };
            let config = TranslationConfig {
                provider: "google".into(),
                google_api_key: "fixture".into(),
                ..Default::default()
            };
            let result = resolve_translation(
                &dictionary,
                &providers,
                &config,
                "hello",
                false,
                |_| Ok(()),
                || false,
            )
            .await
            .unwrap();
            assert_eq!(result.translated_text, "中文译文");
        });
    }

    #[test]
    fn local_miss_uses_current_configured_provider() {
        tauri::async_runtime::block_on(async {
            let dictionary = FakeDictionary {
                local: None,
                supplements: Mutex::new(VecDeque::from([Ok(None)])),
                local_error: None,
            };
            let providers = FakeProviders {
                microsoft: Mutex::new(VecDeque::from([Ok(remote_content("你好"))])),
                ..FakeProviders::default()
            };
            let config = TranslationConfig {
                provider: "microsoft".to_string(),
                microsoft_key: "key".to_string(),
                ..TranslationConfig::default()
            };

            let result = resolve_translation(
                &dictionary,
                &providers,
                &config,
                "hello",
                false,
                |_| Ok(()),
                || false,
            )
            .await
            .unwrap();

            assert_eq!(result.translated_text, "你好");
            assert_eq!(providers.calls.lock().as_slice(), ["microsoft"]);
        });
    }

    #[test]
    fn google_provider_is_selected_for_remote_sentences() {
        tauri::async_runtime::block_on(async {
            let dictionary = FakeDictionary::default();
            let providers = FakeProviders {
                google: Mutex::new(VecDeque::from([Ok(remote_content("你好"))])),
                ..FakeProviders::default()
            };
            let config = TranslationConfig {
                provider: "google".to_string(),
                google_api_key: "google-key".to_string(),
                ..TranslationConfig::default()
            };

            let result = resolve_translation(
                &dictionary,
                &providers,
                &config,
                "hello world",
                false,
                |_| Ok(()),
                || false,
            )
            .await
            .unwrap();

            assert_eq!(result.translated_text, "你好");
            assert_eq!(providers.calls.lock().as_slice(), ["google"]);
        });
    }

    #[test]
    fn missing_google_credentials_fail_before_provider_call() {
        tauri::async_runtime::block_on(async {
            let dictionary = FakeDictionary::default();
            let providers = FakeProviders::default();
            let config = TranslationConfig {
                provider: "google".to_string(),
                ..TranslationConfig::default()
            };

            let error = resolve_translation(
                &dictionary,
                &providers,
                &config,
                "hello world",
                false,
                |_| Ok(()),
                || false,
            )
            .await
            .unwrap_err()
            .into_message();

            assert_eq!(error, "使用 Google 翻译需要配置 API Key，请在设置中配置");
            assert!(providers.calls.lock().is_empty());
        });
    }

    #[test]
    fn local_lookup_error_stops_before_online_collaborators() {
        for error_message in [
            "本地词典资源不可用，请重新安装或检查 dictionary.db",
            "local database unavailable",
        ] {
            tauri::async_runtime::block_on(async {
                let dictionary = FakeDictionary {
                    local: None,
                    local_error: Some(error_message.to_string()),
                    supplements: Mutex::new(VecDeque::from([Ok(None)])),
                };
                let providers = FakeProviders::default();

                let error = resolve_translation(
                    &dictionary,
                    &providers,
                    &TranslationConfig::default(),
                    "hello",
                    false,
                    |_| Ok(()),
                    || false,
                )
                .await
                .unwrap_err()
                .into_message();

                // 缺资源和读取失败都必须 fail-fast：不得请求在线词典或翻译服务。
                assert_eq!(error, error_message);
                assert_eq!(dictionary.supplements.lock().len(), 1);
                assert!(providers.calls.lock().is_empty());
            });
        }
    }

    #[test]
    fn missing_youdao_credentials_fail_before_provider_call() {
        tauri::async_runtime::block_on(async {
            let dictionary = FakeDictionary::default();
            let providers = FakeProviders::default();

            let error = resolve_translation(
                &dictionary,
                &providers,
                &TranslationConfig::default(),
                "hello world",
                false,
                |_| Ok(()),
                || false,
            )
            .await
            .unwrap_err()
            .into_message();

            assert_eq!(error, "翻译句子需要配置有道翻译 API，请在设置中配置");
            assert!(providers.calls.lock().is_empty());
        });
    }

    #[test]
    fn provider_failure_keeps_dictionary_context() {
        tauri::async_runtime::block_on(async {
            let dictionary = FakeDictionary {
                local: None,
                supplements: Mutex::new(VecDeque::from([Ok(None)])),
                local_error: None,
            };
            let providers = FakeProviders {
                youdao: Mutex::new(VecDeque::from([Err("provider unavailable".to_string())])),
                ..FakeProviders::default()
            };

            let config = TranslationConfig {
                youdao_app_key: "key".to_string(),
                youdao_app_secret: "secret".to_string(),
                ..TranslationConfig::default()
            };

            let error = resolve_translation(
                &dictionary,
                &providers,
                &config,
                "hello",
                false,
                |_| Ok(()),
                || false,
            )
            .await
            .unwrap_err()
            .into_message();

            assert_eq!(
                error,
                "未找到单词 \"hello\" 的释义；在线翻译回退失败: provider unavailable"
            );
        });
    }

    /// 工单03：成功/失败/本地命中三条路径的日志都不得包含原文或译文 marker。
    /// 只捕获内存日志，不读取任何真实日志文件。
    #[test]
    fn resolution_logs_omit_source_and_translation_markers() {
        const SOURCE_MARKER: &str = "syntheticsourcemarkerqz";
        const SENTENCE_MARKER: &str = "SYNTHETIC_SENTENCE_MARKER_91c2";
        const TRANSLATION_MARKER: &str = "SYNTHETIC_TRANSLATION_MARKER_5be0";

        let logs = crate::logger::capture_logs_for_test(|| {
            tauri::async_runtime::block_on(async {
                let config = TranslationConfig {
                    youdao_app_key: "key".to_string(),
                    youdao_app_secret: "secret".to_string(),
                    ..TranslationConfig::default()
                };

                // 句子 → 远程成功
                let providers = FakeProviders {
                    youdao: Mutex::new(VecDeque::from([Ok(remote_content(TRANSLATION_MARKER))])),
                    ..FakeProviders::default()
                };
                let sentence = format!("{SENTENCE_MARKER} private sentence");
                let result = resolve_translation(
                    &FakeDictionary::default(),
                    &providers,
                    &config,
                    &sentence,
                    false,
                    |_| Ok(()),
                    || false,
                )
                .await
                .unwrap();
                assert_eq!(result.translated_text, TRANSLATION_MARKER);

                // 单词 → 本地命中，补全失败
                let mut entry = local_entry();
                entry.translated_text = TRANSLATION_MARKER.to_string();
                let dictionary = FakeDictionary {
                    local: Some(entry),
                    local_error: None,
                    supplements: Mutex::new(VecDeque::from([Err("network down".to_string())])),
                };
                resolve_translation(
                    &dictionary,
                    &FakeProviders::default(),
                    &config,
                    SOURCE_MARKER,
                    false,
                    |_| Ok(()),
                    || false,
                )
                .await
                .unwrap();

                // 单词 → 本地未命中，词典无结果，远程失败
                let providers = FakeProviders {
                    youdao: Mutex::new(VecDeque::from([Err("provider unavailable".to_string())])),
                    ..FakeProviders::default()
                };
                let error = resolve_translation(
                    &FakeDictionary::default(),
                    &providers,
                    &config,
                    SOURCE_MARKER,
                    false,
                    |_| Ok(()),
                    || false,
                )
                .await
                .unwrap_err()
                .into_message();
                // 返回给 UI 的错误仍可包含单词（不是日志），这里只确认路径确实走到失败分支。
                assert!(error.contains(SOURCE_MARKER));
            });
        });

        assert!(logs.contains("字符数"), "日志应被捕获: {logs}");
        for marker in [SOURCE_MARKER, SENTENCE_MARKER, TRANSLATION_MARKER] {
            assert!(!logs.contains(marker), "日志泄露 {marker}: {logs}");
        }
    }
}
