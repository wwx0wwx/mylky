<script setup lang="ts">
type Settings = {
  site_name?: string
  version?: string
  license_mode?: string
}

const config = useRuntimeConfig()
const { data: settings } = await useFetch<Settings>('/api/v2/settings/public', {
  baseURL: config.public.apiBase,
})
useHead({
  title: () => `${settings.value?.site_name || 'OneimgPro'} · 图片托管`,
  meta: [
    { name: 'description', content: 'OneimgPro 图片托管、相册、分享与探索' },
    { property: 'og:title', content: () => settings.value?.site_name || 'OneimgPro' },
    { property: 'og:description', content: 'Rust powered image hosting' },
  ],
})
</script>

<template>
  <section>
    <h1>{{ settings?.site_name || 'OneimgPro' }}</h1>
    <p>Rust-powered image hosting. Version {{ settings?.version || '2.5.2' }}.</p>
    <p>License mode: {{ settings?.license_mode || 'local' }}</p>
    <p><NuxtLink to="/upload">开始上传</NuxtLink> · <NuxtLink to="/explore">浏览探索</NuxtLink></p>
  </section>
</template>

