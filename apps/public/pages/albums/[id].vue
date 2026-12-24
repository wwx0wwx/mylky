<script setup lang="ts">
type Album = { id: string; name: string; created_at: string }
type Photo = { id: string; filename: string; path: string }

const config = useRuntimeConfig()
const route = useRoute()
const id = String(route.params.id)
const { data: album } = await useFetch<Album>(`/api/v2/albums/${id}`, {
  baseURL: config.public.apiBase,
})
const { data: result } = await useFetch<{ data: Photo[] }>(`/api/v2/albums/${id}/photos`, {
  baseURL: config.public.apiBase,
})

useHead({ title: () => `${album.value?.name || '相册'} · OneimgPro` })
</script>

<template>
  <section>
    <h1>{{ album?.name || '相册' }}</h1>
    <p v-if="album">{{ album.created_at }}</p>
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
