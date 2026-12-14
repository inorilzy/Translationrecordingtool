//! Keep desired settings separate from the shortcuts actually owned by this
//! process. An occupied shortcut must neither abort startup nor replace a
//! preference with an unrelated default.
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};
use tauri::Manager;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};

use crate::{app_state::PopupRuntimeState, settings::SettingsRecord, shortcut_handler};

#[derive(Clone, Copy)]
pub enum Kind {
    Selection,
    Screenshot,
}

#[derive(Default)]
pub struct Bindings {
    selection: Option<Shortcut>,
    screenshot: Option<Shortcut>,
}

impl Bindings {
    pub fn warning(&self) -> &'static str {
        match (self.selection.is_some(), self.screenshot.is_some()) {
            (true, true) => "",
            (true, false) => "截图快捷键不可用，请在设置中重新录入。",
            (false, true) => "划词快捷键不可用，请在设置中重新录入。",
            (false, false) => "划词和截图快捷键均不可用，请在设置中重新录入。",
        }
    }

    fn startup(
        settings: &SettingsRecord,
        register: impl Fn(Kind, &str) -> Result<(), String>,
    ) -> Self {
        let attempt = |kind, text: &str| {
            let key = text.parse::<Shortcut>().ok()?;
            if let Err(error) = register(kind, text) {
                tracing::warn!("快捷键不可用，保留用户设置: {}", error);
                return None;
            }
            Some(key)
        };
        let selection = attempt(Kind::Selection, &settings.global_shortcut);
        let screenshot =
            if selection.is_some() && selection == settings.screenshot_shortcut.parse().ok() {
                None
            } else {
                attempt(Kind::Screenshot, &settings.screenshot_shortcut)
            };
        Self {
            selection,
            screenshot,
        }
    }
}

fn register(app: &tauri::AppHandle, kind: Kind, text: &str) -> Result<(), String> {
    let popup = app
        .state::<Arc<RwLock<PopupRuntimeState>>>()
        .inner()
        .clone();
    match kind {
        Kind::Selection => shortcut_handler::register_shortcut_handler(app, text, popup),
        Kind::Screenshot => {
            shortcut_handler::register_screenshot_shortcut_handler(app, text, popup)
        }
    }
}

pub fn install(app: &tauri::AppHandle, settings: &SettingsRecord) {
    app.manage(Mutex::new(Bindings::startup(settings, |kind, text| {
        register(app, kind, text)
    })));
}

pub fn change(app: &tauri::AppHandle, kind: Kind, text: String) -> Result<String, String> {
    let bindings = app.state::<Mutex<Bindings>>();
    let mut active = bindings.try_lock().ok_or("正在更新快捷键，请稍后重试")?;
    let state = app.state::<Arc<RwLock<SettingsRecord>>>();
    let config = state.read().clone();
    let mut global = config.global_shortcut;
    let mut screenshot = config.screenshot_shortcut;
    let (slot, previous, other) = match kind {
        Kind::Selection => (&mut active.selection, &mut global, &screenshot),
        Kind::Screenshot => (&mut active.screenshot, &mut screenshot, &global),
    };
    let key = text.parse::<Shortcut>().map_err(|_| "无效的快捷键格式")?;
    if other.parse::<Shortcut>().ok() == Some(key) {
        return Err("两个快捷键不能相同".into());
    }
    let old = std::mem::replace(previous, text.clone());
    replace(
        slot,
        key,
        &text,
        &old,
        |value| register(app, kind, value),
        |key| {
            app.global_shortcut()
                .unregister(key)
                .map_err(|e| e.to_string())
        },
        || {
            crate::app_state::update_and_persist_global_shortcuts(
                app,
                state.inner(),
                global,
                screenshot,
            )
        },
    )?;
    Ok(active.warning().into())
}

fn replace(
    slot: &mut Option<Shortcut>,
    key: Shortcut,
    text: &str,
    old: &str,
    register: impl Fn(&str) -> Result<(), String>,
    unregister: impl Fn(Shortcut) -> Result<(), String>,
    persist: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if *slot == Some(key) {
        return persist();
    }
    register(text)?;
    if let Some(previous) = *slot {
        if let Err(error) = unregister(previous) {
            unregister(key).map_err(|_| "旧快捷键注销和新快捷键回滚均失败，请重启")?;
            return Err(format!("注销旧快捷键失败: {error}"));
        }
    }
    if let Err(error) = persist() {
        let removed = unregister(key);
        if slot.is_some() && register(old).is_err() {
            *slot = None;
            return Err(format!("保存和恢复旧快捷键失败，请重启: {error}"));
        }
        removed.map_err(|_| "保存和撤销新快捷键均失败，请重启")?;
        return Err(error);
    }
    *slot = Some(key);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn occupied_default_does_not_retry_or_block_the_other_shortcut() {
        let settings = SettingsRecord::default();
        let calls = RefCell::new(vec![]);
        let bindings = Bindings::startup(&settings, |kind, text| {
            calls.borrow_mut().push(text.to_owned());
            match kind {
                Kind::Selection => Err("occupied".into()),
                _ => Ok(()),
            }
        });
        assert_eq!(
            *calls.borrow(),
            [settings.global_shortcut, settings.screenshot_shortcut]
        );
        assert!(bindings.selection.is_none() && bindings.screenshot.is_some());
        assert!(bindings.warning().contains("划词"));
    }

    #[test]
    fn rollback_preserves_the_owned_binding_and_disabled_keys_can_be_retried() {
        let old = "Ctrl+Q".parse::<Shortcut>().unwrap();
        let new = "Ctrl+F7".parse::<Shortcut>().unwrap();
        let keys = RefCell::new(vec![old]);
        let register = |s: &str| {
            keys.borrow_mut().push(s.parse::<Shortcut>().unwrap());
            Ok(())
        };
        let unregister = |x| {
            keys.borrow_mut().retain(|k| *k != x);
            Ok(())
        };
        let mut slot = Some(old);
        assert!(replace(
            &mut slot,
            new,
            "Ctrl+F7",
            "Ctrl+Q",
            register,
            unregister,
            || Err("disk".into())
        )
        .is_err());
        assert_eq!(*keys.borrow(), [old]);
        assert_eq!(slot, Some(old));
        replace(
            &mut slot,
            new,
            "Ctrl+F7",
            "Ctrl+Q",
            register,
            unregister,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(*keys.borrow(), [new]);
        let mut inactive = None;
        replace(
            &mut inactive,
            old,
            "Ctrl+Q",
            "Ctrl+Q",
            register,
            unregister,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(*keys.borrow(), [new, old]);
    }
}
