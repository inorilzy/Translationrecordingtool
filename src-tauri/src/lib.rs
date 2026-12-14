// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
mod app_state;
mod clipboard;
mod credentials;
mod database;
mod http_client;
pub mod local_dictionary;
mod logger;
mod native_ocr;
mod ocr;
mod ocr_contracts;

pub mod popup_window;
mod screenshot;
mod selection_fallback;
mod selection_reader;
mod settings;
mod shortcut_bindings;
mod shortcut_handler;
mod translation_domain;
mod translation_flow;
mod translation_workflow;
mod translator;

use app_state::{
    is_active_screenshot_request, load_persisted_settings, migrate_legacy_app_data,
    next_screenshot_request_id, save_persisted_settings, update_and_persist_api_config,
    update_and_persist_theme, update_and_persist_tray_behavior, PopupRuntimeState,
    ScreenshotRuntimeState,
};
use database::{
    get_translation_by_id_in_connection, load_favorites_in_connection, load_history_in_connection,
    open_translations_connection, toggle_favorite_in_connection, TranslationRecord,
};
use ocr_contracts::{OcrRuntimeConfig, OcrServiceStatus};
use parking_lot::RwLock;
use settings::{PersistedSettings, SettingsRecord, DEFAULT_OCR_MODEL_PROFILE};
use std::sync::Arc;
use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    Emitter, Manager,
};
use tracing::{error, info, warn};
use translation_workflow::{AppTranslationWorkflow, ImageOverlayTranslation, WorkflowStage};

// ─── Tauri Commands ─────────────────────────────────────────────────────────

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ScreenshotSelectionResult {
    request_id: u64,
    image_base64: String,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OcrSourceTextPayload {
    request_id: u64,
    text: String,
}

#[tauri::command]
fn update_api_config(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<Arc<RwLock<SettingsRecord>>>,
    api_key: String,
    api_secret: String,
    translation_provider: String,
    microsoft_translator_key: String,
    microsoft_translator_region: String,
    google_api_key: String,
    dictionary_supplement_enabled: bool,
    clipboard_fallback_enabled: bool,
    ocr_endpoint: String,
    mut ocr_engine: String,
    mut ocr_model_profile: String,
    ocr_preload_on_startup: bool,
) -> Result<(), String> {
    main_only(&window)?;
    if [
        &api_key,
        &api_secret,
        &google_api_key,
        &microsoft_translator_key,
    ]
    .iter()
    .any(|v| v.contains('•') && v.as_str() != credentials::UNCHANGED)
    {
        return Err("请先全选旧密钥，再输入完整的新密钥".into());
    }
    normalize_configured_ocr_runtime(&mut ocr_engine, &mut ocr_model_profile)?;

    update_and_persist_api_config(
        &app,
        state.inner(),
        api_key,
        api_secret,
        translation_provider,
        microsoft_translator_key,
        microsoft_translator_region,
        google_api_key,
        dictionary_supplement_enabled,
        clipboard_fallback_enabled,
        ocr_endpoint,
        ocr_engine,
        ocr_model_profile,
        ocr_preload_on_startup,
    )
}

fn ocr_runtime_config_from_state(settings: &Arc<RwLock<SettingsRecord>>) -> OcrRuntimeConfig {
    settings.read().ocr_runtime_config()
}

fn normalize_configured_ocr_runtime(
    ocr_engine: &mut String,
    ocr_model_profile: &mut String,
) -> Result<(), String> {
    // 工单 21：更新路径复用 settings 加载同一归一规则（native ONNX + 唯一正式 profile small）。
    settings::normalize_product_ocr_fields(ocr_engine, ocr_model_profile);
    Ok(())
}

fn apply_new_install_ocr_default(
    ocr_engine: &mut String,
    ocr_model_profile: &mut String,
    _native_profile: Option<String>,
) -> bool {
    let selected_engine = native_ocr::engine_name().to_string();
    let selected_profile = DEFAULT_OCR_MODEL_PROFILE.to_string();
    let changed = *ocr_engine != selected_engine || *ocr_model_profile != selected_profile;
    *ocr_engine = selected_engine;
    *ocr_model_profile = selected_profile;
    changed
}

fn adapt_new_install_ocr_settings(
    app: &tauri::AppHandle,
    settings: &mut PersistedSettings,
) -> bool {
    apply_new_install_ocr_default(
        &mut settings.ocr_engine,
        &mut settings.ocr_model_profile,
        native_ocr::packaged_runtime_profile(app),
    )
}

#[tauri::command]
fn update_global_shortcut(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    new_shortcut: String,
) -> Result<String, String> {
    main_only(&window)?;
    shortcut_bindings::change(&app, shortcut_bindings::Kind::Selection, new_shortcut)
}

#[tauri::command]
fn update_screenshot_shortcut(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    new_shortcut: String,
) -> Result<String, String> {
    main_only(&window)?;
    shortcut_bindings::change(&app, shortcut_bindings::Kind::Screenshot, new_shortcut)
}

#[tauri::command]
fn dismiss_popup(
    window: tauri::WebviewWindow,
    state: tauri::State<Arc<RwLock<PopupRuntimeState>>>,
    request_id: u64,
) -> Result<(), String> {
    if window.label() != "popup" {
        return Err("仅弹窗可以关闭自身".into());
    }
    if app_state::dismiss_popup_request(state.inner(), request_id) {
        window.hide().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn update_tray_behavior(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<Arc<RwLock<SettingsRecord>>>,
    enabled: bool,
) -> Result<(), String> {
    main_only(&window)?;
    update_and_persist_tray_behavior(&app, state.inner(), enabled)
}

#[tauri::command]
fn update_theme(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<Arc<RwLock<SettingsRecord>>>,
    theme: String,
) -> Result<(), String> {
    main_only(&window)?;
    update_and_persist_theme(&app, state.inner(), theme)
}

fn main_only(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("仅限主窗口访问设置".into());
    }
    Ok(())
}

#[tauri::command]
fn get_theme(state: tauri::State<Arc<RwLock<SettingsRecord>>>) -> serde_json::Value {
    serde_json::json!({ "theme": state.read().theme })
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsView {
    #[serde(flatten)]
    masked: PersistedSettings,
    shortcut_warning: &'static str,
    settings_warning: &'static str,
}

#[tauri::command]
fn get_settings(
    window: tauri::WebviewWindow,
    state: tauri::State<Arc<RwLock<SettingsRecord>>>,
    bindings: tauri::State<parking_lot::Mutex<shortcut_bindings::Bindings>>,
) -> Result<SettingsView, String> {
    main_only(&window)?;
    let shortcut_warning = bindings
        .try_lock()
        .map(|bindings| bindings.warning())
        .unwrap_or("正在更新快捷键");
    let settings_warning = if window.try_state::<app_state::SettingsBlocked>().is_some() {
        "设置或系统凭据库读取失败，已阻止覆盖。请检查文件和系统凭据库后重启。"
    } else {
        ""
    };
    Ok(SettingsView {
        masked: credentials::masked(state.read().clone()),
        shortcut_warning,
        settings_warning,
    })
}

#[tauri::command]
async fn translate_from_clipboard(
    app: tauri::AppHandle,
    workflow: tauri::State<'_, AppTranslationWorkflow>,
) -> Result<TranslationRecord, String> {
    let text = clipboard::read_clipboard(&app)?;
    if text.trim().is_empty() {
        return Err("剪贴板为空".to_string());
    }

    workflow
        .for_main()
        .translate_text(text.trim(), &mut |_| {}, &|| false)
        .await
}

#[tauri::command]
async fn translate_text(
    workflow: tauri::State<'_, AppTranslationWorkflow>,
    text: String,
) -> Result<TranslationRecord, String> {
    workflow
        .for_main()
        .translate_text(&text, &mut |_| {}, &|| false)
        .await
}

#[tauri::command]
async fn translate_image(
    app: tauri::AppHandle,
    workflow: tauri::State<'_, AppTranslationWorkflow>,
    screenshot_state: tauri::State<'_, Arc<RwLock<ScreenshotRuntimeState>>>,
    request_id: u64,
    image_base64: String,
) -> Result<TranslationRecord, String> {
    let state = screenshot_state.inner();
    let mut report = |stage| {
        if !is_active_screenshot_request(state, request_id) {
            return;
        }

        if let WorkflowStage::InputAccepted { text } = stage {
            if let Some(main_window) = app.get_webview_window("main") {
                let payload = OcrSourceTextPayload { request_id, text };
                if let Err(error) = main_window.emit("ocr-source-text", payload) {
                    warn!("回填 OCR 文本失败: {}", error);
                }
            }
        }
    };
    let is_cancelled = || !is_active_screenshot_request(state, request_id);

    workflow
        .for_main()
        .translate_image(&image_base64, &mut report, &is_cancelled)
        .await
}

#[tauri::command]
async fn translate_image_overlay(
    app: tauri::AppHandle,
    workflow: tauri::State<'_, AppTranslationWorkflow>,
    screenshot_state: tauri::State<'_, Arc<RwLock<ScreenshotRuntimeState>>>,
    request_id: u64,
    image_base64: String,
) -> Result<ImageOverlayTranslation, String> {
    let state = screenshot_state.inner();
    let mut report = |stage| {
        if !is_active_screenshot_request(state, request_id) {
            return;
        }

        if let WorkflowStage::InputAccepted { text } = stage {
            if let Some(main_window) = app.get_webview_window("main") {
                let payload = OcrSourceTextPayload { request_id, text };
                if let Err(error) = main_window.emit("ocr-source-text", payload) {
                    warn!("回填 OCR 文本失败: {}", error);
                }
            }
        }
    };
    let is_cancelled = || !is_active_screenshot_request(state, request_id);

    workflow
        .for_main()
        .translate_image_overlay(&image_base64, &mut report, &is_cancelled)
        .await
}
#[tauri::command]
async fn check_ocr_service(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<RwLock<SettingsRecord>>>,
) -> Result<String, String> {
    let config = ocr_runtime_config_from_state(state.inner());
    ocr::ensure_running(&app, &config).await
}

#[tauri::command]
async fn get_ocr_service_status(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<RwLock<SettingsRecord>>>,
) -> Result<OcrServiceStatus, String> {
    let config = ocr_runtime_config_from_state(state.inner());
    Ok(ocr::status(&app, &config).await)
}

#[tauri::command]
async fn warmup_ocr_service(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<RwLock<SettingsRecord>>>,
) -> Result<String, String> {
    let config = ocr_runtime_config_from_state(state.inner());
    ocr::warmup(&app, &config).await
}

#[tauri::command]
async fn restart_ocr_service(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<RwLock<SettingsRecord>>>,
) -> Result<String, String> {
    let config = ocr_runtime_config_from_state(state.inner());
    ocr::restart(&app, &config).await
}

#[tauri::command]
fn get_ocr_log_path(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<RwLock<SettingsRecord>>>,
) -> Result<String, String> {
    let config = ocr_runtime_config_from_state(state.inner());
    ocr::log_path(&app, &config).map(|path| path.display().to_string())
}

#[tauri::command]
fn begin_image_translation(
    screenshot_state: tauri::State<'_, Arc<RwLock<ScreenshotRuntimeState>>>,
) -> u64 {
    next_screenshot_request_id(screenshot_state.inner())
}

#[tauri::command]
async fn select_screenshot_area(
    app: tauri::AppHandle,
    screenshot_state: tauri::State<'_, Arc<RwLock<ScreenshotRuntimeState>>>,
) -> Result<ScreenshotSelectionResult, String> {
    let (session, request_id) = screenshot::SelectionSessionGuard::start(|| {
        next_screenshot_request_id(screenshot_state.inner())
    })?;
    let image_base64 = screenshot::select_and_capture_with_area(app, session)
        .await?
        .image_base64;
    if !is_active_screenshot_request(screenshot_state.inner(), request_id) {
        return Err("翻译请求已取消".to_string());
    }

    Ok(ScreenshotSelectionResult {
        request_id,
        image_base64,
    })
}

#[tauri::command]
fn get_screenshot_selection_payload(
    window: tauri::WebviewWindow,
) -> Result<screenshot::SelectionStartPayload, String> {
    if window.label() != "screenshot-selection" {
        return Err("仅截图窗口可以读取预览".into());
    }
    screenshot::get_screenshot_selection_payload()
}

#[tauri::command]
fn open_main_translate_window(app: tauri::AppHandle) -> Result<(), String> {
    let Some(window) = app.get_webview_window("main") else {
        return Err("主窗口不存在".to_string());
    };

    window
        .emit("navigate-to-translate", ())
        .map_err(|e| e.to_string())?;

    let is_frontmost = window.is_visible().unwrap_or(false)
        && !window.is_minimized().unwrap_or(false)
        && window.is_focused().unwrap_or(false);

    if is_frontmost {
        return Ok(());
    }

    let _ = window.unminimize();
    window.show().map_err(|e| e.to_string())?;
    window.set_focus().map_err(|e| e.to_string())
}

#[tauri::command]
async fn toggle_favorite(app: tauri::AppHandle, id: i64, is_favorite: bool) -> Result<(), String> {
    let connection = open_translations_connection(&app)?;
    toggle_favorite_in_connection(&connection, id, is_favorite)
}

#[tauri::command]
async fn load_favorites(app: tauri::AppHandle) -> Result<Vec<TranslationRecord>, String> {
    let connection = open_translations_connection(&app)?;
    load_favorites_in_connection(&connection)
}

#[tauri::command]
async fn load_history(app: tauri::AppHandle) -> Result<Vec<TranslationRecord>, String> {
    let connection = open_translations_connection(&app)?;
    load_history_in_connection(&connection)
}

#[tauri::command]
async fn get_translation_by_id(
    app: tauri::AppHandle,
    id: i64,
) -> Result<TranslationRecord, String> {
    let connection = open_translations_connection(&app)?;
    get_translation_by_id_in_connection(&connection, id)
}

// ─── Application Entry ───────────────────────────────────────────────────────

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            // Ctrl+C 信号处理
            let app_handle = app.handle().clone();
            ctrlc::set_handler(move || {
                info!("收到 Ctrl+C 信号，正在退出...");
                app_handle.exit(0);
            })
            .expect("设置 Ctrl+C 处理器失败");

            // 日志初始化
            let log_dir = app.path().app_log_dir().expect("无法获取日志目录");
            match logger::init_logger(log_dir) {
                Ok(guard) => {
                    app.manage(guard);
                    info!("应用启动");
                }
                Err(e) => {
                    eprintln!("初始化日志系统失败: {}", e);
                }
            }

            // 仅首次启动按安装包选择默认 OCR 运行时；已保存的显式选择保持不变。
            let (mut persisted_settings, has_persisted_settings) =
                match load_persisted_settings(&app.handle().clone()) {
                    Ok(loaded) => loaded,
                    Err(error) => {
                        warn!("加载持久化设置失败，使用默认值: {}", error);
                        app.manage(app_state::SettingsBlocked);
                        (PersistedSettings::default(), true)
                    }
                };

            if !has_persisted_settings
                && adapt_new_install_ocr_settings(&app.handle().clone(), &mut persisted_settings)
            {
                info!(
                    "已根据当前安装包选择默认 OCR 运行时: engine={}, profile={}",
                    persisted_settings.ocr_engine, persisted_settings.ocr_model_profile
                );
                if let Err(error) =
                    save_persisted_settings(&app.handle().clone(), &persisted_settings)
                {
                    warn!("保存默认 OCR 运行时设置失败: {}", error);
                }
            }

            // 初始化状态管理：canonical settings record is the runtime authority.
            let config = Arc::new(RwLock::new(persisted_settings.clone()));
            app.manage(config.clone());
            let translation_workflow =
                translation_workflow::create_app_workflow(app.handle().clone(), config.clone());
            app.manage(translation_workflow);

            let popup_state = Arc::new(RwLock::new(PopupRuntimeState::default()));
            app.manage(popup_state.clone());

            let screenshot_state = Arc::new(RwLock::new(ScreenshotRuntimeState::default()));
            app.manage(screenshot_state);

            // 数据迁移
            if let Err(error) = migrate_legacy_app_data(&app.handle().clone()) {
                error!("迁移旧版应用数据失败: {}", error);
            }

            ocr::spawn_startup_check(
                app.handle().clone(),
                persisted_settings.ocr_runtime_config(),
            );

            // 词典初始化
            match local_dictionary::ensure_runtime_dictionary(&app.handle().clone()) {
                Ok(Some(path)) => {
                    info!("本地词典已就绪: {}", path.display());
                }
                Ok(None) => {
                    warn!("未找到内置词典资源；单词查询将明确失败，不会自动使用在线词典降级");
                }
                Err(error) => {
                    error!("初始化本地词典失败: {}", error);
                }
            }

            // 弹窗预热
            if let Err(error) =
                popup_window::ensure_popup_window(&app.handle().clone(), &popup_state)
            {
                error!("预热弹窗失败: {}", error);
            }

            // 托盘
            let show_item = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_item, &quit_item])?;

            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let tauri::tray::TrayIconEvent::Click {
                        button: tauri::tray::MouseButton::Left,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                })
                .build(app)?;

            // 主窗口关闭事件
            if let Some(window) = app.get_webview_window("main") {
                let window_clone = window.clone();
                let app_handle = app.handle().clone();
                let settings_for_close = config.clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        if settings_for_close.read().enable_tray {
                            let _ = window_clone.hide();
                            api.prevent_close();
                        } else {
                            app_handle.exit(0);
                        }
                    }
                });
            }

            shortcut_bindings::install(app.handle(), &config.read().clone());

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            translate_from_clipboard,
            translate_text,
            translate_image,
            translate_image_overlay,
            begin_image_translation,
            select_screenshot_area,
            get_screenshot_selection_payload,
            open_main_translate_window,
            check_ocr_service,
            get_ocr_service_status,
            warmup_ocr_service,
            restart_ocr_service,
            get_ocr_log_path,
            toggle_favorite,
            load_favorites,
            load_history,
            get_translation_by_id,
            get_settings,
            get_theme,
            update_api_config,
            update_global_shortcut,
            update_screenshot_shortcut,
            dismiss_popup,
            update_tray_behavior,
            update_theme,
            logger::get_log_files,
            logger::read_log_file,
            logger::get_log_dir_path
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_package_selects_native_small_default() {
        let mut engine = String::new();
        let mut profile = String::new();

        assert!(apply_new_install_ocr_default(
            &mut engine,
            &mut profile,
            Some("medium".to_string()),
        ));
        assert_eq!(engine, "native_onnx");
        assert_eq!(profile, "small");
    }

    #[test]
    fn missing_native_assets_still_defaults_to_native_small() {
        let mut settings = PersistedSettings::default();

        assert!(!apply_new_install_ocr_default(
            &mut settings.ocr_engine,
            &mut settings.ocr_model_profile,
            None,
        ));
        assert_eq!(settings.ocr_engine, "native_onnx");
        assert_eq!(settings.ocr_model_profile, "small");
    }

    #[test]
    fn any_legacy_ocr_settings_force_native_small() {
        let mut engine = "paddleocr".to_string();
        let mut profile = "medium".to_string();

        normalize_configured_ocr_runtime(&mut engine, &mut profile).unwrap();

        assert_eq!(engine, "native_onnx");
        assert_eq!(profile, "small");
    }

    #[test]
    fn explicit_tiny_profile_is_forced_to_small() {
        let mut engine = "native_onnx".to_string();
        let mut profile = "tiny".to_string();

        normalize_configured_ocr_runtime(&mut engine, &mut profile).unwrap();

        assert_eq!(engine, "native_onnx");
        assert_eq!(profile, "small");
    }

    #[test]
    fn update_path_migrates_every_legacy_profile_to_small() {
        // 工单 21：与 settings.rs 加载迁移表保持同一组输入。
        for raw in [
            "",
            "  ",
            "tiny",
            "lite",
            "medium",
            "accurate",
            "MEDIUM",
            "unknown-profile",
        ] {
            for raw_engine in ["", "native_onnx", "paddleocr", "bogus-engine"] {
                let mut engine = raw_engine.to_string();
                let mut profile = raw.to_string();

                normalize_configured_ocr_runtime(&mut engine, &mut profile).unwrap();

                assert_eq!(engine, "native_onnx", "engine {raw_engine:?}");
                assert_eq!(profile, "small", "profile {raw:?}");
            }
        }
    }
}
