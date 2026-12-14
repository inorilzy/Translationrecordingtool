// @vitest-environment jsdom
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, expect, it, vi } from 'vitest'
import ScreenshotSelection from './ScreenshotSelection.vue'

const mocks = vi.hoisted(() => ({
  emit: vi.fn(),
  events: new Map<string, () => void>(),
  invoke: vi.fn(),
}))
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }))
vi.mock('@tauri-apps/api/event', () => ({
  emit: mocks.emit,
  async listen(name: string, callback: () => void) {
    mocks.events.set(name, callback)
    return () => mocks.events.delete(name)
  },
}))

afterEach(() => {
  vi.unstubAllGlobals()
  vi.clearAllMocks()
  mocks.events.clear()
})

it('drops all preview images on close, including a decode finishing after close', async () => {
  let finish!: () => void
  vi.stubGlobal('Image', class {
    onload!: () => void
    set src(_src: string) { finish = () => this.onload() }
  })
  const bounds = { x: -8, y: 0, width: 8, height: 8 }
  mocks.invoke.mockResolvedValue({ ...bounds, screens: [{ ...bounds, image: 'data:image/jpeg;base64,AA==' }] })
  const wrapper = mount(ScreenshotSelection)
  await flushPromises()
  finish()
  await flushPromises()
  expect(wrapper.findAll('img')).toHaveLength(1)
  mocks.events.get('screenshot-selection-clear')!()
  await flushPromises()
  expect(wrapper.findAll('img')).toHaveLength(0)
  mocks.events.get('screenshot-selection-reload')!()
  await flushPromises()
  mocks.events.get('screenshot-selection-clear')!()
  finish()
  await flushPromises()
  expect(wrapper.findAll('img')).toHaveLength(0)
  expect(mocks.emit.mock.calls.filter(([event]) => event === 'screenshot-selection-ready')).toHaveLength(1)
  wrapper.unmount()
  expect(mocks.events.size).toBe(0)
})
