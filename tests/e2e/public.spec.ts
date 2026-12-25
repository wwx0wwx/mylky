import { expect, test } from '@playwright/test'

const publicUrl = process.env.ONEIMG_PUBLIC_URL || 'http://127.0.0.1:3000'

test('public home renders OneimgPro', async ({ page }) => {
  await page.goto(publicUrl)
  await expect(page.getByRole('heading', { name: /OneimgPro/i })).toBeVisible()
})

test('public navigation exposes explore and upload', async ({ page }) => {
  await page.goto(publicUrl)
  await expect(page.getByRole('link', { name: '探索', exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: '上传', exact: true })).toBeVisible()
})
