import { expect, test, type APIRequestContext } from '@playwright/test'

const publicUrl = process.env.ONEIMG_PUBLIC_URL || 'http://127.0.0.1:3000'
const adminUrl = process.env.ONEIMG_ADMIN_URL || 'http://127.0.0.1:5173'
const apiUrl = process.env.ONEIMG_API_URL || 'http://127.0.0.1:18090'
const password = 'TestPass!2026'
const albumPassword = 'album-secret'
const png = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4//8/AAX+Av4N70a4AAAAAElFTkSuQmCC',
  'base64',
)
let adminEmail =
  process.env.ONEIMG_E2E_ADMIN_EMAIL || 'browser-admin@oneimg.test'
let adminPassword = process.env.ONEIMG_E2E_ADMIN_PASSWORD || password

test.describe.configure({ mode: 'serial' })

test.beforeAll(async ({ request }) => {
  const login = await request.post(`${apiUrl}/api/v2/auth/login`, {
    data: { email: adminEmail, password: adminPassword },
  })
  if (login.ok()) return
  const install = await request.post(`${apiUrl}/api/v2/install`, {
    data: { name: 'Browser Admin', email: adminEmail, password: adminPassword },
  })
  expect(install.ok()).toBeTruthy()
})

async function registerViaApi(
  request: APIRequestContext,
  email: string,
  name: string,
) {
  const response = await request.post(`${apiUrl}/api/v2/auth/register`, {
    data: { email, name, password },
  })
  expect(response.ok()).toBeTruthy()
  return response.json() as Promise<{ token: string; user: { id: string } }>
}

test('public registration and upload work across origins, then admin can log in', async ({
  page,
}) => {
  test.setTimeout(60_000)
  const stamp = Date.now()
  const email = `browser-flow-${stamp}@example.com`
  const filename = `browser-flow-${stamp}.png`

  await page.goto(`${publicUrl}/register`)
  await page.getByLabel('名称').fill('Browser Flow')
  await page.getByLabel('邮箱').fill(email)
  await page.getByLabel('密码').fill(password)

  const registerResponse = page.waitForResponse(
    (response) => response.url().includes('/api/v2/auth/register'),
  )
  await page.getByRole('button', { name: '注册', exact: true }).click()
  expect((await registerResponse).status()).toBe(200)
  await expect(page).toHaveURL(/\/upload$/)

  await page.locator('input[type=file]').setInputFiles({
    name: filename,
    mimeType: 'image/png',
    buffer: png,
  })
  const uploadResponse = page.waitForResponse(
    (response) => response.url().includes('/api/v2/user/photos/upload'),
  )
  await page.getByRole('button', { name: '上传', exact: true }).click()
  expect((await uploadResponse).status()).toBe(200)
  await expect(page.getByText('上传成功', { exact: true })).toBeVisible()
  const preview = page.locator('img.preview')
  await expect(preview).toBeVisible()
  await expect
    .poll(() => preview.evaluate((image) => (image as HTMLImageElement).naturalWidth))
    .toBeGreaterThan(0)

  await page.context().clearCookies()
  await page.goto(adminUrl)
  await page.getByPlaceholder('邮箱').fill(email)
  await page.getByPlaceholder('密码').fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page.getByText('概览', { exact: true })).toBeVisible()

  await page.locator('input[type=file]').setInputFiles({
    name: `admin-${filename}`,
    mimeType: 'image/png',
    buffer: png,
  })
  await page.getByRole('button', { name: '上传', exact: true }).click()
  await expect(page.getByText('上传成功', { exact: true })).toBeVisible()
})

test('admin delete requires confirmation and supports trash restore and purge', async ({
  page,
}) => {
  const stamp = Date.now()
  const filename = `admin-trash-${stamp}.png`
  const adminFilename = `admin-${filename}`
  await page.goto(adminUrl)
  await page.getByPlaceholder('邮箱').fill(adminEmail)
  await page.getByPlaceholder('密码').fill(adminPassword)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page.getByText('概览', { exact: true })).toBeVisible()
  await page.locator('input[type=file]').setInputFiles({
    name: adminFilename,
    mimeType: 'image/png',
    buffer: png,
  })
  await page.getByRole('button', { name: '上传', exact: true }).click()
  await expect(page.getByText('上传成功', { exact: true })).toBeVisible()

  const deletes: string[] = []
  page.on('request', (request) => {
    if (request.method() === 'DELETE') deletes.push(request.url())
  })
  const photosTab = page.locator('.n-tabs-tab[data-name="photos"]')
  await photosTab.click()
  const photoRow = page.locator('tr', { hasText: adminFilename })
  await expect(photoRow).toBeVisible()
  await photoRow.getByRole('button', { name: '删除', exact: true }).click()
  await expect(page.getByText('图片将移入回收站，确认删除？')).toBeVisible()
  expect(deletes).toHaveLength(0)
  const deleteResponse = page.waitForResponse(
    (response) =>
      response.request().method() === 'DELETE' &&
      response.url().includes('/internal/v1/admin/photos/'),
  )
  await page.getByRole('button', { name: '移入回收站', exact: true }).click()
  expect((await deleteResponse).status()).toBe(200)

  const trashTab = page.locator('.n-tabs-tab[data-name="photoTrash"]')
  await trashTab.click()
  const trashedRow = page.locator('tr', { hasText: adminFilename })
  await expect(trashedRow).toBeVisible()
  const restoreResponse = page.waitForResponse(
    (response) =>
      response.request().method() === 'POST' &&
      response.url().endsWith('/restore'),
  )
  await trashedRow.getByRole('button', { name: '恢复', exact: true }).click()
  expect((await restoreResponse).status()).toBe(200)
  await expect(trashedRow).toHaveCount(0)

  await photosTab.click()
  const restoredRow = page.locator('tr', { hasText: adminFilename })
  await expect(restoredRow).toBeVisible()
  await restoredRow.getByRole('button', { name: '删除', exact: true }).click()
  await page.getByRole('button', { name: '移入回收站', exact: true }).click()
  await expect(restoredRow).toHaveCount(0)
  await trashTab.click()
  const purgeRow = page.locator('tr', { hasText: adminFilename })
  await expect(purgeRow).toBeVisible()
  await purgeRow.getByRole('button', { name: '永久删除', exact: true }).click()
  await expect(page.getByText('永久删除后无法恢复，确认继续？')).toBeVisible()
  const purgeResponse = page.waitForResponse(
    (response) =>
      response.request().method() === 'DELETE' &&
      response.url().includes('/internal/v1/admin/photo-trash/'),
  )
  await page.getByRole('button', { name: '永久删除', exact: true }).last().click()
  expect((await purgeResponse).status()).toBe(200)
  await expect(purgeRow).toHaveCount(0)
})

test('protected album photos require the password everywhere', async ({
  page,
  request,
}) => {
  test.setTimeout(60_000)
  const stamp = Date.now()
  const filename = `protected-flow-${stamp}.png`
  const email = `album-browser-${stamp}@example.com`
  const registered = await registerViaApi(
    request,
    email,
    'Album Browser',
  )
  const auth = { Authorization: `Bearer ${registered.token}` }

  const uploaded = await request.post(`${apiUrl}/api/v2/user/photos/upload`, {
    headers: auth,
    multipart: {
      file: { name: filename, mimeType: 'image/png', buffer: png },
    },
  })
  expect(uploaded.ok()).toBeTruthy()
  const photo = (await uploaded.json()) as { id: string; path: string }

  const albumResponse = await request.post(`${apiUrl}/api/v2/user/albums`, {
    headers: auth,
    data: { name: `Protected ${stamp}` },
  })
  expect(albumResponse.ok()).toBeTruthy()
  const album = (await albumResponse.json()) as { id: string }

  const addResponse = await request.post(
    `${apiUrl}/api/v2/user/albums/${album.id}/photos`,
    { headers: auth, data: { photo_ids: [photo.id] } },
  )
  expect(addResponse.ok()).toBeTruthy()
  const passwordResponse = await request.put(
    `${apiUrl}/api/v2/user/albums/${album.id}/password`,
    { headers: auth, data: { password: albumPassword } },
  )
  expect(passwordResponse.ok()).toBeTruthy()

  await request.clearCookies()
  expect((await request.get(`${apiUrl}/api/v2/photos/${photo.id}`)).status()).toBe(400)
  expect((await request.get(`${apiUrl}/uploads/${photo.path}`)).status()).toBe(400)
  const apiUnlock = await request.post(
    `${apiUrl}/api/v2/explore/photos/${photo.id}/unlock`,
    { data: { password: albumPassword } },
  )
  expect(apiUnlock.ok()).toBeTruthy()
  const apiUnlockBody = (await apiUnlock.json()) as {
    album_id: string
    grant: { token: string; expires_at: string }
  }
  expect(apiUnlockBody.album_id).toBe(album.id)
  const grantHeaders = { 'X-Album-Grant': apiUnlockBody.grant.token }
  expect(
    (
      await request.get(`${apiUrl}/api/v2/photos/${photo.id}`, {
        headers: grantHeaders,
      })
    ).status(),
  ).toBe(200)

  await page.goto(`${publicUrl}/albums/${album.id}`)
  await expect(page.getByLabel('相册密码')).toBeVisible()
  await page.getByLabel('相册密码').fill(albumPassword)
  const albumUnlockResponse = page.waitForResponse(
    (response) =>
      response.request().method() === 'POST' &&
      new URL(response.url()).pathname === `/api/v2/explore/albums/${album.id}/unlock`,
  )
  const albumFileResponse = page.waitForResponse(
    (response) => new URL(response.url()).pathname === `/api/v2/photos/${photo.id}/file`,
  )
  await page.getByRole('button', { name: '查看相册', exact: true }).click()
  expect((await albumUnlockResponse).status()).toBe(200)
  const albumFile = await albumFileResponse
  expect(albumFile.status()).toBe(200)
  expect(albumFile.request().headers()['x-album-grant']).toBeTruthy()
  expect(albumFile.url()).not.toMatch(/[?&](password|grant)=/)
  const albumImage = page.locator('article img')
  await expect(albumImage).toBeVisible()
  await expect
    .poll(() => albumImage.evaluate((image) => (image as HTMLImageElement).naturalWidth))
    .toBeGreaterThan(0)
  expect(await albumImage.getAttribute('src')).toMatch(/^blob:/)
  await expect(page).toHaveURL(`${publicUrl}/albums/${album.id}`)

  await page.locator('article a').click()
  await expect(page).toHaveURL(new RegExp(`/photos/${photo.id}$`))
  const navigatedImage = page.locator('img.preview')
  await expect(navigatedImage).toBeVisible()
  expect(await navigatedImage.getAttribute('src')).toMatch(/^blob:/)

  await page.goto(`${publicUrl}/photos/${photo.id}`)
  await expect(page.getByText('此图片属于受密码保护的相册。')).toBeVisible()
  await page.getByLabel('相册密码').fill(albumPassword)
  const photoUnlockResponse = page.waitForResponse(
    (response) =>
      response.request().method() === 'POST' &&
      new URL(response.url()).pathname === `/api/v2/explore/photos/${photo.id}/unlock`,
  )
  const photoFileResponse = page.waitForResponse(
    (response) => new URL(response.url()).pathname === `/api/v2/photos/${photo.id}/file`,
  )
  await page.getByRole('button', { name: '查看图片', exact: true }).click()
  expect((await photoUnlockResponse).status()).toBe(200)
  const photoFile = await photoFileResponse
  expect(photoFile.status()).toBe(200)
  expect(photoFile.request().headers()['x-album-grant']).toBeTruthy()
  expect(photoFile.url()).not.toMatch(/[?&](password|grant)=/)
  const photoImage = page.locator('img.preview')
  await expect(photoImage).toBeVisible()
  expect(await photoImage.getAttribute('src')).toMatch(/^blob:/)
  await expect(page).toHaveURL(`${publicUrl}/photos/${photo.id}`)

  await page.goto(`${publicUrl}/explore`)
  await expect(page.getByText(filename, { exact: true })).toHaveCount(0)

  await page.context().clearCookies()
  await page.goto(adminUrl)
  await page.getByPlaceholder('邮箱').fill(email)
  await page.getByPlaceholder('密码').fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  const adminThumbnail = page.locator(`img[alt="${filename}"]`)
  await expect(adminThumbnail).toBeVisible()
  await expect
    .poll(() =>
      adminThumbnail.evaluate((image) => (image as HTMLImageElement).naturalWidth),
    )
    .toBeGreaterThan(0)
})

test('public explore and admin photo lists paginate', async ({ page, request }) => {
  test.setTimeout(90_000)
  const stamp = Date.now()
  const email = `pagination-${stamp}@example.com`
  const registered = await registerViaApi(request, email, 'Pagination User')
  const auth = { Authorization: `Bearer ${registered.token}` }

  for (let index = 0; index < 51; index += 1) {
    const uploaded = await request.post(`${apiUrl}/api/v2/user/photos/upload`, {
      headers: auth,
      multipart: {
        file: {
          name: `pagination-${stamp}-${index}.png`,
          mimeType: 'image/png',
          buffer: png,
        },
      },
    })
    expect(uploaded.ok()).toBeTruthy()
  }

  await page.goto(`${publicUrl}/explore`)
  await expect(page.getByText('第 1 页', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: '下一页', exact: true }).click()
  await expect(page.getByText('第 2 页', { exact: true })).toBeVisible()

  await page.context().clearCookies()
  await page.goto(adminUrl)
  await page.getByPlaceholder('邮箱').fill(email)
  await page.getByPlaceholder('密码').fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page.getByText('第 1 页', { exact: true }).first()).toBeVisible()
  await page.getByRole('button', { name: '下一页', exact: true }).first().click()
  await expect(page.getByText('第 2 页', { exact: true }).first()).toBeVisible()
})

test('admin recycle bin paginates past fifty photos', async ({ page, request }) => {
  test.setTimeout(120_000)
  const stamp = Date.now()
  const loginResponse = await request.post(`${apiUrl}/api/v2/auth/login`, {
    data: { email: adminEmail, password: adminPassword },
  })
  expect(loginResponse.ok()).toBeTruthy()
  const loginBody = (await loginResponse.json()) as { token: string }
  const auth = { Authorization: `Bearer ${loginBody.token}` }
  const photoIds: string[] = []

  try {
    const initial = await request.get(
      `${apiUrl}/internal/v1/admin/photo-trash?page=1&per_page=1`,
      { headers: auth },
    )
    expect(initial.ok()).toBeTruthy()
    const initialTotal = (
      (await initial.json()) as { meta: { total: number } }
    ).meta.total
    let uploadCount = initialTotal < 51 ? 51 - initialTotal : 0
    while ((initialTotal + uploadCount) % 50 !== 1) uploadCount += 1

    for (let index = 0; index < uploadCount; index += 1) {
      const uploaded = await request.post(`${apiUrl}/api/v2/user/photos/upload`, {
        headers: auth,
        multipart: {
          file: {
            name: `trash-page-${stamp}-${index}.png`,
            mimeType: 'image/png',
            buffer: png,
          },
        },
      })
      expect(uploaded.ok()).toBeTruthy()
      photoIds.push(((await uploaded.json()) as { id: string }).id)
    }
    for (const id of photoIds) {
      const deleted = await request.delete(`${apiUrl}/internal/v1/admin/photos/${id}`, {
        headers: auth,
      })
      expect(deleted.ok()).toBeTruthy()
    }

    const countResponse = await request.get(
      `${apiUrl}/internal/v1/admin/photo-trash?page=1&per_page=1`,
      { headers: auth },
    )
    expect(countResponse.ok()).toBeTruthy()
    const total = (
      (await countResponse.json()) as { meta: { total: number } }
    ).meta.total
    expect(total).toBe(initialTotal + uploadCount)
    const lastPageResponse = await request.get(
      `${apiUrl}/internal/v1/admin/photo-trash?page=2&per_page=50`,
      { headers: auth },
    )
    const lastPage = (await lastPageResponse.json()) as {
      data: Array<{ id: string; filename: string }>
    }
    expect(lastPage.data).toHaveLength(1)
    const lastPhoto = lastPage.data[0]

    await page.context().clearCookies()
    await page.goto(adminUrl)
    await page.getByPlaceholder('邮箱').fill(adminEmail)
    await page.getByPlaceholder('密码').fill(adminPassword)
    await page.getByRole('button', { name: '登录', exact: true }).click()
    await expect(page.getByText('概览', { exact: true })).toBeVisible()

    await page.locator('.n-tabs-tab[data-name="photoTrash"]').click()
    const pane = page.locator('.n-tab-pane').filter({ hasText: '已删除图片' })
    await expect(pane.locator('tbody tr')).toHaveCount(50)
    await expect(
      pane.getByText(`第 1 页 / 共 ${total} 条`, { exact: true }),
    ).toBeVisible()
    await pane.getByRole('button', { name: '下一页', exact: true }).click()
    await expect(pane.locator('tbody tr')).toHaveCount(1)
    await expect(
      pane.getByText(`第 2 页 / 共 ${total} 条`, { exact: true }),
    ).toBeVisible()
    const lastRow = pane.locator('tbody tr', { hasText: lastPhoto.filename })
    const restoreResponse = page.waitForResponse(
      (response) =>
        response.request().method() === 'POST' &&
        response.url().endsWith('/restore'),
    )
    await lastRow.getByRole('button', { name: '恢复', exact: true }).click()
    expect((await restoreResponse).status()).toBe(200)
    await expect(pane.locator('tbody tr')).toHaveCount(50)
    await expect(
      pane.getByText(`第 1 页 / 共 ${total - 1} 条`, { exact: true }),
    ).toBeVisible()
  } finally {
    for (const id of photoIds) {
      await request.delete(`${apiUrl}/internal/v1/admin/photo-trash/${id}`, {
        headers: auth,
      })
    }
    for (const id of photoIds) {
      await request.delete(`${apiUrl}/internal/v1/admin/photos/${id}`, {
        headers: auth,
      })
    }
    for (const id of photoIds) {
      await request.delete(`${apiUrl}/internal/v1/admin/photo-trash/${id}`, {
        headers: auth,
      })
    }
  }
})

test('admin stays logged in when a data request fails', async ({ page, request }) => {
  const stamp = Date.now()
  const email = `admin-error-${stamp}@example.com`
  await registerViaApi(request, email, 'Admin Error')

  await page.route('**/api/v2/user/photos?*', (route) =>
    route.fulfill({
      status: 500,
      contentType: 'application/json',
      body: JSON.stringify({ message: 'temporary data failure' }),
    }),
  )

  await page.goto(adminUrl)
  await page.getByPlaceholder('邮箱').fill(email)
  await page.getByPlaceholder('密码').fill(password)
  await page.getByRole('button', { name: '登录', exact: true }).click()
  await expect(page.getByText('概览', { exact: true })).toBeVisible()
  await expect(page.getByText('temporary data failure', { exact: true })).toBeVisible()
  await expect(page.getByText('登录 OneimgPro', { exact: true })).toHaveCount(0)
})
