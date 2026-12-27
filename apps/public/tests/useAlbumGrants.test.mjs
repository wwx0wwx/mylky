import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { readFile } from 'node:fs/promises'
import { createRequire } from 'node:module'
import test from 'node:test'

const require = createRequire(import.meta.url)
const ts = require('typescript')
const source = await readFile(
  new URL('../composables/useAlbumGrants.ts', import.meta.url),
  'utf8',
)
const { outputText } = ts.transpileModule(source, {
  compilerOptions: {
    module: ts.ModuleKind.ESNext,
    target: ts.ScriptTarget.ES2022,
  },
})
const moduleUrl = 'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
const { useAlbumGrants } = await import(moduleUrl)

function expiresAt(milliseconds) {
  return new Date(milliseconds).toISOString()
}

function withFakeNow(values, callback) {
  const originalNow = Date.now
  let call = 0
  Date.now = () => values[Math.min(call++, values.length - 1)]
  try {
    return callback()
  } finally {
    Date.now = originalNow
  }
}

test('rememberAlbum does not return a grant expired during scheduling', () => {
  const grants = useAlbumGrants()
  const albumId = 'album-schedule-expiry'
  const events = []
  const stop = grants.onInvalidated((event) => events.push(event))
  let remembered
  let stored

  try {
    withFakeNow([0, 1000], () => {
      remembered = grants.rememberAlbum(albumId, {
        token: 'album-token',
        expiresAt: expiresAt(1000),
      })
      stored = grants.getAlbumGrant(albumId)
    })
  } finally {
    stop()
    grants.clearAlbum(albumId)
  }

  assert.equal(remembered, null)
  assert.equal(stored, null)
  assert.deepEqual(events, [{
    kind: 'album',
    id: albumId,
    albumId,
    token: 'album-token',
    reason: 'expired',
  }])
})

test('rememberPhoto does not return a grant expired during scheduling', () => {
  const grants = useAlbumGrants()
  const photoId = 'photo-schedule-expiry'
  const albumId = 'photo-schedule-album'
  const events = []
  const stop = grants.onInvalidated((event) => events.push(event))
  let remembered
  let stored

  try {
    withFakeNow([0, 1000], () => {
      remembered = grants.rememberPhoto(photoId, albumId, {
        token: 'photo-token',
        expiresAt: expiresAt(1000),
      })
      stored = grants.getPhotoGrant(photoId)
    })
  } finally {
    stop()
    grants.clearPhoto(photoId)
    grants.clearAlbum(albumId)
  }

  assert.equal(remembered, null)
  assert.equal(stored, null)
  assert.deepEqual(events, [{
    kind: 'photo',
    id: photoId,
    albumId,
    token: 'photo-token',
    reason: 'expired',
  }])
})
