<script setup lang="ts">
type Photo = { id: string; filename: string; path: string; size: number }

const config = useRuntimeConfig()
const file = ref<File | null>(null)
const uploaded = ref<Photo | null>(null)
const message = ref('')
const csrfHeaders = useCsrfHeaders()

useHead({ title: '上传图片 · OneimgPro' })

async function submit() {
  if (!file.value) return
  const form = new FormData()
  form.append('file', file.value)
  try {
    uploaded.value = await $fetch<Photo>('/api/v2/user/photos/upload', {
      baseURL: config.public.apiBase,
      method: 'POST',
      credentials: 'include',
      headers: csrfHeaders,
      body: form,
    })
    message.value = '上传成功'
  } catch (error) {
    message.value = error instanceof Error ? error.message : '上传失败'
  }
}
</script>

<template>
  <section class="page-card">
    <h1>上传图片</h1>
    <form class="form" @submit.prevent="submit">
      <input type="file" accept="image/*" required @change="file = ($event.target as HTMLInputElement).files?.[0] ?? null">
      <button type="submit">上传</button>
    </form>
    <p v-if="message">{{ message }}</p>
    <div v-if="uploaded">
      <h2>{{ uploaded.filename }}</h2>
      <img :src="`${config.public.apiBase}/uploads/${uploaded.path}`" :alt="uploaded.filename" class="preview">
      <p>{{ uploaded.size }} bytes</p>
    </div>
  </section>
</template>
