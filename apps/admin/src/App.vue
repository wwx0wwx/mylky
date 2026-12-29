<script setup lang="ts">
import { onMounted, ref } from 'vue'
import {
  NButton,
  NCard,
  NInput,
  NLayout,
  NLayoutContent,
  NLayoutHeader,
  NPopconfirm,
  NSpace,
  NTabPane,
  NTabs,
} from 'naive-ui'
import {
  adminAiTasks,
  adminAlbums,
  adminDelete,
  adminExports,
  adminJobs,
  adminOrders,
  adminPhotoTrash,
  adminPhotos,
  adminTickets,
  adminUsers,
  albums,
  login,
  logout,
  me,
  overview,
  photos,
  restorePhoto,
  stats as userStatsApi,
  upload,
  type Album,
  type Photo,
  type ResourceRow,
  type User,
} from './api'

type ResourceKey =
  | 'users'
  | 'photos'
  | 'photoTrash'
  | 'albums'
  | 'orders'
  | 'tickets'
  | 'aiTasks'
  | 'exports'
  | 'jobs'

const user = ref<User | null>(null)
const activeTab = ref('overview')
const photoList = ref<Photo[]>([])
const albumList = ref<Album[]>([])
const photoPage = ref(1)
const photoHasNext = ref(false)
const adminPhotoPage = ref(1)
const adminPhotoHasNext = ref(false)
const photoTrashPage = ref(1)
const photoTrashHasNext = ref(false)
const photoTrashTotal = ref(0)
const userStats = ref({ photos: 0, albums: 0, shares: 0 })
const stats = ref({ users: 0, photos: 0, albums: 0, shares: 0 })
const resources = ref<Record<ResourceKey, ResourceRow[]>>({
  users: [],
  photos: [],
  photoTrash: [],
  albums: [],
  orders: [],
  tickets: [],
  aiTasks: [],
  exports: [],
  jobs: [],
})
const email = ref('')
const password = ref('')
const message = ref('')
const file = ref<File | null>(null)

function display(row: ResourceRow, keys: string[]) {
  const values = keys
    .map((key) => row[key])
    .filter((value) => value !== undefined && value !== null && value !== '')
  return values.length ? values.map(String).join(' · ') : String(row.id ?? '-')
}

async function loadAdmin() {
  if (user.value?.role !== 'admin') return
  const [users, adminPhotoResult, initialTrashResult, adminAlbumRows, orders, tickets, aiTasks, exports, jobs] =
    await Promise.all([
      adminUsers(),
      adminPhotos(adminPhotoPage.value),
      adminPhotoTrash(photoTrashPage.value),
      adminAlbums(),
      adminOrders(),
      adminTickets(),
      adminAiTasks(),
      adminExports(),
      adminJobs(),
    ])
  let trashResult = initialTrashResult
  const trashTotal = trashResult.meta.total ?? trashResult.data.length
  const lastTrashPage = Math.max(
    1,
    Math.ceil(trashTotal / trashResult.meta.per_page),
  )
  if (photoTrashPage.value > lastTrashPage) {
    photoTrashPage.value = lastTrashPage
    trashResult = await adminPhotoTrash(lastTrashPage)
  }
  resources.value = {
    users,
    photos: adminPhotoResult.data,
    photoTrash: trashResult.data,
    albums: adminAlbumRows,
    orders,
    tickets,
    aiTasks,
    exports,
    jobs,
  }
  adminPhotoHasNext.value =
    adminPhotoResult.data.length === adminPhotoResult.meta.per_page
  photoTrashTotal.value = trashResult.meta.total ?? trashResult.data.length
  photoTrashHasNext.value =
    photoTrashPage.value * trashResult.meta.per_page < photoTrashTotal.value
}

async function load() {
  try {
    user.value = await me()
  } catch {
    user.value = null
    return
  }
  try {
    const photoResult = await photos(photoPage.value)
    photoList.value = photoResult.data
    photoHasNext.value =
      photoResult.data.length === photoResult.meta.per_page
    albumList.value = await albums()
    userStats.value = await userStatsApi()
    if (user.value.role === 'admin') {
      stats.value = await overview()
      await loadAdmin()
    }
  } catch (error) {
    message.value = error instanceof Error ? error.message : '加载失败'
  }
}

async function changePhotoPage(next: number) {
  photoPage.value = Math.max(1, next)
  await load()
}

async function changeAdminPhotoPage(next: number) {
  adminPhotoPage.value = Math.max(1, next)
  try {
    await loadAdmin()
  } catch (error) {
    message.value = error instanceof Error ? error.message : '加载失败'
  }
}

async function changePhotoTrashPage(next: number) {
  photoTrashPage.value = Math.max(1, next)
  try {
    await loadAdmin()
  } catch (error) {
    message.value = error instanceof Error ? error.message : '加载失败'
  }
}

async function submitLogin() {
  try {
    const result = await login(email.value, password.value)
    user.value = result.user
    message.value = '登录成功'
    await load()
  } catch (error) {
    message.value = error instanceof Error ? error.message : '登录失败'
  }
}

async function submitUpload() {
  if (!file.value) return
  try {
    await upload(file.value)
    message.value = '上传成功'
    await load()
  } catch (error) {
    message.value = error instanceof Error ? error.message : '上传失败'
  }
}

async function removeResource(kind: 'users' | 'photos' | 'photo-trash' | 'albums' | 'tickets', id: string) {
  try {
    await adminDelete(`${kind}/${id}`)
    message.value = '已删除'
    await load()
  } catch (error) {
    message.value = error instanceof Error ? error.message : '删除失败'
  }
}

async function restoreTrashedPhoto(id: string) {
  try {
    await restorePhoto(id)
    message.value = '已恢复到图库'
    await load()
  } catch (error) {
    message.value = error instanceof Error ? error.message : '恢复失败'
  }
}

async function signOut() {
  await logout()
  user.value = null
  photoList.value = []
  albumList.value = []
  photoTrashPage.value = 1
  photoTrashHasNext.value = false
  photoTrashTotal.value = 0
  resources.value = {
    users: [],
    photos: [],
    photoTrash: [],
    albums: [],
    orders: [],
    tickets: [],
    aiTasks: [],
    exports: [],
    jobs: [],
  }
}

onMounted(load)
</script>

<template>
  <n-layout>
    <n-layout-header bordered class="header">
      <div class="brand">
        <img src="/logo.svg" alt="" class="brand-logo">
        <strong>OneimgPro Admin</strong>
      </div>
      <n-button v-if="user" quaternary @click="signOut">退出</n-button>
    </n-layout-header>
    <n-layout-content class="content">
      <n-card v-if="!user" title="登录 OneimgPro">
        <n-space vertical>
          <n-input v-model:value="email" placeholder="邮箱" />
          <n-input v-model:value="password" type="password" placeholder="密码" />
          <n-button type="primary" @click="submitLogin">登录</n-button>
        </n-space>
      </n-card>
      <template v-else>
        <n-card title="概览">
          <p>{{ user.name }} · {{ user.email }} · {{ user.role }}</p>
          <p>用户 {{ stats.users }} · 图片 {{ stats.photos }} · 相册 {{ stats.albums }} · 分享 {{ stats.shares }}</p>
          <p>我的图片 {{ userStats.photos }} · 我的相册 {{ userStats.albums }} · 我的分享 {{ userStats.shares }}</p>
        </n-card>

        <n-tabs v-model:value="activeTab" type="line" style="margin-top: 18px">
          <n-tab-pane name="overview" tab="图片与相册">
            <n-card title="上传图片" style="margin-top: 12px">
              <n-space align="center">
                <input type="file" @change="(event) => file = (event.target as HTMLInputElement).files?.[0] ?? null" />
                <n-button type="primary" @click="submitUpload">上传</n-button>
              </n-space>
            </n-card>
            <n-card title="我的相册" style="margin-top: 18px">
              <p v-if="!albumList.length">暂无相册</p>
              <p v-for="album in albumList" :key="album.id">{{ album.name }}</p>
            </n-card>
            <n-card title="图片列表" style="margin-top: 18px">
              <div class="grid">
                <div v-for="photo in photoList" :key="photo.id" class="photo">
                  <img :src="`/api/v2/user/photos/${photo.id}/thumbnail`" :alt="photo.filename" />
                  <div>{{ photo.filename }}</div>
                  <small>{{ photo.size }} bytes</small>
                </div>
              </div>
              <n-space align="center" style="margin-top: 12px">
                <n-button :disabled="photoPage <= 1" @click="changePhotoPage(photoPage - 1)">上一页</n-button>
                <span>第 {{ photoPage }} 页</span>
                <n-button :disabled="!photoHasNext" @click="changePhotoPage(photoPage + 1)">下一页</n-button>
              </n-space>
            </n-card>
          </n-tab-pane>

          <n-tab-pane v-if="user.role === 'admin'" name="users" tab="用户">
            <n-card title="用户">
              <table class="table">
                <thead><tr><th>用户</th><th>角色</th><th>创建时间</th><th>操作</th></tr></thead>
                <tbody>
                  <tr v-for="row in resources.users" :key="String(row.id)">
                    <td>{{ display(row, ['name', 'email']) }}</td>
                    <td>{{ row.role }}</td>
                    <td>{{ row.created_at }}</td>
                    <td>
                      <n-popconfirm positive-text="删除" negative-text="取消" @positive-click="removeResource('users', String(row.id))">
                        <template #trigger><n-button size="small" quaternary type="error">删除</n-button></template>
                        确认删除该用户及其全部资源？
                      </n-popconfirm>
                    </td>
                  </tr>
                </tbody>
              </table>
            </n-card>
          </n-tab-pane>

          <n-tab-pane v-if="user.role === 'admin'" name="photos" tab="图片">
            <n-card title="全部图片">
              <table class="table">
                <thead><tr><th>文件</th><th>类型</th><th>大小</th><th>操作</th></tr></thead>
                <tbody>
                  <tr v-for="row in resources.photos" :key="String(row.id)">
                    <td>{{ display(row, ['filename']) }}</td>
                    <td>{{ row.mime }}</td>
                    <td>{{ row.size }}</td>
                    <td>
                      <n-popconfirm positive-text="移入回收站" negative-text="取消" @positive-click="removeResource('photos', String(row.id))">
                        <template #trigger><n-button size="small" quaternary type="error">删除</n-button></template>
                        图片将移入回收站，确认删除？
                      </n-popconfirm>
                    </td>
                  </tr>
                </tbody>
              </table>
              <n-space align="center" style="margin-top: 12px">
                <n-button :disabled="adminPhotoPage <= 1" @click="changeAdminPhotoPage(adminPhotoPage - 1)">上一页</n-button>
                <span>第 {{ adminPhotoPage }} 页</span>
                <n-button :disabled="!adminPhotoHasNext" @click="changeAdminPhotoPage(adminPhotoPage + 1)">下一页</n-button>
              </n-space>
            </n-card>
          </n-tab-pane>

          <n-tab-pane v-if="user.role === 'admin'" name="photoTrash" tab="回收站">
            <n-card title="已删除图片">
              <p v-if="!resources.photoTrash.length">回收站为空</p>
              <table v-else class="table">
                <thead><tr><th>文件</th><th>删除时间</th><th>操作</th></tr></thead>
                <tbody>
                  <tr v-for="row in resources.photoTrash" :key="String(row.id)">
                    <td>{{ display(row, ['filename']) }}</td>
                    <td>{{ row.deleted_at }}</td>
                    <td>
                      <n-space>
                        <n-button size="small" @click="restoreTrashedPhoto(String(row.id))">恢复</n-button>
                        <n-popconfirm positive-text="永久删除" negative-text="取消" @positive-click="removeResource('photo-trash', String(row.id))">
                          <template #trigger><n-button size="small" quaternary type="error">永久删除</n-button></template>
                          永久删除后无法恢复，确认继续？
                        </n-popconfirm>
                      </n-space>
                    </td>
                  </tr>
                </tbody>
              </table>
              <n-space align="center" style="margin-top: 12px">
                <n-button :disabled="photoTrashPage <= 1" @click="changePhotoTrashPage(photoTrashPage - 1)">上一页</n-button>
                <span>第 {{ photoTrashPage }} 页 / 共 {{ photoTrashTotal }} 条</span>
                <n-button :disabled="!photoTrashHasNext" @click="changePhotoTrashPage(photoTrashPage + 1)">下一页</n-button>
              </n-space>
            </n-card>
          </n-tab-pane>

          <n-tab-pane v-if="user.role === 'admin'" name="albums" tab="相册">
            <n-card title="全部相册">
              <table class="table">
                <thead><tr><th>相册</th><th>用户</th><th>创建时间</th><th>操作</th></tr></thead>
                <tbody>
                  <tr v-for="row in resources.albums" :key="String(row.id)">
                    <td>{{ display(row, ['name']) }}</td>
                    <td>{{ row.user_id }}</td>
                    <td>{{ row.created_at }}</td>
                    <td>
                      <n-popconfirm positive-text="删除" negative-text="取消" @positive-click="removeResource('albums', String(row.id))">
                        <template #trigger><n-button size="small" quaternary type="error">删除</n-button></template>
                        确认删除该相册？
                      </n-popconfirm>
                    </td>
                  </tr>
                </tbody>
              </table>
            </n-card>
          </n-tab-pane>

          <n-tab-pane v-if="user.role === 'admin'" name="orders" tab="订单">
            <n-card title="订单">
              <table class="table">
                <thead><tr><th>订单</th><th>金额</th><th>状态</th><th>创建时间</th></tr></thead>
                <tbody>
                  <tr v-for="row in resources.orders" :key="String(row.id)">
                    <td>{{ display(row, ['id', 'plan_id']) }}</td>
                    <td>{{ row.amount_cents }}</td>
                    <td>{{ row.status }}</td>
                    <td>{{ row.created_at }}</td>
                  </tr>
                </tbody>
              </table>
            </n-card>
          </n-tab-pane>

          <n-tab-pane v-if="user.role === 'admin'" name="tickets" tab="工单">
            <n-card title="工单">
              <table class="table">
                <thead><tr><th>主题</th><th>状态</th><th>创建时间</th><th>操作</th></tr></thead>
                <tbody>
                  <tr v-for="row in resources.tickets" :key="String(row.id)">
                    <td>{{ display(row, ['subject']) }}</td>
                    <td>{{ row.status }}</td>
                    <td>{{ row.created_at }}</td>
                    <td>
                      <n-popconfirm positive-text="删除" negative-text="取消" @positive-click="removeResource('tickets', String(row.id))">
                        <template #trigger><n-button size="small" quaternary type="error">删除</n-button></template>
                        确认删除该工单？
                      </n-popconfirm>
                    </td>
                  </tr>
                </tbody>
              </table>
            </n-card>
          </n-tab-pane>

          <n-tab-pane v-if="user.role === 'admin'" name="tasks" tab="任务">
            <n-card title="AI 任务">
              <p v-for="row in resources.aiTasks" :key="String(row.id)">{{ display(row, ['kind', 'status', 'photo_id']) }}</p>
            </n-card>
            <n-card title="图片导出" style="margin-top: 18px">
              <p v-for="row in resources.exports" :key="String(row.id)">{{ display(row, ['format', 'status', 'error', 'file_path']) }}</p>
            </n-card>
            <n-card title="后台任务" style="margin-top: 18px">
              <p v-for="row in resources.jobs" :key="String(row.id)">{{ display(row, ['kind', 'status', 'updated_at']) }}</p>
            </n-card>
          </n-tab-pane>
        </n-tabs>
      </template>
      <p v-if="message" class="message">{{ message }}</p>
    </n-layout-content>
  </n-layout>
</template>
