<script setup lang="ts">
type ShareResponse = {
  photo: { filename: string }
  url: string
}

const config = useRuntimeConfig()
const route = useRoute()
const { data: share } = await useFetch<ShareResponse>(`/api/v2/shares/${route.params.token}`, {
  baseURL: config.public.apiBase,
})
</script>

<template>
  <section v-if="share">
    <h1>{{ share.photo.filename }}</h1>
    <img :src="share.url" :alt="share.photo.filename" style="max-width: 100%; border-radius: 12px" />
  </section>
  <p v-else>Share not found.</p>
</template>

