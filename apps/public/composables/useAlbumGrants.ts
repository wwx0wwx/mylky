export type AlbumGrant = {
  token: string
  expiresAt: string
}

export type AlbumGrantResponse = {
  token: string
  expires_at?: string
  expiresAt?: string
}

export type AlbumGrantInvalidation = {
  kind: 'album' | 'photo'
  id: string
  albumId: string
  token: string
  reason: 'expired' | 'cleared'
}

type PhotoGrant = {
  albumId: string
  grant: AlbumGrant
}

type InvalidationListener = (event: AlbumGrantInvalidation) => void

type ErrorRecord = {
  data?: unknown
  message?: unknown
  status?: unknown
  statusCode?: unknown
  response?: {
    status?: unknown
    _data?: unknown
  }
}

const albumGrants = new Map<string, AlbumGrant>()
const photoGrants = new Map<string, PhotoGrant>()
const expiryTimers = new Map<string, ReturnType<typeof setTimeout>>()
const invalidationListeners = new Set<InvalidationListener>()

function normalizeGrant(value: AlbumGrantResponse | AlbumGrant): AlbumGrant | null {
  const expiresAt = value.expiresAt ?? ('expires_at' in value ? value.expires_at : undefined)
  if (!value.token || !expiresAt || !Number.isFinite(Date.parse(expiresAt))) {
    return null
  }
  return { token: value.token, expiresAt }
}

function unexpired(value: AlbumGrant | undefined): AlbumGrant | null {
  if (!value) return null
  if (Date.parse(value.expiresAt) <= Date.now()) return null
  return value
}

function messageFrom(value: unknown): string {
  if (typeof value === 'string') return value
  if (!value || typeof value !== 'object') return ''
  const message = (value as { message?: unknown }).message
  return typeof message === 'string' ? message : ''
}

export function albumGrantErrorMessage(error: unknown): string {
  if (typeof error === 'string') return error
  if (!error || typeof error !== 'object') return ''
  const candidate = error as ErrorRecord
  return messageFrom(candidate.data) || messageFrom(candidate.response?._data) || messageFrom(candidate)
}

function albumGrantErrorStatus(error: unknown): number | null {
  if (!error || typeof error !== 'object') return null
  const candidate = error as ErrorRecord
  const status = candidate.status ?? candidate.statusCode ?? candidate.response?.status
  if (typeof status === 'number') return status
  if (typeof status === 'string' && Number.isFinite(Number(status))) return Number(status)
  return null
}

export function isAlbumGrantAuthorizationError(error: unknown): boolean {
  if (albumGrantErrorStatus(error) !== 400) return false
  const message = albumGrantErrorMessage(error).toLowerCase()
  return message.includes('album password is required') || message.includes('album password is incorrect')
}

function timerKey(kind: 'album' | 'photo', id: string) {
  return kind + ':' + id
}

function clearExpiry(key: string) {
  const timer = expiryTimers.get(key)
  if (timer !== undefined) clearTimeout(timer)
  expiryTimers.delete(key)
}

function emitInvalidation(event: AlbumGrantInvalidation) {
  for (const listener of Array.from(invalidationListeners)) listener(event)
}

function invalidateAlbum(
  albumId: string,
  token?: string,
  reason: AlbumGrantInvalidation['reason'] = 'cleared',
): boolean {
  const key = timerKey('album', albumId)
  const current = albumGrants.get(albumId)
  if (!current) {
    clearExpiry(key)
    return false
  }
  if (token && current.token !== token) return false

  clearExpiry(key)
  albumGrants.delete(albumId)
  const events: AlbumGrantInvalidation[] = [{
    kind: 'album',
    id: albumId,
    albumId,
    token: current.token,
    reason,
  }]

  for (const [photoId, entry] of Array.from(photoGrants.entries())) {
    if (entry.albumId !== albumId || (token && entry.grant.token !== token)) continue
    clearExpiry(timerKey('photo', photoId))
    photoGrants.delete(photoId)
    events.push({
      kind: 'photo',
      id: photoId,
      albumId,
      token: entry.grant.token,
      reason,
    })
  }

  for (const event of events) emitInvalidation(event)
  return true
}

function invalidatePhoto(
  photoId: string,
  token?: string,
  reason: AlbumGrantInvalidation['reason'] = 'cleared',
): boolean {
  const key = timerKey('photo', photoId)
  const entry = photoGrants.get(photoId)
  if (!entry) {
    clearExpiry(key)
    return false
  }
  if (token && entry.grant.token !== token) return false

  const albumGrant = albumGrants.get(entry.albumId)
  if (albumGrant?.token === entry.grant.token) {
    return invalidateAlbum(entry.albumId, albumGrant.token, reason)
  }

  clearExpiry(key)
  photoGrants.delete(photoId)
  emitInvalidation({
    kind: 'photo',
    id: photoId,
    albumId: entry.albumId,
    token: entry.grant.token,
    reason,
  })
  return true
}

function scheduleExpiry(
  kind: 'album' | 'photo',
  id: string,
  grant: AlbumGrant,
  invalidate: (token: string) => void,
) {
  const key = timerKey(kind, id)
  clearExpiry(key)
  if (import.meta.server) return

  const delay = Date.parse(grant.expiresAt) - Date.now()
  if (delay <= 0) {
    invalidate(grant.token)
    return
  }

  const timer = setTimeout(() => {
    expiryTimers.delete(key)
    if (Date.parse(grant.expiresAt) > Date.now()) {
      scheduleExpiry(kind, id, grant, invalidate)
      return
    }
    invalidate(grant.token)
  }, Math.min(delay, 2_147_483_647))
  expiryTimers.set(key, timer)
}

function ensureExpiry(
  kind: 'album' | 'photo',
  id: string,
  grant: AlbumGrant,
  invalidate: (token: string) => void,
) {
  if (!import.meta.server && !expiryTimers.has(timerKey(kind, id))) {
    scheduleExpiry(kind, id, grant, invalidate)
  }
}

export function useAlbumGrants() {
  function rememberAlbum(albumId: string, value: AlbumGrantResponse | AlbumGrant) {
    if (import.meta.server) return null
    const grant = normalizeGrant(value)
    if (!grant || Date.parse(grant.expiresAt) <= Date.now()) return null
    albumGrants.set(albumId, grant)
    scheduleExpiry('album', albumId, grant, (token) => {
      invalidateAlbum(albumId, token, 'expired')
    })
    const current = albumGrants.get(albumId)
    if (!current || current !== grant || !unexpired(current)) return null
    return current
  }

  function rememberPhoto(
    photoId: string,
    albumId: string,
    value: AlbumGrantResponse | AlbumGrant,
  ) {
    if (import.meta.server) return null
    const grant = normalizeGrant(value)
    if (!grant || Date.parse(grant.expiresAt) <= Date.now()) return null
    photoGrants.set(photoId, { albumId, grant })
    scheduleExpiry('photo', photoId, grant, (token) => {
      invalidatePhoto(photoId, token, 'expired')
    })
    const current = photoGrants.get(photoId)
    if (
      !current ||
      current.albumId !== albumId ||
      current.grant !== grant ||
      !unexpired(current.grant)
    ) return null
    return current.grant
  }

  function getAlbumGrant(albumId: string): AlbumGrant | null {
    if (import.meta.server) return null
    const current = albumGrants.get(albumId)
    const grant = unexpired(current)
    if (!grant) {
      if (current) invalidateAlbum(albumId, current.token, 'expired')
      return null
    }
    ensureExpiry('album', albumId, grant, (token) => {
      invalidateAlbum(albumId, token, 'expired')
    })
    return grant
  }

  function getPhotoGrant(photoId: string): AlbumGrant | null {
    if (import.meta.server) return null
    const entry = photoGrants.get(photoId)
    const grant = unexpired(entry?.grant)
    if (!grant) {
      if (entry) invalidatePhoto(photoId, entry.grant.token, 'expired')
      return null
    }
    ensureExpiry('photo', photoId, grant, (token) => {
      invalidatePhoto(photoId, token, 'expired')
    })
    return grant
  }

  function getPhotoAlbumId(photoId: string): string | null {
    if (import.meta.server) return null
    getPhotoGrant(photoId)
    return photoGrants.get(photoId)?.albumId ?? null
  }

  function clearAlbum(albumId: string, token?: string): boolean {
    if (import.meta.server) return false
    return invalidateAlbum(albumId, token)
  }

  function clearPhoto(photoId: string, token?: string): boolean {
    if (import.meta.server) return false
    return invalidatePhoto(photoId, token)
  }

  function onInvalidated(listener: InvalidationListener): () => void {
    if (import.meta.server) return () => {}
    invalidationListeners.add(listener)
    return () => {
      invalidationListeners.delete(listener)
    }
  }

  function headers(grant: AlbumGrant | null): Record<string, string> {
    const current = unexpired(grant ?? undefined)
    return current ? { 'X-Album-Grant': current.token } : {}
  }

  return {
    rememberAlbum,
    rememberPhoto,
    getAlbumGrant,
    getPhotoGrant,
    getPhotoAlbumId,
    clearAlbum,
    clearPhoto,
    onInvalidated,
    headers,
  }
}
