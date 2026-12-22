'use strict'

const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { execFileSync } = require('node:child_process')
const { candidate, entries, publish, repack } = require('./repack-7z.cjs')

test('select only PPMd, large dictionaries and heavy solid blocks', () => {
  const block = { method: 'LZMA2:22', block: '0', size: 40 << 20 }
  assert.equal(candidate([block]), false)
  assert.equal(candidate([block, { ...block, block: '1' }]), false)
  assert.equal(candidate([block, block]), true)
  for (const method of ['PPMD:o32:mem28', 'LZMA2:25', 'LZMA:32m']) {
    assert.equal(candidate([{ method }]), true)
  }
  assert.equal(candidate([{ method: 'LZMA:16m' }]), false)
})

test('publish without hard links never overwrites a concurrent output', function (t) {
  const parent = fs.realpathSync(os.tmpdir())
  const dir = fs.mkdtempSync(path.join(parent, 'repack-publish-'))
  t.after(() => {
    assert.equal(path.dirname(fs.realpathSync(dir)), parent)
    fs.rmSync(dir, { recursive: true })
  })
  const packed = path.join(dir, 'packed.7z')
  fs.writeFileSync(packed, 'verified')
  for (const code of ['EPERM', 'ENOTSUP', 'EOPNOTSUPP', 'EXDEV', 'EEXIST', 'EIO']) {
    const output = path.join(dir, code + '.7z')
    const link = t.mock.method(fs, 'linkSync', () => { throw Object.assign(Error(code), { code }) })
    if (code === 'EEXIST' || code === 'EIO') {
      assert.throws(() => publish(packed, output), { code })
      assert.equal(fs.existsSync(output), false)
    } else {
      publish(packed, output)
      assert.equal(fs.readFileSync(output, 'utf8'), 'verified')
      fs.writeFileSync(output, 'existing')
      assert.throws(() => publish(packed, output), { code: 'EEXIST' })
      assert.equal(fs.readFileSync(output, 'utf8'), 'existing')
    }
    link.mock.restore()
  }
  const partial = path.join(dir, 'partial.7z')
  t.mock.method(fs, 'linkSync', () => { throw Object.assign(Error(), { code: 'EPERM' }) })
  t.mock.method(fs, 'fsyncSync', () => { throw Object.assign(Error(), { code: 'ENOSPC' }) })
  assert.throws(() => publish(packed, partial), { code: 'ENOSPC' })
  assert.equal(fs.existsSync(partial), false)
  assert.equal(fs.readFileSync(packed, 'utf8'), 'verified')
})

const exe = process.env.INPX_TEST_7Z
test('repack, preserve names and refuse to replace either archive', { skip: !exe }, async function (t) {
  const parent = fs.realpathSync(os.tmpdir())
  const dir = fs.mkdtempSync(path.join(parent, 'repack-test-'))
  t.after(() => {
    assert.equal(path.dirname(fs.realpathSync(dir)), parent)
    fs.rmSync(dir, { recursive: true })
  })
  const archive = path.join(dir, 'sample.7z')
  const target = path.join(dir, 'output')
  const names = ['1.fb2', '2.fb2', 'Книга с пробелами.fb2', 'a.txt']
  fs.mkdirSync(path.join(dir, 'nested'))
  fs.writeFileSync(path.join(dir, 'nested', 'a.fb2'), 'chapter')
  fs.mkdirSync(path.join(dir, 'empty'))
  for (const name of names) fs.writeFileSync(path.join(dir, name), name.repeat(500))
  execFileSync(exe, ['a', '-t7z', '-m0=PPMd:mem=1m', '-ms=on', '-mqs=on', archive, 'nested', 'empty', ...names],
    { cwd: dir, windowsHide: true })
  const original = fs.readFileSync(archive)
  await repack(exe, archive)
  assert.equal(fs.existsSync(target), false)
  await repack(exe, archive, target)
  const output = path.join(target, path.basename(archive))
  assert.equal(candidate(entries(exe, output)), false)
  const bytes = fs.readFileSync(output)
  await assert.rejects(repack(exe, archive, target), /already exists/)
  assert.deepEqual(fs.readFileSync(archive), original)
  assert.deepEqual(fs.readFileSync(output), bytes)
})
