<script setup lang="ts">
type Photo = { id: string; filename: string; path: string; mime: string; size: number }

const config = useRuntimeConfig()
const { data: result } = await useFetch<{ data: Photo[] }>('/api/v2/explore/photos', {
  baseURL: config.public.apiBase,
})

useHead({
  title: '探索 · OneimgPro',
  meta: [{ name: 'description', content: '探索 OneimgPro 公开图片' }],
})
</script>

<template>
  <section>
    <h1>探索图片</h1>
    <div class="grid">
      <article v-for="photo in result?.data || []" :key="photo.id" class="card">
        <NuxtLink :to="`/photos/${photo.id}`">
          <img :src="`${config.public.apiBase}/uploads/${photo.path}`" :alt="photo.filename">
        </NuxtLink>
        <p>{{ photo.filename }}</p>
      </article>
    </div>
  </section>
</template>
