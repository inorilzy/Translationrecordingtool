type ShortcutKeyEvent = Pick<KeyboardEvent, 'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey' | 'code'>

const MODIFIER_CODE = /^(Control|Alt|Shift|Meta|OS)(Left|Right)?$/
const FUNCTION_KEY = /^F([1-9]|1[0-9]|2[0-4])$/

/**
 * Build a global-hotkey compatible shortcut string from a keydown event.
 *
 * Uses `event.code` (the physical key) instead of `event.key`, because on macOS
 * Option+letter yields composed characters (e.g. Option+E -> "´") that the
 * Rust hotkey parser cannot recognize. Returns null while only modifiers are
 * held, or when the combination is not a usable shortcut.
 */
export function shortcutFromKeyEvent(event: ShortcutKeyEvent, isMac: boolean): string | null {
  const code = event.code
  if (!code || MODIFIER_CODE.test(code)) return null

  const mainKey = code.replace(/^Key([A-Z])$/, '$1').replace(/^Digit([0-9])$/, '$1')

  const keys: string[] = []
  if (event.ctrlKey) keys.push('Ctrl')
  if (event.altKey) keys.push('Alt')
  if (event.shiftKey) keys.push('Shift')
  if (event.metaKey) keys.push(isMac ? 'Command' : 'Super')

  if (keys.length === 0 && !FUNCTION_KEY.test(mainKey)) return null

  keys.push(mainKey)
  return keys.join('+')
}
