<script setup lang="ts">
type Photo = { id: string; filename: string; path: string; mime: string; size: number }

const config = useRuntimeConfig()
const apiBase = useApiBase()
const page = ref(1)
const perPage = 50
const { data: result, refresh } = await useFetch<{
  data: Photo[]
  meta: { page: number; per_page: number }
}>('/api/v2/explore/photos', {
  baseURL: apiBase,
  query: computed(() => ({ page: page.value, per_page: perPage })),
  watch: false,
})
const hasNext = computed(() => (result.value?.data?.length ?? 0) === perPage)

async function changePage(next: number) {
  page.value = Math.max(1, next)
  await refresh()
}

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
    <div class="pagination">
      <button :disabled="page <= 1" @click="changePage(page - 1)">上一页</button>
      <span>第 {{ page }} 页</span>
      <button :disabled="!hasNext" @click="changePage(page + 1)">下一页</button>
    </div>
  </section>
</template>
