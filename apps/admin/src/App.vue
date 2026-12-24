<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { NButton, NCard, NInput, NLayout, NLayoutContent, NLayoutHeader, NSpace } from 'naive-ui'
import { albums, login, logout, me, overview, photos, stats as userStatsApi, upload, type Album, type Photo, type User } from './api'

const user = ref<User | null>(null)
const photoList = ref<Photo[]>([])
const albumList = ref<Album[]>([])
const userStats = ref({ photos: 0, albums: 0, shares: 0 })
const stats = ref({ users: 0, photos: 0, albums: 0, shares: 0 })
const email = ref('')
const password = ref('')
const message = ref('')
const file = ref<File | null>(null)

async function load() {
  try {
    user.value = await me()
    photoList.value = await photos()
    albumList.value = await albums()
    userStats.value = await userStatsApi()
    if (user.value.role === 'admin') {
      stats.value = await overview()
    }
  } catch {
    user.value = null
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

async function signOut() {
  await logout()
  user.value = null
  photoList.value = []
  albumList.value = []
}

onMounted(load)
</script>

<template>
  <n-layout>
    <n-layout-header bordered class="header">
      <strong>OneimgPro Admin</strong>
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
        <n-card title="相册" style="margin-top: 18px">
          <p v-if="!albumList.length">暂无相册</p>
          <p v-for="album in albumList" :key="album.id">{{ album.name }}</p>
        </n-card>
        <n-card title="上传图片" style="margin-top: 18px">
          <n-space align="center">
            <input type="file" @change="(event) => file = (event.target as HTMLInputElement).files?.[0] ?? null" />
            <n-button type="primary" @click="submitUpload">上传</n-button>
          </n-space>
        </n-card>
        <n-card title="图片列表" style="margin-top: 18px">
          <div class="grid">
            <div v-for="photo in photoList" :key="photo.id" class="photo">
              <img :src="`/uploads/${photo.path}`" :alt="photo.filename" />
              <div>{{ photo.filename }}</div>
              <small>{{ photo.size }} bytes</small>
            </div>
          </div>
        </n-card>
      </template>
      <p v-if="message" class="message">{{ message }}</p>
    </n-layout-content>
  </n-layout>
</template>

