<script setup lang="ts">
type Photo = { id: string; filename: string; path: string; mime: string; size: number; width: number | null; height: number | null }

const config = useRuntimeConfig()
const route = useRoute()
const id = String(route.params.id)
const { data: photo } = await useFetch<Photo>(`/api/v2/photos/${id}`, {
  baseURL: config.public.apiBase,
})

useHead({
  title: () => `${photo.value?.filename || '图片'} · OneimgPro`,
  meta: [
    { name: 'description', content: () => `OneimgPro 图片 ${photo.value?.filename || ''}` },
    { property: 'og:title', content: () => photo.value?.filename || 'OneimgPro' },
    { property: 'og:image', content: () => photo.value ? `${config.public.apiBase}/uploads/${photo.value.path}` : '' },
  ],
})
</script>

<template>
  <section v-if="photo">
    <h1>{{ photo.filename }}</h1>
    <img :src="`${config.public.apiBase}/uploads/${photo.path}`" :alt="photo.filename" class="preview">
    <p>{{ photo.mime }} · {{ photo.size }} bytes · {{ photo.width }} × {{ photo.height }}</p>
  </section>
  <p v-else>图片不存在。</p>
</template>
