#!/usr/bin/env node
'use strict'

// Run on a PC/NAS. Never replace the original or extract archive paths via 7z.
const fs = require('node:fs')
const path = require('node:path')
const { createHash } = require('node:crypto')
const { crc32 } = require('node:zlib')
const { spawn, execFileSync } = require('node:child_process')
const { once } = require('node:events')
const { parseArgs } = require('node:util')

function entries (exe, archive) {
  const listing = execFileSync(exe, ['l', '-slt', '-ba', '-sccUTF-8', '-t7z', '--', archive],
    { encoding: 'utf8', windowsHide: true, maxBuffer: 64 << 20, stdio: ['ignore', 'pipe', 'inherit'] })
  const names = new Set()
  return listing.trimEnd().split(/\r?\n\r?\n/).map(record => {
    const fields = Object.create(null)
    for (const line of record.split(/\r?\n/)) {
      const i = line.indexOf(' = ')
      if (i < 1 || Object.hasOwn(fields, line.slice(0, i))) throw Error('Ambiguous 7z listing')
      fields[line.slice(0, i)] = line.slice(i + 3)
    }
    const name = fields.Path || ''
    const id = name.normalize().toLowerCase()
    const size = Number(fields.Size)
    const directory = /^D/.test(fields.Attributes || '') || fields.Folder === '+'
    // Keep explicit directories but never extract links or special files.
    if (!name || names.has(id) || /[<>:"|?*\x00-\x1f]/.test(name) ||
        name.split(/[\\/]/).some(s => !s || /[ .]$/.test(s) || /^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(s)) ||
        (process.platform !== 'win32' && name.includes('\\')) ||
        !Number.isSafeInteger(size) || size < 0 || fields.Encrypted !== '-' ||
        (directory && size !== 0) || /^L|\s[lbdps]/.test(fields.Attributes || '') || fields['Symbolic Link'] || fields['Hard Link']) {
      throw Error('Unsupported or duplicate entry ' + name)
    }
    names.add(id)
    return { name, directory, size, crc: fields.CRC, block: fields.Block, method: fields.Method || '' }
  })
}

function candidate (files) {
  const blocks = new Map()
  for (const file of files) {
    if (/PPMD/i.test(file.method)) return true
    const match = /LZMA2?:(\d+)([kmgb]?)/i.exec(file.method)
    if (match) {
      const n = Number(match[1])
      const unit = match[2].toLowerCase()
      const bytes = unit ? n * 1024 ** 'bkmg'.indexOf(unit) : 2 ** n
      if (bytes > 16 * 1024 ** 2) return true
    }
    if (!file.block) continue
    const prior = blocks.get(file.block)
    const total = (prior || 0) + file.size
    if (prior !== undefined && total > 64 * 1024 ** 2) return true
    blocks.set(file.block, total)
  }
  return false
}

// Split the stdout stream by verified member lengths. Never trust extraction
// paths or links embedded in an archive. Compare both CRC and per-file SHA.
async function scan (exe, archive, files, dest) {
  const child = spawn(exe, ['x', '-so', '-t7z', '-bsp0', '--', archive],
    { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true })
  const done = once(child, 'close')
  const hashes = new Map()
  let index = 0
  let fd
  let hash
  let left = 0
  let crc = 0
  function next () {
    while (index < files.length) {
      const file = files[index]
      if (!hash) {
        left = file.size
        hash = createHash('sha256')
        crc = 0
        if (dest && file.directory) fs.mkdirSync(path.join(dest, file.name), { recursive: true })
        if (dest && !file.directory) {
          const output = path.join(dest, file.name)
          fs.mkdirSync(path.dirname(output), { recursive: true })
          fd = fs.openSync(output, 'wx', 0o600)
        }
      }
      if (left) return
      if (fd !== undefined) { fs.closeSync(fd); fd = undefined }
      if (file.crc && parseInt(file.crc, 16) !== crc) throw Error('CRC mismatch ' + file.name)
      hashes.set(file.name, hash.digest('hex'))
      hash = undefined
      index++
      if (index % 500 === 0) console.log(index + ' / ' + files.length)
    }
  }
  try {
    next()
    for await (let chunk of child.stdout) {
      while (chunk.length) {
        if (!left) throw Error('Unexpected extra bytes')
        const part = chunk.subarray(0, left)
        if (fd !== undefined) fs.writeFileSync(fd, part)
        hash.update(part)
        crc = crc32(part, crc)
        left -= part.length
        chunk = chunk.subarray(part.length)
        if (!left) next()
      }
    }
    const [exit] = await done
    if (exit !== 0 || index !== files.length) throw Error('Incomplete 7z stream')
    return hashes
  } finally {
    if (fd !== undefined) fs.closeSync(fd)
    if (child.exitCode === null) child.kill()
    await done.catch(() => {})
  }
}

function publish (packed, output) {
  try {
    // On filesystems with hard links the entire archive appears atomically.
    fs.linkSync(packed, output)
  } catch (error) {
    if (!['EPERM', 'EACCES', 'ENOTSUP', 'EOPNOTSUPP', 'ENOSYS', 'EXDEV', 'EMLINK', 'EINVAL'].includes(error.code)) throw error
    // A rename after existsSync could overwrite a concurrent writer. An
    // exclusive copy also works on FAT and shares that disallow hard links.
    const source = fs.openSync(packed, 'r')
    try {
      const fd = fs.openSync(output, 'wx', 0o600)
      const created = fs.fstatSync(fd, { bigint: true })
      try {
        try {
          const buffer = Buffer.allocUnsafe(1024 * 1024)
          let count
          while ((count = fs.readSync(source, buffer)) > 0) fs.writeFileSync(fd, buffer.subarray(0, count))
          fs.fsyncSync(fd)
        } finally {
          fs.closeSync(fd)
        }
      } catch (failure) {
        const current = fs.lstatSync(output, { bigint: true, throwIfNoEntry: false })
        if (current && current.dev === created.dev && current.ino === created.ino) fs.unlinkSync(output)
        throw failure
      }
    } finally {
      fs.closeSync(source)
    }
  }
}

async function repack (exe, input, outputDir) {
  const archive = path.resolve(input)
  if (path.extname(archive).toLowerCase() !== '.7z') throw Error('Expected .7z input')
  const files = entries(exe, archive)
  const total = files.reduce((sum, file) => sum + file.size, 0)
  const heavy = candidate(files)
  console.log(archive, files.length, 'files,', total, 'bytes unpacked,', heavy ? 'candidate' : 'skip')
  if (!heavy || !outputDir) return
  const output = path.resolve(outputDir, path.basename(archive))
  fs.mkdirSync(path.dirname(output), { recursive: true })
  if (fs.existsSync(output)) throw Error('Destination already exists ' + output)
  const disk = fs.statfsSync(path.dirname(output))
  if (!Number.isSafeInteger(total) || total * 2 + (64 << 20) > disk.bavail * disk.bsize) throw Error('Not enough staging space')
  const parent = fs.realpathSync(path.dirname(output))
  const temp = fs.mkdtempSync(path.join(parent, '.inpx-repack-'))
  try {
    const dir = path.join(temp, 'files')
    const packed = path.join(temp, 'output.7z')
    const hashes = await scan(exe, archive, files, dir)
    const list = path.join(temp, 'files.txt')
    fs.writeFileSync(list, files.map(f => f.name).join('\n') + '\n')
    execFileSync(exe, ['a', '-t7z', '-m0=LZMA2:d=4m', '-ms=off', '-mmt=2', '-scsUTF-8', '-spd', '-bsp0', packed, '@' + list],
      { cwd: dir, windowsHide: true, stdio: ['ignore', 'inherit', 'inherit'] })
    const after = entries(exe, packed)
    const expected = new Map(files.map(file => [file.name, file]))
    if (after.length !== files.length || after.some(f => expected.get(f.name)?.size !== f.size || expected.get(f.name)?.directory !== f.directory)) {
      throw Error('Entry names, types or sizes changed')
    }
    const verified = await scan(exe, packed, after)
    for (const [name, digest] of hashes) {
      if (verified.get(name) !== digest) throw Error('SHA-256 mismatch ' + name)
    }
    // Reclaim the unpacked files before a possible second archive copy.
    if (fs.realpathSync(temp) !== temp) throw Error('Unexpected temporary directory')
    fs.rmSync(dir, { recursive: true })
    publish(packed, output)
    console.log('SHA-256 verified for', hashes.size, 'files.', output, fs.statSync(output).size, 'bytes')
  } finally {
    if (path.dirname(temp) !== parent || fs.realpathSync(temp) !== temp ||
        !path.basename(temp).startsWith('.inpx-repack-')) throw Error('Unexpected temporary directory')
    fs.rmSync(temp, { recursive: true, force: true })
  }
}

async function main () {
  const { values, positionals } = parseArgs({
    options: { 'output-dir': { type: 'string' }, 'seven-zip': { type: 'string' } },
    allowPositionals: true
  })
  if (!positionals.length || !crc32) throw Error('Node 22.2+ required. Usage: node scripts/repack-7z.cjs [--seven-zip 7zz] [--output-dir DIR] input.7z ...')
  for (const file of positionals) await repack(values['seven-zip'] || '7z', file, values['output-dir'])
}

if (require.main === module) main().catch(err => { console.error(err.message); process.exitCode = 1 })
module.exports = { candidate, entries, publish, repack }
