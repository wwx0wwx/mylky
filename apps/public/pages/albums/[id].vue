<script setup lang="ts">
type Album = { id: string; name: string; created_at: string }
type Photo = { id: string; filename: string; path: string }

const config = useRuntimeConfig()
const apiBase = useApiBase()
const route = useRoute()
const id = String(route.params.id)
const password = ref('')
const passwordInput = ref('')
const submitting = ref(false)
const validationMessage = ref('')

const { data: album } = await useFetch<Album>(`/api/v2/albums/${id}`, {
  baseURL: apiBase,
})

const {
  data: result,
  error: photosError,
  pending: photosPending,
  refresh: refreshPhotos,
} = await useFetch<{ data: Photo[] }>(`/api/v2/albums/${id}/photos`, {
  baseURL: apiBase,
  query: computed(() => (password.value ? { password: password.value } : undefined)),
  watch: false,
})

const photoErrorMessage = computed(() => {
  const error = photosError.value as
    | { data?: { message?: string }; message?: string }
    | null
  return error?.data?.message || error?.message || ''
})
const passwordRequired = computed(() =>
  photoErrorMessage.value.includes('album password is required'),
)
const passwordIncorrect = computed(() =>
  photoErrorMessage.value.includes('album password is incorrect'),
)

async function unlockAlbum() {
  const candidate = passwordInput.value
  if (!candidate) {
    validationMessage.value = '请输入相册密码'
    return
  }
  validationMessage.value = ''
  submitting.value = true
  password.value = candidate
  await refreshPhotos()
  submitting.value = false
}

function photoFileUrl(photo: Photo) {
  const query = password.value
    ? `?password=${encodeURIComponent(password.value)}`
    : ''
  return `${config.public.apiBase}/api/v2/photos/${photo.id}/file${query}`
}

function photoPage(photo: Photo) {
  return {
    path: `/photos/${photo.id}`,
    query: password.value ? { password: password.value } : undefined,
  }
}

useHead({ title: () => `${album.value?.name || '相册'} · OneimgPro` })
</script>

<template>
  <section>
    <h1>{{ album?.name || '相册' }}</h1>
    <p v-if="album">{{ album.created_at }}</p>

    <form
      v-if="passwordRequired || passwordIncorrect || validationMessage"
      class="album-password"
      @submit.prevent="unlockAlbum"
    >
      <p v-if="passwordIncorrect">密码不正确，请重试。</p>
      <p v-else-if="validationMessage">{{ validationMessage }}</p>
      <p v-else>此相册需要密码才能查看。</p>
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
      <button type="submit" :disabled="submitting || photosPending">
        {{ submitting || photosPending ? '验证中…' : '查看相册' }}
      </button>
    </form>

    <p v-else-if="photoErrorMessage">{{ photoErrorMessage }}</p>
    <p v-else-if="photosPending">正在加载图片…</p>

    <div v-if="!passwordRequired && !passwordIncorrect" class="grid">
      <article v-for="photo in result?.data || []" :key="photo.id" class="card">
        <NuxtLink :to="photoPage(photo)">
          <img :src="photoFileUrl(photo)" :alt="photo.filename">
        </NuxtLink>
        <p>{{ photo.filename }}</p>
      </article>
    </div>
  </section>
</template>
