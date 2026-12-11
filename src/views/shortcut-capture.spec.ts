import { describe, expect, it } from 'vitest'
import { shortcutFromKeyEvent } from './shortcut-capture'

function ev(code: string, mods: Partial<Record<'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey', boolean>> = {}) {
  return { ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, code, ...mods }
}

describe('shortcutFromKeyEvent', () => {
  it('ignores modifier-only presses (Option+Command held)', () => {
    expect(shortcutFromKeyEvent(ev('MetaLeft', { altKey: true, metaKey: true }), true)).toBeNull()
    expect(shortcutFromKeyEvent(ev('AltRight', { altKey: true, metaKey: true }), true)).toBeNull()
  })

  it('uses the physical key, not the Option-composed character', () => {
    // On macOS, Option+Command+E reports key "´" but code "KeyE"
    expect(shortcutFromKeyEvent(ev('KeyE', { altKey: true, metaKey: true }), true)).toBe('Alt+Command+E')
  })

  it('maps digits and punctuation to parser-supported names', () => {
    expect(shortcutFromKeyEvent(ev('Digit1', { ctrlKey: true }), false)).toBe('Ctrl+1')
    expect(shortcutFromKeyEvent(ev('Backquote', { altKey: true }), true)).toBe('Alt+Backquote')
  })

  it('uses Super for the meta key off macOS', () => {
    expect(shortcutFromKeyEvent(ev('KeyT', { metaKey: true, shiftKey: true }), false)).toBe('Shift+Super+T')
  })

  it('allows bare function keys but not bare letters', () => {
    expect(shortcutFromKeyEvent(ev('F8'), true)).toBe('F8')
    expect(shortcutFromKeyEvent(ev('KeyA'), true)).toBeNull()
  })
})
