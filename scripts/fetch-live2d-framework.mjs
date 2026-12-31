#!/usr/bin/env node

import { createHash } from 'node:crypto'
import { lstatSync, readdirSync, readFileSync, realpathSync, rmSync } from 'node:fs'
import { mkdir, writeFile } from 'node:fs/promises'
import { resolve, dirname, join, relative, sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { inflateRawSync } from 'node:zlib'

export const LIVE2D_FRAMEWORK_TAG = '5-r.5'
export const LIVE2D_FRAMEWORK_ZIP_URL = `https://github.com/Live2D/CubismWebFramework/archive/refs/tags/${LIVE2D_FRAMEWORK_TAG}.zip`
export const LIVE2D_FRAMEWORK_ZIP_SHA256 =
  '90de67c1dfe764d20feb532653c194c066e28de590aa6a4204247a2d562b2bfb'
export const LIVE2D_FRAMEWORK_SOURCE_MARKER = '.fc-framework-source.json'
// Written next to the extracted tree so later steps can prove which release it is.
export const live2dFrameworkSourceMarker = (treeSha256) => ({
  tag: LIVE2D_FRAMEWORK_TAG,
  archiveSha256: LIVE2D_FRAMEWORK_ZIP_SHA256,
  treeSha256
})

// Deterministic hash of every file under the vendor directory except the
// marker itself: sorted '/'-separated relative paths, each followed by its bytes.
export const hashLive2dFrameworkTree = (directory) => {
  const files = []
  const walk = (current) => {
    for (const entry of readdirSync(current, { withFileTypes: true })) {
      const full = join(current, entry.name)
      if (entry.isDirectory()) walk(full)
      else files.push(full)
    }
  }
  walk(directory)
  const hash = createHash('sha256')
  const entries = files
    .map((file) => ({ file, path: relative(directory, file).split(sep).join('/') }))
    .filter(({ path }) => path !== LIVE2D_FRAMEWORK_SOURCE_MARKER)
    .sort((left, right) => (left.path < right.path ? -1 : left.path > right.path ? 1 : 0))
  for (const { file, path } of entries) {
    // Per-file digests keep records unambiguous: file bodies may contain NUL.
    const digest = createHash('sha256').update(readFileSync(file)).digest('hex')
    hash.update(`${path}\0${digest}\n`)
  }
  return hash.digest('hex')
}
const url = LIVE2D_FRAMEWORK_ZIP_URL
const expectedSha256 = LIVE2D_FRAMEWORK_ZIP_SHA256

export function verifyFrameworkZip(bytes) {
  const actual = createHash('sha256').update(bytes).digest('hex')
  if (actual !== expectedSha256) {
    throw new Error(`Framework ZIP SHA-256 mismatch: ${actual}`)
  }
}

export function prepareFrameworkFile(path, data) {
  if (!/\.tsx?$/iu.test(path)) return data
  const directive = Buffer.from('// @ts-nocheck\n')
  return data.subarray(0, directive.length).equals(directive)
    ? data
    : Buffer.concat([directive, data])
}

function zipEntries(bytes) {
  const endMin = Math.max(0, bytes.length - 65_557)
  let end = -1
  for (let offset = bytes.length - 22; offset >= endMin; offset--) {
    if (bytes.readUInt32LE(offset) === 0x06054b50) {
      end = offset
      break
    }
  }
  if (end < 0) throw new Error('Framework ZIP central directory is missing')
  const count = bytes.readUInt16LE(end + 10)
  let cursor = bytes.readUInt32LE(end + 16)
  const entries = []
  for (let i = 0; i < count; i++) {
    if (bytes.readUInt32LE(cursor) !== 0x02014b50) throw new Error('Invalid ZIP directory entry')
    const method = bytes.readUInt16LE(cursor + 10)
    const compressedSize = bytes.readUInt32LE(cursor + 20)
    const uncompressedSize = bytes.readUInt32LE(cursor + 24)
    const nameLength = bytes.readUInt16LE(cursor + 28)
    const extraLength = bytes.readUInt16LE(cursor + 30)
    const commentLength = bytes.readUInt16LE(cursor + 32)
    const localOffset = bytes.readUInt32LE(cursor + 42)
    const name = bytes.subarray(cursor + 46, cursor + 46 + nameLength).toString('utf8')
    cursor += 46 + nameLength + extraLength + commentLength
    if (name.endsWith('/')) continue
    const path = name.split('/').slice(1).join('/')
    if (!path || path.startsWith('/') || path.split('/').some((part) => part === '..' || part === '.')) {
      throw new Error(`Unsafe Framework ZIP path: ${name}`)
    }
    if (bytes.readUInt32LE(localOffset) !== 0x04034b50) throw new Error('Invalid ZIP file entry')
    const dataOffset = localOffset + 30 + bytes.readUInt16LE(localOffset + 26) + bytes.readUInt16LE(localOffset + 28)
    const compressed = bytes.subarray(dataOffset, dataOffset + compressedSize)
    const data = method === 0 ? compressed : method === 8 ? inflateRawSync(compressed) : undefined
    if (!data || data.length !== uncompressedSize) throw new Error(`Invalid Framework ZIP data: ${name}`)
    entries.push({ path, data })
  }
  return entries
}

export const sameVendorPath = (left, right, platform = process.platform) =>
  platform === 'win32' ? left.toLowerCase() === right.toLowerCase() : left === right

// The only place the vendor tree may be deleted or written: exactly
// <real repo root>/vendor/live2d-framework. Returns that path.
// Nothing is removed unless the target is a real directory resolving to it.
export const clearFrameworkDestination = (repoRoot, platform = process.platform) => {
  const expected = join(realpathSync.native(repoRoot), 'vendor', 'live2d-framework')
  const refuse = (reason) => {
    throw new Error(`Refusing to touch the Framework vendor tree: ${reason} (target ${expected})`)
  }
  const target = join(repoRoot, 'vendor', 'live2d-framework')
  const targetStat = lstatSync(target, { throwIfNoEntry: false })
  if (!targetStat) {
    // Nothing to delete, but whatever gets created later must land under the
    // real root: the nearest existing ancestor has to sit where it lexically should.
    const realRoot = realpathSync.native(repoRoot)
    let ancestor = dirname(target)
    while (!lstatSync(ancestor, { throwIfNoEntry: false }) && ancestor !== repoRoot) {
      ancestor = dirname(ancestor)
    }
    const lexical = join(realRoot, relative(repoRoot, ancestor))
    const actual = realpathSync.native(ancestor)
    if (!sameVendorPath(actual, lexical, platform)) {
      refuse(`${ancestor} resolves to ${actual}, not ${lexical}`)
    }
    return expected
  }
  if (targetStat.isSymbolicLink()) refuse(`${target} is a symbolic link`)
  const actual = realpathSync.native(target)
  if (!sameVendorPath(actual, expected, platform)) refuse(`${target} resolves to ${actual}`)
  rmSync(target, { recursive: true })
  return expected
}

const repositoryRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..')

export async function fetchLive2dFramework() {
  const response = await fetch(url)
  if (!response.ok) throw new Error(`Framework download failed: HTTP ${response.status}`)
  const bytes = Buffer.from(await response.arrayBuffer())
  verifyFrameworkZip(bytes)
  const destination = clearFrameworkDestination(repositoryRoot)
  for (const entry of zipEntries(bytes)) {
    const target = resolve(destination, entry.path)
    if (!target.startsWith(`${destination}${sep}`)) throw new Error(`Unsafe Framework ZIP path: ${entry.path}`)
    await mkdir(dirname(target), { recursive: true })
    await writeFile(target, prepareFrameworkFile(entry.path, entry.data))
  }
  await writeFile(
    resolve(destination, LIVE2D_FRAMEWORK_SOURCE_MARKER),
    `${JSON.stringify(live2dFrameworkSourceMarker(hashLive2dFrameworkTree(destination)), null, 2)}\n`
  )
  console.log(`Framework installed at ${destination}`)
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await fetchLive2dFramework()
}
