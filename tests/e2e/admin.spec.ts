import { expect, test } from '@playwright/test'

const adminUrl = process.env.ONEIMG_ADMIN_URL || 'http://127.0.0.1:5173'

test('admin shell renders login', async ({ page }) => {
  await page.goto(adminUrl)
  await expect(page.getByText('OneimgPro Admin')).toBeVisible()
  await expect(page.getByText('登录 OneimgPro')).toBeVisible()
})
