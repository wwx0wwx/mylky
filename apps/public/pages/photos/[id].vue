<script setup lang="ts">
type Photo = { id: string; filename: string; path: string; mime: string; size: number; width: number | null; height: number | null }

const config = useRuntimeConfig()
const apiBase = useApiBase()
const route = useRoute()
const id = String(route.params.id)
const password = ref(
  typeof route.query.password === 'string' ? route.query.password : '',
)
const passwordInput = ref('')
const submitting = ref(false)
const validationMessage = ref('')

const {
  data: photo,
  error,
  pending,
  refresh,
} = await useFetch<Photo>(`/api/v2/photos/${id}`, {
  baseURL: apiBase,
  query: computed(() => (password.value ? { password: password.value } : undefined)),
  watch: false,
})

const errorMessage = computed(() => {
  const fetchError = error.value as
    | { data?: { message?: string }; message?: string }
    | null
  return fetchError?.data?.message || fetchError?.message || ''
})
const passwordRequired = computed(() =>
  errorMessage.value.includes('album password is required'),
)
const passwordIncorrect = computed(() =>
  errorMessage.value.includes('album password is incorrect'),
)
const fileUrl = computed(() => {
  if (!photo.value) return ''
  const query = password.value
    ? `?password=${encodeURIComponent(password.value)}`
    : ''
  return `${config.public.apiBase}/api/v2/photos/${photo.value.id}/file${query}`
})

async function unlockPhoto() {
  const candidate = passwordInput.value
  if (!candidate) {
    validationMessage.value = '请输入相册密码'
    return
  }
  validationMessage.value = ''
  submitting.value = true
  password.value = candidate
  await refresh()
  submitting.value = false
}

useHead({
  title: () => `${photo.value?.filename || '图片'} · OneimgPro`,
  meta: [
    { name: 'description', content: () => `OneimgPro 图片 ${photo.value?.filename || ''}` },
    { property: 'og:title', content: () => photo.value?.filename || 'OneimgPro' },
    { property: 'og:image', content: fileUrl },
  ],
})
</script>

<template>
  <section v-if="photo">
    <h1>{{ photo.filename }}</h1>
    <img :src="fileUrl" :alt="photo.filename" class="preview">
    <p>{{ photo.mime }} · {{ photo.size }} bytes · {{ photo.width }} × {{ photo.height }}</p>
  </section>
  <form
    v-else-if="passwordRequired || passwordIncorrect || validationMessage"
    class="album-password"
    @submit.prevent="unlockPhoto"
  >
    <p v-if="passwordIncorrect">密码不正确，请重试。</p>
    <p v-else-if="validationMessage">{{ validationMessage }}</p>
    <p v-else>此图片属于受密码保护的相册。</p>
    <label>
      相册密码
      <input
        v-model="passwordInput"
        type="password"
        autocomplete="current-password"
        required
        @input="validationMessage = ''"
      >
    </label>
    <button type="submit" :disabled="submitting || pending">
      {{ submitting || pending ? '验证中…' : '查看图片' }}
    </button>
  </form>
  <p v-else-if="errorMessage">{{ errorMessage }}</p>
  <p v-else-if="pending">正在加载图片…</p>
  <p v-else>图片不存在。</p>
</template>
