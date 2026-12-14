#!/usr/bin/env node
// Cross-platform preparation of the bundled ONNX Runtime dynamic library.
//
// Downloads the official, SHA-256 pinned ONNX Runtime 1.20.1 archive for the
// current platform (Windows x64 DLL / macOS arm64 dylib) into src-tauri/binaries.
// macOS dylibs are ad-hoc signed. scripts/prepare_ort_runtime.ps1 stays available
// on Windows for the stricter manifest mode.
import { createHash } from 'node:crypto'
import { execFileSync } from 'node:child_process'
import { copyFile, lstat, mkdir, mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const BINARIES = join(ROOT, 'src-tauri', 'binaries')

const ORT_VERSION = '1.20.1'
const ARCHIVES = {
  'darwin-arm64': {
    url: `https://github.com/microsoft/onnxruntime/releases/download/v${ORT_VERSION}/onnxruntime-osx-arm64-${ORT_VERSION}.tgz`,
    sha256: 'b678fc3c2354c771fea4fba420edeccfba205140088334df801e7fc40e83a57a',
    archiveName: 'onnxruntime.tgz',
    libraryPath: `onnxruntime-osx-arm64-${ORT_VERSION}/lib/libonnxruntime.${ORT_VERSION}.dylib`,
    target: 'onnxruntime.dylib',
  },
  'win32-x64': {
    url: `https://github.com/microsoft/onnxruntime/releases/download/v${ORT_VERSION}/onnxruntime-win-x64-${ORT_VERSION}.zip`,
    sha256: '78d447051e48bd2e1e778bba378bec4ece11191c9e538cf7b2c4a4565e8f5581',
    archiveName: 'onnxruntime.zip',
    libraryPath: `onnxruntime-win-x64-${ORT_VERSION}/lib/onnxruntime.dll`,
    target: 'onnxruntime.dll',
  },
}

function parseArgs(argv) {
  const options = { force: false, platform: `${process.platform}-${process.arch}` }
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    if (arg === '--force' || arg === '-Force') {
      options.force = true
    } else if (arg === '--platform') {
      options.platform = argv[index + 1]
      index += 1
    } else if (arg.startsWith('--platform=')) {
      options.platform = arg.slice('--platform='.length)
    } else if (arg === '--help' || arg === '-h') {
      console.log('Usage: node scripts/prepare_ort_runtime.mjs [--platform darwin-arm64] [--force]')
      process.exit(0)
    } else {
      throw new Error(`unknown argument: ${arg}`)
    }
  }
  return options
}

async function sha256(path) {
  const digest = createHash('sha256')
  digest.update(await readFile(path))
  return digest.digest('hex')
}

async function download(url, target) {
  const response = await fetch(url, { redirect: 'follow' })
  if (!response.ok) {
    throw new Error(`download failed (${response.status} ${response.statusText}): ${url}`)
  }
  await writeFile(target, Buffer.from(await response.arrayBuffer()))
}

function extract(archive, destination) {
  // bsdtar (macOS, Windows 10+) extracts both .tgz and .zip archives.
  execFileSync('tar', ['-xf', archive, '-C', destination], { stdio: 'inherit' })
}

function signMacLibrary(path) {
  if (process.platform !== 'darwin') return
  try {
    execFileSync('codesign', ['--force', '--sign', '-', path], { stdio: 'inherit' })
  } catch (error) {
    throw new Error(`ad-hoc codesign failed for ${path}: ${error.message}`)
  }
}

export async function prepare(options, {
  binaries = BINARIES,
  cache = join(ROOT, '.cache', 'ort'),
  fetchArchive = download,
  unpack = extract,
  sign = signMacLibrary,
} = {}) {
  const source = ARCHIVES[options.platform]
  if (!source) {
    throw new Error(
      `no pinned ONNX Runtime ${ORT_VERSION} archive for ${options.platform}; ` +
        `supported: ${Object.keys(ARCHIVES).join(', ')}`,
    )
  }

  // Cache the pinned *archive*, not a mutable or differently signed library.
  // Verify a private copy, then extract, sign and publish with one local rename.
  await mkdir(binaries, { recursive: true })
  await mkdir(cache, { recursive: true })
  const target = join(binaries, source.target)
  const cached = join(cache, `${options.platform}-${ORT_VERSION}-${source.archiveName}`)
  const work = await mkdtemp(join(binaries, '.ort-staging-'))
  try {
    const archive = join(work, source.archiveName)
    let verified = false
    if (!options.force) {
      try {
        if ((await lstat(cached)).isFile()) {
          await copyFile(cached, archive)
          verified = (await sha256(archive)) === source.sha256
        }
      } catch (error) {
        if (error.code !== 'ENOENT') throw error
      }
    }
    if (!verified) {
      console.log(`[download] ${source.url}`)
      await fetchArchive(source.url, archive)
      const actual = await sha256(archive)
      if (actual !== source.sha256) {
        throw new Error(`SHA-256 mismatch: expected ${source.sha256}, got ${actual}`)
      }
      const staging = await mkdtemp(join(cache, 'staging-'))
      try {
        await copyFile(archive, join(staging, source.archiveName))
        await rename(join(staging, source.archiveName), cached)
      } finally {
        await rm(staging, { recursive: true, force: true })
      }
    }

    unpack(archive, work)
    const extracted = join(work, ...source.libraryPath.split('/'))
    const file = await lstat(extracted)
    if (!file.isFile() || !file.size) throw new Error('Invalid ONNX Runtime library')
    if (options.platform === 'darwin-arm64') sign(extracted)
    await rename(extracted, target)
    console.log(`[ok] ${target}`)
  } finally {
    await rm(work, { recursive: true, force: true })
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    await prepare(parseArgs(process.argv.slice(2)))
  } catch (error) {
    console.error(`[ort-runtime] ${error.message}`)
    process.exit(1)
  }
}
