import { invoke } from '@tauri-apps/api/core'

export interface AppSettings {
  apiKey: string
  apiSecret: string
  translationProvider: string
  microsoftTranslatorKey: string
  microsoftTranslatorRegion: string
  googleApiKey: string
  dictionarySupplementEnabled: boolean
  shortcutWarning?: string
  settingsWarning?: string
  clipboardFallbackEnabled: boolean
  ocrEndpoint: string
  ocrEngine: string
  ocrModelProfile: string
  ocrPreloadOnStartup: boolean
  globalShortcut: string
  screenshotShortcut: string
  enableTray: boolean
  theme: string
}

/** Bootstrap fallback when Rust settings are unavailable. Keep aligned with SettingsRecord::default via Rust defaults tests. */
export const defaultSettings: AppSettings = {
  apiKey: '',
  apiSecret: '',
  translationProvider: 'youdao',
  microsoftTranslatorKey: '',
  microsoftTranslatorRegion: '',
  googleApiKey: '',
  dictionarySupplementEnabled: false,
  clipboardFallbackEnabled: false,
  ocrEndpoint: 'http://127.0.0.1:8866/ocr',
  ocrEngine: 'native_onnx',
  ocrModelProfile: 'small',
  ocrPreloadOnStartup: true,
  globalShortcut: 'Ctrl+Q',
  screenshotShortcut: 'Ctrl+Shift+Q',
  enableTray: true,
  theme: 'light',
}

const SUPPORTED_THEMES: Record<string, true> = {
  light: true,
  dark: true,
}

export function normalizeTheme(theme?: string | null): string {
  if (theme && SUPPORTED_THEMES[theme]) {
    return theme
  }
  return defaultSettings.theme
}

export function normalizeSettings(settings?: Partial<AppSettings> | null): AppSettings {
  const merged = {
    ...defaultSettings,
    ...settings,
  }

  return {
    ...merged,
    theme: normalizeTheme(merged.theme),
  }
}

export async function getSettingsSnapshot() {
  const settings = await invoke<Partial<AppSettings>>('get_settings')
  return normalizeSettings(settings)
}

export function isDefaultSettings(settings: AppSettings) {
  return (
    settings.apiKey === defaultSettings.apiKey
    && settings.apiSecret === defaultSettings.apiSecret
    && settings.translationProvider === defaultSettings.translationProvider
    && settings.microsoftTranslatorKey === defaultSettings.microsoftTranslatorKey
    && settings.microsoftTranslatorRegion === defaultSettings.microsoftTranslatorRegion
    && settings.googleApiKey === defaultSettings.googleApiKey
    && settings.dictionarySupplementEnabled === defaultSettings.dictionarySupplementEnabled
    && settings.clipboardFallbackEnabled === defaultSettings.clipboardFallbackEnabled
    && settings.ocrEndpoint === defaultSettings.ocrEndpoint
    && settings.ocrEngine === defaultSettings.ocrEngine
    && settings.ocrModelProfile === defaultSettings.ocrModelProfile
    && settings.ocrPreloadOnStartup === defaultSettings.ocrPreloadOnStartup
    && settings.globalShortcut === defaultSettings.globalShortcut
    && settings.screenshotShortcut === defaultSettings.screenshotShortcut
    && settings.enableTray === defaultSettings.enableTray
    && settings.theme === defaultSettings.theme
  )
}

export function applyTheme(theme: string) {
  document.documentElement.setAttribute('data-theme', normalizeTheme(theme))
}
