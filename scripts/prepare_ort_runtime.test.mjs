import assert from 'node:assert/strict'
import { mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { prepare } from './prepare_ort_runtime.mjs'
import { parse } from 'yaml'

test('release requires a tag push, never a branch or tag dispatch', async () => {
  const workflow = parse(await readFile(new URL('../.github/workflows/release.yml', import.meta.url), 'utf8'))
  assert.equal(workflow.permissions.contents, 'read')
  assert.equal(workflow.jobs.build.permissions, undefined)
  assert.equal(workflow.jobs.release.permissions.contents, 'write')
  assert.equal(workflow.jobs.release.if, "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')")
  assert.equal(workflow.jobs.build.strategy.matrix.include.find(job => job.name === 'macos-aarch64').os, 'macos-15')
})

for (const [platform, name, suffix] of [
  ['win32-x64', 'onnxruntime.dll', 'zip'],
  ['darwin-arm64', 'onnxruntime.dylib', 'tgz'],
]) {
  test(platform + ': zero byte library and corrupt cache cannot bypass digest pinning', async t => {
    const root = await mkdtemp(join(tmpdir(), 'ort-test-'))
    t.after(() => rm(root, { recursive: true, force: true }))
    const target = join(root, name)
    const invalid = join(root, platform + '-1.20.1-onnxruntime.' + suffix)
    await writeFile(invalid, 'bad archive')
    for (const previous of ['', 'old version']) {
      await writeFile(target, previous)
      await assert.rejects(prepare({ platform }, {
        binaries: root, cache: root, fetchArchive: (_, path) => writeFile(path, 'bad response'),
        unpack: () => assert.fail('invalid archive extracted'),
      }), /SHA-256 mismatch/)
      assert.equal(await readFile(target, 'utf8'), previous)
      assert.equal((await readdir(root)).length, 2)
    }
  })
}
