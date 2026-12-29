export type User = {
  id: string
  email: string
  name: string
  role: string
  created_at: string
}

export type Photo = {
  id: string
  user_id: string
  album_id: string | null
  filename: string
  path: string
  mime: string
  size: number
  width: number | null
  height: number | null
  created_at: string
}

export type Album = {
  id: string
  user_id: string
  name: string
  created_at: string
}

export type ResourceRow = Record<string, unknown>

export type PageResult<T> = {
  data: T[]
  meta: { page: number; per_page: number; total?: number }
}

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers = new Headers(init.headers)
  if (init.body && !(init.body instanceof FormData)) {
    headers.set('Content-Type', 'application/json')
  }
  const method = (init.method || 'GET').toUpperCase()
  if (typeof document !== 'undefined' && !['GET', 'HEAD', 'OPTIONS'].includes(method)) {
    const csrf = document.cookie
      .split('; ')
      .find((cookie) => cookie.startsWith('oneimg_csrf='))
      ?.split('=')[1]
    if (csrf) headers.set('x-csrf-token', decodeURIComponent(csrf))
  }
  const response = await fetch(path, {
    ...init,
    headers,
    credentials: 'include',
  })
  const data = await response.json().catch(() => ({}))
  if (!response.ok) {
    throw new Error(data.message || `Request failed: ${response.status}`)
  }
  return data as T
}

export async function login(email: string, password: string) {
  return request<{ token: string; user: User }>('/api/v2/auth/login', {
    method: 'POST',
    body: JSON.stringify({ email, password }),
  })
}

export async function me() {
  return request<User>('/api/v2/user/me')
}

export async function photos(page = 1, perPage = 20) {
  return request<PageResult<Photo>>(
    `/api/v2/user/photos?page=${page}&per_page=${perPage}`,
  )
}

export async function albums() {
  const result = await request<{ data: Album[] }>('/api/v2/user/albums')
  return result.data
}

export async function stats() {
  return request<{ photos: number; albums: number; shares: number }>('/api/v2/user/stats')
}

export async function upload(file: File) {
  const form = new FormData()
  form.append('file', file)
  return request<Photo>('/api/v2/user/photos/upload', {
    method: 'POST',
    body: form,
  })
}

export async function overview() {
  return request<{ users: number; photos: number; albums: number; shares: number }>(
    '/internal/v1/admin/overview',
  )
}

export async function adminList(path: string) {
  const result = await request<{ data: ResourceRow[] }>(`/internal/v1/admin/${path}`)
  return result.data
}

export async function adminDelete(path: string) {
  return request<{ deleted?: boolean; removed?: boolean }>(`/internal/v1/admin/${path}`, {
    method: 'DELETE',
  })
}

export async function adminUsers() {
  return adminList('users')
}

export async function adminPhotos(page = 1, perPage = 50) {
  return request<PageResult<ResourceRow>>(
    `/internal/v1/admin/photos?page=${page}&per_page=${perPage}`,
  )
}

export async function adminAlbums() {
  return adminList('albums')
}

export async function adminOrders() {
  return adminList('orders')
}

export async function adminTickets() {
  return adminList('tickets')
}

export async function adminAiTasks() {
  return adminList('ai-tasks')
}

export async function adminExports() {
  return adminList('exports')
}

export async function adminJobs() {
  return adminList('jobs')
}

export async function adminPhotoTrash(page = 1, perPage = 50) {
  return request<PageResult<ResourceRow>>(
    `/internal/v1/admin/photo-trash?page=${page}&per_page=${perPage}`,
  )
}

export async function restorePhoto(id: string) {
  return request<{ restored: boolean; id: string }>(
    `/internal/v1/admin/photo-trash/${encodeURIComponent(id)}/restore`,
    { method: 'POST' },
  )
}

export async function logout() {
  return request<{ ok: boolean }>('/api/v2/auth/logout', { method: 'POST' })
}

