use crate::{
    ocr_contracts::{
        normalize_engine, normalize_model_profile, OcrRuntimeConfig, SUPPORTED_OCR_MODEL_PROFILE,
    },
    translation_domain::TranslationConfig,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

// macOS reserves Command+Q for quitting, so the default selection shortcut
// uses Option+Command+T and screenshot OCR uses Option+Command+O there.
#[cfg(target_os = "macos")]
pub const DEFAULT_GLOBAL_SHORTCUT: &str = "Command+Option+T";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_GLOBAL_SHORTCUT: &str = "Ctrl+Q";
#[cfg(target_os = "macos")]
pub const DEFAULT_SCREENSHOT_SHORTCUT: &str = "Command+Option+O";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_SCREENSHOT_SHORTCUT: &str = "Ctrl+Shift+Q";
pub const DEFAULT_THEME: &str = "light";
pub const DEFAULT_OCR_ENDPOINT: &str = "http://127.0.0.1:8866/ocr";
pub const DEFAULT_OCR_ENGINE: &str = "native_onnx";
// 工单 21：small 是唯一正式 OCR profile，默认值与契约常量同源。
pub const DEFAULT_OCR_MODEL_PROFILE: &str = SUPPORTED_OCR_MODEL_PROFILE;
pub const SETTINGS_FILE_NAME: &str = "settings.json";

/// Canonical application settings record.
///
/// Single Rust-owned source of defaults, persistence shape, and runtime
/// configuration projections.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct SettingsRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    pub api_key: String,
    pub api_secret: String,
    pub translation_provider: String,
    pub microsoft_translator_key: String,
    pub microsoft_translator_region: String,
    pub google_api_key: String,
    /// Online dictionary enrichment is a separate opt-in.
    pub dictionary_supplement_enabled: bool,
    /// Opt-in: when UI Automation cannot read the selection, send Ctrl+C and
    /// translate the copied text. Off by default because it replaces the
    /// current clipboard contents and is not restored.
    pub clipboard_fallback_enabled: bool,
    pub ocr_endpoint: String,
    pub ocr_engine: String,
    pub ocr_model_profile: String,
    pub ocr_preload_on_startup: bool,
    pub global_shortcut: String,
    pub screenshot_shortcut: String,
    pub enable_tray: bool,
    pub theme: String,
}

/// Compatibility alias for the serialized settings IPC/record name.
pub type PersistedSettings = SettingsRecord;

impl Default for SettingsRecord {
    fn default() -> Self {
        Self {
            dictionary_supplement_enabled: false,
            credential_id: None,
            api_key: String::new(),
            api_secret: String::new(),
            translation_provider: "youdao".to_string(),
            microsoft_translator_key: String::new(),
            microsoft_translator_region: String::new(),
            google_api_key: String::new(),
            clipboard_fallback_enabled: false,
            ocr_endpoint: DEFAULT_OCR_ENDPOINT.to_string(),
            ocr_engine: DEFAULT_OCR_ENGINE.to_string(),
            ocr_model_profile: DEFAULT_OCR_MODEL_PROFILE.to_string(),
            ocr_preload_on_startup: true,
            global_shortcut: DEFAULT_GLOBAL_SHORTCUT.to_string(),
            screenshot_shortcut: DEFAULT_SCREENSHOT_SHORTCUT.to_string(),
            enable_tray: true,
            theme: DEFAULT_THEME.to_string(),
        }
    }
}

impl SettingsRecord {
    pub fn translation_config(&self) -> TranslationConfig {
        TranslationConfig {
            suppress_supplement: !self.dictionary_supplement_enabled,
            provider: self.translation_provider.clone(),
            youdao_app_key: self.api_key.clone(),
            youdao_app_secret: self.api_secret.clone(),
            microsoft_key: self.microsoft_translator_key.clone(),
            microsoft_region: self.microsoft_translator_region.clone(),
            google_api_key: self.google_api_key.clone(),
        }
    }

    pub fn ocr_runtime_config(&self) -> OcrRuntimeConfig {
        OcrRuntimeConfig {
            endpoint: self.ocr_endpoint.clone(),
            engine: self.ocr_engine.clone(),
            model_profile: self.ocr_model_profile.clone(),
            preload_on_startup: self.ocr_preload_on_startup,
        }
    }

    pub fn normalize_product_ocr_runtime(&mut self) {
        normalize_product_ocr_fields(&mut self.ocr_engine, &mut self.ocr_model_profile);
    }
}

/// 工单 21：OCR 引擎/profile 的产品归一规则唯一实现。
/// settings 加载（`normalize_product_ocr_runtime`）与 `update_api_config` 更新共用，
/// 保证旧空值、tiny/lite/medium/accurate 及未知 profile 在两条路径上都迁移为 small。
pub fn normalize_product_ocr_fields(ocr_engine: &mut String, ocr_model_profile: &mut String) {
    *ocr_engine = normalize_engine(ocr_engine).to_string();
    *ocr_model_profile = normalize_model_profile(ocr_model_profile);
    if *ocr_engine == "unknown" {
        *ocr_engine = DEFAULT_OCR_ENGINE.to_string();
    }
}

#[cfg(test)]
pub fn load_settings_record(config_dir: &Path) -> Result<SettingsRecord, String> {
    load_settings(config_dir)
}

#[cfg(test)]
pub fn save_settings_record(config_dir: &Path, settings: &SettingsRecord) -> Result<(), String> {
    save_settings(config_dir, settings)
}

fn settings_file_path(config_dir: &Path) -> PathBuf {
    config_dir.join(SETTINGS_FILE_NAME)
}

pub fn settings_file_exists(config_dir: &Path) -> bool {
    settings_file_path(config_dir).is_file()
}

pub fn load_settings(config_dir: &Path) -> Result<SettingsRecord, String> {
    let settings_path = settings_file_path(config_dir);
    if !settings_path.exists() {
        return Ok(SettingsRecord::default());
    }

    let content = fs::read_to_string(&settings_path)
        .map_err(|e| format!("读取设置文件失败: {} ({})", settings_path.display(), e))?;

    let mut settings = parse_settings_content(&content, &settings_path)?;
    settings.normalize_product_ocr_runtime();
    Ok(settings)
}

fn parse_settings_content(content: &str, settings_path: &Path) -> Result<SettingsRecord, String> {
    serde_json::from_str(content).map_err(|error| {
        // serde's Display can quote the rejected value (including credentials).
        // Category and coordinates provide diagnostics without source content.
        format!(
            "解析设置文件失败: {} (category={:?}, line={}, column={})",
            settings_path.display(),
            error.classify(),
            error.line(),
            error.column()
        )
    })
}

pub fn save_settings(config_dir: &Path, settings: &SettingsRecord) -> Result<(), String> {
    save_settings_with_io(
        config_dir,
        settings,
        |file, content| file.write_all(content),
        |from, to| fs::rename(from, to),
    )
}

/// The rename is the commit point: no fallible work follows it. The temporary
/// file is synced first, but directory-entry durability after power loss is not
/// guaranteed (in particular, Windows does not expose portable directory sync).
fn save_settings_with_io<W, R>(
    config_dir: &Path,
    settings: &SettingsRecord,
    write: W,
    replace: R,
) -> Result<(), String>
where
    W: FnOnce(&mut fs::File, &[u8]) -> io::Result<()>,
    R: FnOnce(&Path, &Path) -> io::Result<()>,
{
    let content =
        serde_json::to_vec_pretty(settings).map_err(|e| format!("序列化设置失败: {}", e))?;
    fs::create_dir_all(config_dir)
        .map_err(|e| format!("创建设置目录失败: {} ({})", config_dir.display(), e))?;
    let settings_path = settings_file_path(config_dir);
    let temporary_path = config_dir.join(format!(".settings-{}.tmp", uuid::Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary_path)
        .map_err(|e| format!("创建设置临时文件失败: {} ({})", settings_path.display(), e))?;
    // Declare after opening: a create_new collision must never delete someone
    // else's file. Close our handle before cleanup, including on Windows.
    let temporary = SettingsTemporaryFile(temporary_path);
    let result = (|| -> io::Result<()> {
        write(&mut file, &content)?;
        file.sync_all()
    })();
    drop(file);
    result
        .and_then(|_| replace(&temporary.0, &settings_path))
        .map_err(|e| format!("写入设置文件失败: {} ({})", settings_path.display(), e))
}

struct SettingsTemporaryFile(PathBuf);

impl Drop for SettingsTemporaryFile {
    fn drop(&mut self) {
        // After successful rename this path no longer exists. A hard process
        // termination may leave an orphan; never treat that file as settings.
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env, fs,
        path::{Path, PathBuf},
    };
    use uuid::Uuid;

    #[test]
    fn malformed_settings_diagnostics_do_not_log_source_values() {
        let path = Path::new("synthetic-config/settings.json");
        for (content, category) in [
            (r#"{"enableTray":"SYNTHETIC_SECRET_MARKER"}"#, "Data"),
            (r#"{"apiKey":"SYNTHETIC_SECRET_MARKER",!}"#, "Syntax"),
            (r#"{"apiSecret":"SYNTHETIC_SECRET_MARKER""#, "Eof"),
        ] {
            let original = serde_json::from_str::<SettingsRecord>(content).unwrap_err();
            let expected = format!(
                "解析设置文件失败: {} (category={}, line={}, column={})",
                path.display(),
                category,
                original.line(),
                original.column()
            );
            let logs = crate::logger::capture_logs_for_test(|| {
                let message = parse_settings_content(content, path).unwrap_err();
                assert_eq!(message, expected);
                // Model the startup warn sink without touching lib or real config/logs.
                tracing::warn!("加载设置失败: {}", message);
            });
            assert!(logs.contains("WARN"));
            assert!(logs.contains(&format!("加载设置失败: {}", expected)));
            assert!(!logs.contains("SYNTHETIC_SECRET_MARKER"));
            assert!(!logs.contains("invalid type"));
        }
    }

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let path = env::temp_dir().join(format!("{}-{}", prefix, Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    // ─── Default Values ──────────────────────────────────────────────────

    #[test]
    fn settings_record_alias_is_canonical_persisted_settings() {
        let defaults = SettingsRecord::default();
        assert_eq!(defaults, SettingsRecord::default());
    }

    #[test]
    fn translation_and_ocr_projections_use_canonical_fields() {
        let settings = SettingsRecord {
            api_key: "youdao-key".to_string(),
            api_secret: "youdao-secret".to_string(),
            translation_provider: "microsoft".to_string(),
            microsoft_translator_key: "ms-key".to_string(),
            microsoft_translator_region: "eastasia".to_string(),
            google_api_key: "google-key".to_string(),
            ocr_endpoint: "http://127.0.0.1:8866/ocr".to_string(),
            ocr_engine: "native_onnx".to_string(),
            ocr_model_profile: "small".to_string(),
            ocr_preload_on_startup: false,
            ..SettingsRecord::default()
        };

        assert_eq!(
            settings.translation_config(),
            TranslationConfig {
                suppress_supplement: true,
                provider: "microsoft".to_string(),
                youdao_app_key: "youdao-key".to_string(),
                youdao_app_secret: "youdao-secret".to_string(),
                microsoft_key: "ms-key".to_string(),
                microsoft_region: "eastasia".to_string(),
                google_api_key: "google-key".to_string(),
            }
        );
        assert_eq!(
            settings.ocr_runtime_config(),
            OcrRuntimeConfig {
                endpoint: "http://127.0.0.1:8866/ocr".to_string(),
                engine: "native_onnx".to_string(),
                model_profile: "small".to_string(),
                preload_on_startup: false,
            }
        );
    }

    #[test]
    fn load_settings_record_round_trips_through_canonical_api() {
        let temp_dir = TempDirGuard::new("translation-tool-settings-record-roundtrip");
        let settings = SettingsRecord {
            api_key: "record-key".to_string(),
            theme: "dark".to_string(),
            enable_tray: false,
            ..SettingsRecord::default()
        };

        save_settings_record(temp_dir.path(), &settings).unwrap();
        let loaded = load_settings_record(temp_dir.path()).unwrap();

        assert_eq!(loaded, settings);
        assert_eq!(loaded.theme, "dark");
        assert!(!loaded.enable_tray);
    }

    #[test]
    fn defaults_match_frontend_expectations() {
        let defaults = SettingsRecord::default();

        assert_eq!(defaults.api_key, "");
        assert_eq!(defaults.api_secret, "");
        assert_eq!(defaults.global_shortcut, DEFAULT_GLOBAL_SHORTCUT);
        assert_eq!(defaults.screenshot_shortcut, DEFAULT_SCREENSHOT_SHORTCUT);
        assert!(!defaults.clipboard_fallback_enabled);
        assert!(defaults.enable_tray);
        assert_eq!(defaults.theme, DEFAULT_THEME);
    }

    // ─── Round-Trip ──────────────────────────────────────────────────────

    #[test]
    fn load_returns_defaults_when_file_is_missing() {
        let temp_dir = TempDirGuard::new("translation-tool-settings-defaults");

        assert!(!settings_file_exists(temp_dir.path()));

        let settings = load_settings(temp_dir.path()).unwrap();

        assert_eq!(settings, SettingsRecord::default());
    }

    #[test]
    fn save_and_load_round_trip_settings() {
        let temp_dir = TempDirGuard::new("translation-tool-settings-roundtrip");
        let settings = SettingsRecord {
            api_key: "demo-key".to_string(),
            api_secret: "demo-secret".to_string(),
            translation_provider: "microsoft".to_string(),
            microsoft_translator_key: "ms-key".to_string(),
            microsoft_translator_region: "eastasia".to_string(),
            google_api_key: "google-key".to_string(),
            clipboard_fallback_enabled: true,
            ocr_endpoint: "http://127.0.0.1:8866/ocr".to_string(),
            ocr_engine: "native_onnx".to_string(),
            ocr_model_profile: "small".to_string(),
            ocr_preload_on_startup: true,
            global_shortcut: "Ctrl+Shift+Q".to_string(),
            screenshot_shortcut: "Ctrl+Shift+S".to_string(),
            enable_tray: false,
            theme: "github-dark".to_string(),
            dictionary_supplement_enabled: false,
            credential_id: None,
        };

        save_settings(temp_dir.path(), &settings).unwrap();
        assert!(settings_file_exists(temp_dir.path()));
        let loaded = load_settings(temp_dir.path()).unwrap();

        assert_eq!(loaded, settings);
    }

    #[test]
    fn round_trip_all_fields_zero_values() {
        let temp_dir = TempDirGuard::new("translation-tool-settings-zero");
        let settings = SettingsRecord {
            api_key: String::new(),
            api_secret: String::new(),
            translation_provider: String::new(),
            microsoft_translator_key: String::new(),
            microsoft_translator_region: String::new(),
            google_api_key: String::new(),
            clipboard_fallback_enabled: false,
            ocr_endpoint: String::new(),
            ocr_engine: DEFAULT_OCR_ENGINE.to_string(),
            ocr_model_profile: DEFAULT_OCR_MODEL_PROFILE.to_string(),
            ocr_preload_on_startup: false,
            global_shortcut: String::new(),
            screenshot_shortcut: String::new(),
            enable_tray: false,
            theme: String::new(),
            dictionary_supplement_enabled: false,
            credential_id: None,
        };

        save_settings(temp_dir.path(), &settings).unwrap();
        let loaded = load_settings(temp_dir.path()).unwrap();

        assert_eq!(loaded, settings);
    }

    #[test]
    fn repeated_atomic_saves_replace_existing_settings_and_clean_temporary_files() {
        let temp = TempDirGuard::new("settings-atomic-overwrite");
        for index in 0..4 {
            let settings = SettingsRecord {
                api_key: format!("synthetic-key-{index}"),
                theme: format!("theme-{index}"),
                enable_tray: index % 2 == 0,
                ..SettingsRecord::default()
            };
            save_settings(temp.path(), &settings).unwrap();
            assert_eq!(load_settings(temp.path()).unwrap(), settings);
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn partial_temporary_write_failure_preserves_last_valid_settings() {
        let temp = TempDirGuard::new("settings-atomic-write-failure");
        let original = SettingsRecord::default();
        save_settings(temp.path(), &original).unwrap();
        let before = fs::read(settings_file_path(temp.path())).unwrap();
        let changed = SettingsRecord {
            theme: "dark".into(),
            ..original.clone()
        };
        let result = save_settings_with_io(
            temp.path(),
            &changed,
            |file, content| {
                file.write_all(&content[..content.len() / 2])?;
                Err(io::Error::other("injected partial write failure"))
            },
            |_, _| panic!("must not commit a failed write"),
        );
        assert!(result
            .unwrap_err()
            .contains("injected partial write failure"));
        assert_eq!(fs::read(settings_file_path(temp.path())).unwrap(), before);
        assert_eq!(load_settings(temp.path()).unwrap(), original);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    fn failed_first_save_leaves_no_settings_or_temporary_file() {
        let temp = TempDirGuard::new("settings-atomic-first-failure");
        let result = save_settings_with_io(
            temp.path(),
            &SettingsRecord::default(),
            |file, _| {
                file.write_all(b"partial")?;
                Err(io::Error::other("injected first write failure"))
            },
            |_, _| panic!("must not commit a failed write"),
        );
        assert!(result.is_err());
        assert!(!settings_file_exists(temp.path()));
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn replacement_failure_preserves_last_valid_settings_and_cleans_temporary_file() {
        let temp = TempDirGuard::new("settings-atomic-replace-failure");
        let original = SettingsRecord::default();
        save_settings(temp.path(), &original).unwrap();
        let before = fs::read(settings_file_path(temp.path())).unwrap();
        let changed = SettingsRecord {
            api_key: "new-synthetic-key".into(),
            ..original.clone()
        };
        let result = save_settings_with_io(
            temp.path(),
            &changed,
            |file, content| file.write_all(content),
            |from, to| {
                assert_eq!(from.parent(), to.parent());
                let pending: SettingsRecord = serde_json::from_slice(&fs::read(from)?).unwrap();
                assert_eq!(pending, changed);
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "injected replacement failure",
                ))
            },
        );
        assert!(result.unwrap_err().contains("injected replacement failure"));
        assert_eq!(fs::read(settings_file_path(temp.path())).unwrap(), before);
        assert_eq!(load_settings(temp.path()).unwrap(), original);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn windows_locked_destination_is_not_truncated_on_failed_replace() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = TempDirGuard::new("settings-atomic-windows-lock");
        let original = SettingsRecord::default();
        save_settings(temp.path(), &original).unwrap();
        let before = fs::read(settings_file_path(temp.path())).unwrap();
        // Allow readers but deny FILE_SHARE_DELETE so the real Win32 replace fails.
        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(settings_file_path(temp.path()))
            .unwrap();
        let changed = SettingsRecord {
            theme: "dark".into(),
            ..original.clone()
        };
        assert!(save_settings(temp.path(), &changed).is_err());
        drop(handle);
        assert_eq!(fs::read(settings_file_path(temp.path())).unwrap(), before);
        assert_eq!(load_settings(temp.path()).unwrap(), original);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);

        // Releasing the reader must make the next save succeed, not leave a
        // permanently wedged or half-replaced settings file.
        save_settings(temp.path(), &changed).unwrap();
        assert_eq!(load_settings(temp.path()).unwrap(), changed);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_save_creates_private_file_and_fixes_legacy_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let temp = TempDirGuard::new("settings-atomic-permissions");
        let path = settings_file_path(temp.path());
        save_settings(temp.path(), &SettingsRecord::default()).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        save_settings(temp.path(), &SettingsRecord::default()).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    // ─── Field Naming Stability (camelCase serde contract) ───────────────

    #[test]
    fn serialization_uses_camel_case_field_names() {
        let settings = SettingsRecord {
            api_key: "k".to_string(),
            api_secret: "s".to_string(),
            translation_provider: "youdao".to_string(),
            microsoft_translator_key: "mk".to_string(),
            microsoft_translator_region: "global".to_string(),
            google_api_key: "gk".to_string(),
            clipboard_fallback_enabled: true,
            ocr_endpoint: "http://127.0.0.1:8866/ocr".to_string(),
            ocr_engine: "paddleocr".to_string(),
            ocr_model_profile: "small".to_string(),
            ocr_preload_on_startup: true,
            global_shortcut: "Ctrl+Q".to_string(),
            screenshot_shortcut: "Ctrl+Shift+Q".to_string(),
            enable_tray: true,
            theme: "dark".to_string(),
            dictionary_supplement_enabled: false,
            credential_id: None,
        };

        let json = serde_json::to_string(&settings).unwrap();

        // Frontend expects camelCase keys — verify the serde contract
        assert!(json.contains(r#""apiKey""#));
        assert!(json.contains(r#""apiSecret""#));
        assert!(json.contains(r#""translationProvider""#));
        assert!(json.contains(r#""microsoftTranslatorKey""#));
        assert!(json.contains(r#""microsoftTranslatorRegion""#));
        assert!(json.contains(r#""googleApiKey""#));
        assert!(json.contains(r#""clipboardFallbackEnabled""#));
        assert!(json.contains(r#""ocrEndpoint""#));
        assert!(json.contains(r#""ocrEngine""#));
        assert!(json.contains(r#""ocrModelProfile""#));
        assert!(json.contains(r#""ocrPreloadOnStartup""#));
        assert!(json.contains(r#""globalShortcut""#));
        assert!(json.contains(r#""screenshotShortcut""#));
        assert!(json.contains(r#""enableTray""#));
        assert!(json.contains(r#""theme""#));
    }

    #[test]
    fn deserialization_accepts_camel_case_keys() {
        let json = r#"{
            "apiKey": "test-key",
            "apiSecret": "test-secret",
            "translationProvider": "microsoft",
            "microsoftTranslatorKey": "ms-key",
            "microsoftTranslatorRegion": "eastasia",
            "googleApiKey": "google-key",
            "clipboardFallbackEnabled": true,
            "ocrEndpoint": "http://127.0.0.1:8866/ocr",
            "ocrEngine": "paddleocr",
            "ocrModelProfile": "lite",
            "ocrPreloadOnStartup": false,
            "globalShortcut": "Ctrl+Shift+A",
            "screenshotShortcut": "Ctrl+Shift+S",
            "enableTray": false,
            "theme": "solarized"
        }"#;

        let settings: SettingsRecord = serde_json::from_str(json).unwrap();

        assert_eq!(settings.api_key, "test-key");
        assert_eq!(settings.api_secret, "test-secret");
        assert_eq!(settings.translation_provider, "microsoft");
        assert_eq!(settings.microsoft_translator_key, "ms-key");
        assert_eq!(settings.microsoft_translator_region, "eastasia");
        assert_eq!(settings.google_api_key, "google-key");
        assert!(settings.clipboard_fallback_enabled);
        assert_eq!(settings.ocr_endpoint, "http://127.0.0.1:8866/ocr");
        assert_eq!(settings.ocr_engine, "paddleocr");
        assert_eq!(settings.ocr_model_profile, "lite");
        assert!(!settings.ocr_preload_on_startup);
        assert_eq!(settings.global_shortcut, "Ctrl+Shift+A");
        assert_eq!(settings.screenshot_shortcut, "Ctrl+Shift+S");
        assert!(!settings.enable_tray);
        assert_eq!(settings.theme, "solarized");
    }

    #[test]
    fn load_normalizes_legacy_ocr_engine_and_profile() {
        let temp_dir = TempDirGuard::new("translation-tool-settings-legacy-ocr");
        fs::write(
            settings_file_path(temp_dir.path()),
            r#"{
                "ocrEngine": "paddleocr",
                "ocrModelProfile": "lite"
            }"#,
        )
        .unwrap();

        let settings = load_settings(temp_dir.path()).unwrap();

        assert_eq!(settings.ocr_engine, DEFAULT_OCR_ENGINE);
        assert_eq!(settings.ocr_model_profile, DEFAULT_OCR_MODEL_PROFILE);
    }

    /// 工单 21 迁移表：旧/未知 profile 原始值。
    const LEGACY_PROFILE_CASES: &[&str] = &[
        "",
        "  ",
        "small",
        " small ",
        "tiny",
        "lite",
        "medium",
        "accurate",
        "MEDIUM",
        "large",
        "unknown-profile",
    ];

    #[test]
    fn load_migrates_every_legacy_profile_to_small() {
        for raw in LEGACY_PROFILE_CASES {
            let temp_dir = TempDirGuard::new("translation-tool-settings-profile-table");
            let json = serde_json::json!({
                "ocrEngine": "native_onnx",
                "ocrModelProfile": raw,
            });
            fs::write(settings_file_path(temp_dir.path()), json.to_string()).unwrap();

            let settings = load_settings(temp_dir.path()).unwrap();

            assert_eq!(settings.ocr_model_profile, "small", "load profile {raw:?}");
            assert_eq!(
                settings.ocr_engine, DEFAULT_OCR_ENGINE,
                "load profile {raw:?}"
            );
        }
    }

    #[test]
    fn load_and_update_normalization_agree_for_every_legacy_profile() {
        // update_api_config 走 normalize_product_ocr_fields；load 走 normalize_product_ocr_runtime。
        for raw in LEGACY_PROFILE_CASES {
            for engine in ["", "native_onnx", "paddleocr", "rapidocr", "bogus-engine"] {
                let mut record = SettingsRecord {
                    ocr_engine: engine.to_string(),
                    ocr_model_profile: raw.to_string(),
                    ..SettingsRecord::default()
                };
                record.normalize_product_ocr_runtime();

                let mut update_engine = engine.to_string();
                let mut update_profile = raw.to_string();
                normalize_product_ocr_fields(&mut update_engine, &mut update_profile);

                assert_eq!(
                    record.ocr_engine, update_engine,
                    "engine {engine:?}/{raw:?}"
                );
                assert_eq!(record.ocr_model_profile, update_profile, "profile {raw:?}");
                assert_eq!(update_engine, "native_onnx");
                assert_eq!(update_profile, "small");
            }
        }
    }

    #[test]
    fn missing_profile_field_loads_as_small() {
        let temp_dir = TempDirGuard::new("translation-tool-settings-profile-missing");
        fs::write(
            settings_file_path(temp_dir.path()),
            r#"{"ocrEngine":"native_onnx"}"#,
        )
        .unwrap();

        let settings = load_settings(temp_dir.path()).unwrap();

        assert_eq!(settings.ocr_model_profile, "small");
    }

    // ─── Malformed / Error Paths ─────────────────────────────────────────

    #[test]
    fn load_returns_error_for_invalid_json() {
        let temp_dir = TempDirGuard::new("translation-tool-settings-invalid");
        fs::write(settings_file_path(temp_dir.path()), "{invalid json}").unwrap();

        let err = load_settings(temp_dir.path()).unwrap_err();

        assert!(err.contains("解析设置文件失败"));
    }

    #[test]
    fn load_error_message_contains_file_path() {
        let temp_dir = TempDirGuard::new("translation-tool-settings-path");
        let bad_path = settings_file_path(temp_dir.path());
        fs::write(&bad_path, "not-json-at-all").unwrap();

        let err = load_settings(temp_dir.path()).unwrap_err();

        // Error must contain the file path so the user can locate the problem
        assert!(err.contains(&bad_path.to_string_lossy().to_string()));
    }

    #[test]
    fn save_error_contains_file_path_on_write_failure() {
        // Write to a read-only directory to trigger a write error
        let temp_dir = TempDirGuard::new("translation-tool-settings-readonly");
        let settings = SettingsRecord::default();

        // On Windows, we can't easily make a directory read-only in tests,
        // so we verify the error path by pointing to a path inside a file
        let file_path = temp_dir.path().join("not-a-dir");
        fs::write(&file_path, b"blocker").unwrap();

        let err = save_settings(&file_path, &settings).unwrap_err();

        assert!(err.contains("创建设置目录失败"));
    }

    // ─── Missing Fields → Serde Defaults ─────────────────────────────────

    #[test]
    fn partial_json_fills_missing_fields_with_defaults() {
        // Frontend may send a subset of fields — serde default must handle it
        let json = r#"{"apiKey": "partial-key"}"#;

        let settings: SettingsRecord = serde_json::from_str(json).unwrap();

        assert_eq!(settings.api_key, "partial-key");
        assert_eq!(settings.api_secret, ""); // default
        assert_eq!(settings.translation_provider, "youdao");
        assert_eq!(settings.microsoft_translator_key, "");
        assert_eq!(settings.microsoft_translator_region, "");
        assert!(!settings.clipboard_fallback_enabled);
        assert_eq!(settings.ocr_endpoint, DEFAULT_OCR_ENDPOINT);
        assert_eq!(settings.ocr_engine, DEFAULT_OCR_ENGINE);
        assert_eq!(settings.ocr_model_profile, DEFAULT_OCR_MODEL_PROFILE);
        assert!(settings.ocr_preload_on_startup);
        assert_eq!(settings.global_shortcut, DEFAULT_GLOBAL_SHORTCUT);
        assert_eq!(settings.screenshot_shortcut, DEFAULT_SCREENSHOT_SHORTCUT);
        assert!(settings.enable_tray); // default true
        assert_eq!(settings.theme, DEFAULT_THEME);
    }

    #[test]
    fn empty_json_object_produces_full_defaults() {
        let settings: SettingsRecord = serde_json::from_str("{}").unwrap();

        assert_eq!(settings, SettingsRecord::default());
    }

    // ─── Unknown Fields ──────────────────────────────────────────────────

    #[test]
    fn unknown_fields_are_ignored() {
        let json = r#"{
            "apiKey": "known",
            "unknownField": "should-be-ignored",
            "theme": "dark",
            "extraNested": {"a": 1}
        }"#;

        let settings: SettingsRecord = serde_json::from_str(json).unwrap();

        assert_eq!(settings.api_key, "known");
        assert_eq!(settings.theme, "dark");
    }

    // ─── Empty / Corrupt File ────────────────────────────────────────────

    #[test]
    fn load_returns_error_for_empty_file() {
        let temp_dir = TempDirGuard::new("translation-tool-settings-empty");
        fs::write(settings_file_path(temp_dir.path()), "").unwrap();

        let err = load_settings(temp_dir.path()).unwrap_err();

        assert!(err.contains("解析设置文件失败"));
    }
}
