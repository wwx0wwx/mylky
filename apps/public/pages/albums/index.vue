<script setup lang="ts">
type Album = { id: string; name: string; created_at: string }

const config = useRuntimeConfig()
const { data: result } = await useFetch<{ data: Album[] }>('/api/v2/explore/albums', {
  baseURL: config.public.apiBase,
})

useHead({ title: '相册 · OneimgPro' })
</script>

<template>
  <section>
    <h1>公开相册</h1>
    <div class="grid">
      <article v-for="album in result?.data || []" :key="album.id" class="card">
        <NuxtLink :to="`/albums/${album.id}`">{{ album.name }}</NuxtLink>
        <p>{{ album.created_at }}</p>
      </article>
    </div>
  </section>
</template>
