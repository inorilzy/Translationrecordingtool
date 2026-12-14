import { defineStore } from 'pinia'
import { ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import {
  mergeTranslationIntoHistory,
  updateHistoryFavoriteState,
  type TranslationRecord as Translation,
} from './translation-records'

export type { Translation }

export interface ScreenshotSelection {
  requestId: number
  imageBase64: string
}

export interface OverlayTextBlock {
  sourceText: string
  translatedText: string
  x: number
  y: number
  width: number
  height: number
}

export interface ImageOverlayTranslation {
  imageBase64: string
  imageWidth: number
  imageHeight: number
  blocks: OverlayTextBlock[]
  record: Translation
}

export type OcrSourceTextPayload = string | {
  requestId: number | null
  text: string
}

function getErrorMessage(error: unknown) {
  if (error instanceof Error) {
    return error.message
  }

  return String(error)
}

function formatStoreError(prefix: string, error: unknown) {
  return `${prefix}: ${getErrorMessage(error)}`
}

export const useTranslationStore = defineStore('translation', () => {
  const currentTranslation = ref<Translation | null>(null)
  const history = ref<Translation[]>([])
  const loading = ref(false)
  const error = ref('')
  const manualInputText = ref('')
  const imageOverlay = ref<ImageOverlayTranslation | null>(null)
  let screenshotOperationId = 0
  let activeScreenshotRequestId: number | null = null

  let manualRevision = 0
  let ocrRevision = 0
  let dirtyInput = false

  function setManualInputText(text: string) {
    ++manualRevision
    dirtyInput = text.length > 0
    clearImageOverlay()
    manualInputText.value = text
  }

  function acceptOcrSourceText(payload: OcrSourceTextPayload) {
    // The popup OCR has no main-window request ID and may not replace a draft.
    if (typeof payload === 'string' || payload.requestId === null) {
      if (!dirtyInput && !loading.value) {
        manualInputText.value = typeof payload === 'string' ? payload : payload.text
        clearImageOverlay()
      }
    } else if (payload.requestId === activeScreenshotRequestId && ocrRevision === manualRevision) {
      manualInputText.value = payload.text
      dirtyInput = false
    }
  }

  let historyLoadId = 0
  const pendingEnrichment = new Map<number, Translation>()

  function sameLookup(a: Translation, b: Translation) {
    return a.id != null && a.id === b.id && a.access_count === b.access_count
      && a.created_at === b.created_at
  }

  function acceptEnrichment(record: Translation) {
    // Events can arrive before the command response or after a later lookup.
    if (record.id == null) return
    const pending = pendingEnrichment.get(record.id)
    if (loading.value && (!pending || pending.access_count <= record.access_count)) {
      pendingEnrichment.set(record.id, record)
    }
    const merge = (item: Translation) => sameLookup(item, record)
      ? { ...record, is_favorite: item.is_favorite } : item
    if (currentTranslation.value) currentTranslation.value = merge(currentTranslation.value)
    if (imageOverlay.value) imageOverlay.value.record = merge(imageOverlay.value.record)
    if (history.value.some(item => sameLookup(item, record))) {
      ++historyLoadId
      history.value = history.value.map(merge)
    }
  }

  function publish(record: Translation) {
    const enriched = record.id != null && pendingEnrichment.get(record.id)
    const result = enriched && sameLookup(enriched, record)
      ? { ...enriched, is_favorite: record.is_favorite } : record
    ++historyLoadId
    history.value = mergeTranslationIntoHistory(history.value, result)
    currentTranslation.value = result
    return result
  }

  async function loadHistory(isCurrent: () => boolean = () => true) {
    const loadId = ++historyLoadId
    try {
      const records = await invoke<Translation[]>('load_history')
      if (loadId === historyLoadId && isCurrent()) {
        history.value = records
      }
    } catch (e) {
      if (loadId === historyLoadId && isCurrent()) {
        error.value = formatStoreError('加载历史记录失败', e)
      }
    }
  }

  async function loadFavorites(isCurrent: () => boolean = () => true) {
    try {
      const records = await invoke<Translation[]>('load_favorites')
      if (!isCurrent()) return null
      return records
    } catch (e) {
      if (isCurrent()) error.value = formatStoreError('加载收藏列表失败', e)
      return null
    }
  }

  async function getTranslationById(id: number, isCurrent: () => boolean = () => true) {
    try {
      const record = await invoke<Translation>('get_translation_by_id', { id })
      if (!isCurrent()) return null
      return record
    } catch (e) {
      if (isCurrent()) error.value = formatStoreError('查询翻译记录失败', e)
      return null
    }
  }

  async function toggleFavorite(id: number, isFavorite: boolean): Promise<boolean> {
    error.value = ''
    try {
      await invoke('toggle_favorite', {
        id,
        isFavorite,
      })

      ++historyLoadId
      history.value = updateHistoryFavoriteState(history.value, id, isFavorite ? 1 : 0)
      if (imageOverlay.value?.record.id === id) {
        imageOverlay.value.record = { ...imageOverlay.value.record, is_favorite: isFavorite ? 1 : 0 }
      }
      if (currentTranslation.value?.id === id) {
        currentTranslation.value = {
          ...currentTranslation.value,
          is_favorite: isFavorite ? 1 : 0,
        }
      }
      return true
    } catch (e) {
      error.value = formatStoreError('更新收藏状态失败', e)
      return false
    }
  }

  async function translateFromClipboard() {
    if (loading.value) {
      error.value = '已有翻译任务进行中，请稍候'
      return null
    }

    loading.value = true
    error.value = ''

    try {
      const persisted = await invoke<Translation>('translate_from_clipboard')
      clearImageOverlay()
      return publish(persisted)
    } catch (e) {
      error.value = formatStoreError('翻译失败', e)
      return null
    } finally {
      pendingEnrichment.clear()
      loading.value = false
    }
  }

  async function translateText(text: string) {
    if (loading.value) {
      error.value = '已有翻译任务进行中，请稍候'
      return null
    }

    loading.value = true
    error.value = ''

    try {
      const persisted = await invoke<Translation>('translate_text', { text })
      clearImageOverlay()
      return publish(persisted)
    } catch (e) {
      error.value = formatStoreError('翻译失败', e)
      return null
    } finally {
      pendingEnrichment.clear()
      loading.value = false
    }
  }

  async function completeImageTranslation(
    operationId: number,
    requestId: number,
    imageBase64: string,
    failurePrefix: string,
  ) {
    activeScreenshotRequestId = requestId
    try {
      const overlay = await invoke<ImageOverlayTranslation>('translate_image_overlay', {
        requestId,
        imageBase64,
      })
      if (
        operationId !== screenshotOperationId
        || activeScreenshotRequestId !== requestId
      ) {
        return null
      }

      const persisted = publish(overlay.record)
      if (ocrRevision === manualRevision) {
        manualInputText.value = persisted.source_text
        dirtyInput = false
        imageOverlay.value = { ...overlay, record: persisted }
      }
      return persisted
    } catch (e) {
      if (operationId === screenshotOperationId) {
        const message = getErrorMessage(e)
        if (message.includes('已取消截图选择') || message.includes('已有截图选择进行中')) {
          error.value = message
        } else {
          error.value = formatStoreError(failurePrefix, e)
        }
      }
      return null
    } finally {
      if (operationId === screenshotOperationId) {
        activeScreenshotRequestId = null
        pendingEnrichment.clear()
        loading.value = false
      }
    }
  }

  function clearImageOverlay() {
    imageOverlay.value = null
  }

  async function translateImage(imageBase64: string) {
    if (loading.value) {
      error.value = '已有翻译任务进行中，请稍候'
      return null
    }

    clearImageOverlay()
    ocrRevision = manualRevision
    const operationId = ++screenshotOperationId
    activeScreenshotRequestId = null
    loading.value = true
    error.value = ''

    try {
      const requestId = await invoke<number>('begin_image_translation')
      if (operationId !== screenshotOperationId) {
        return null
      }

      return await completeImageTranslation(
        operationId,
        requestId,
        imageBase64,
        '图片 OCR 翻译失败',
      )
    } catch (e) {
      if (operationId === screenshotOperationId) {
        error.value = formatStoreError('图片 OCR 翻译失败', e)
        activeScreenshotRequestId = null
        pendingEnrichment.clear()
        loading.value = false
      }
      return null
    }
  }

  async function translateScreenshot() {
    if (loading.value) {
      error.value = '已有截图选择进行中，请先按 ESC 取消当前截图'
      return null
    }

    clearImageOverlay()
    ocrRevision = manualRevision
    const operationId = ++screenshotOperationId
    activeScreenshotRequestId = null
    loading.value = true
    error.value = ''

    try {
      const selection = await invoke<ScreenshotSelection>('select_screenshot_area')
      if (operationId !== screenshotOperationId) {
        return null
      }

      return await completeImageTranslation(
        operationId,
        selection.requestId,
        selection.imageBase64,
        '截图 OCR 翻译失败',
      )
    } catch (e) {
      if (operationId === screenshotOperationId) {
        const message = getErrorMessage(e)
        if (message.includes('已取消截图选择') || message.includes('已有截图选择进行中')) {
          error.value = message
        } else {
          error.value = formatStoreError('截图 OCR 翻译失败', e)
        }
        activeScreenshotRequestId = null
        pendingEnrichment.clear()
        loading.value = false
      }
      return null
    }
  }

  return {
    currentTranslation,
    history,
    loading,
    error,
    manualInputText,
    imageOverlay,
    setManualInputText,
    clearImageOverlay,
    acceptOcrSourceText,
    acceptEnrichment,
    translateFromClipboard,
    translateText,
    translateImage,
    translateScreenshot,
    loadHistory,
    loadFavorites,
    getTranslationById,
    toggleFavorite,
  }
})
