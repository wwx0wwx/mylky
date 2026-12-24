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
</script>

<template>
  <section>
    <h1>{{ settings?.site_name || 'OneimgPro' }}</h1>
    <p>Rust-powered image hosting. Version {{ settings?.version || '2.5.2' }}.</p>
    <p>License mode: {{ settings?.license_mode || 'local' }}</p>
  </section>
</template>

