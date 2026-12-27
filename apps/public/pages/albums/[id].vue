<script setup lang="ts">
type Album = { id: string; name: string; created_at: string }
type Photo = { id: string; filename: string; path: string }
type UnlockResponse = { album_id: string; grant: AlbumGrantResponse }

const config = useRuntimeConfig()
const apiBase = useApiBase()
const route = useRoute()
const id = String(route.params.id)
const grants = useAlbumGrants()
const grant = ref<AlbumGrant | null>(grants.getAlbumGrant(id))
const initialGrantToken = grant.value?.token
const passwordInput = ref('')
const submitting = ref(false)
const validationMessage = ref('')
const unlockError = ref('')
const grantInvalidated = ref(false)
const invalidationMessage = '相册授信已失效，请重新输入密码。'
let accessGeneration = 0
let unlockGeneration = 0
let invalidatedToken: string | null = null

const { data: album } = await useFetch<Album>(`/api/v2/albums/${id}`, {
  baseURL: apiBase,
  credentials: 'include',
  referrerPolicy: 'no-referrer',
})

const {
  data: result,
  error: photosError,
  pending: photosPending,
  refresh: refreshPhotos,
} = await useFetch<{ data: Photo[] }>(`/api/v2/albums/${id}/photos`, {
  baseURL: apiBase,
  credentials: 'include',
  referrerPolicy: 'no-referrer',
  headers: computed(() => grants.headers(grant.value)),
  watch: false,
})

watch(
  result,
  (value) => {
    if (!grant.value || !value?.data) return
    for (const photo of value.data) {
      grants.rememberPhoto(photo.id, id, grant.value)
    }
  },
  { immediate: true },
)

const photoErrorMessage = computed(() => {
  if (unlockError.value) return unlockError.value
  return albumGrantErrorMessage(photosError.value)
})
const passwordRequired = computed(() =>
  grantInvalidated.value || photoErrorMessage.value.includes('album password is required'),
)
const passwordIncorrect = computed(() =>
  photoErrorMessage.value.includes('album password is incorrect'),
)
const passwordFormVisible = computed(() =>
  passwordRequired.value || passwordIncorrect.value || Boolean(validationMessage.value),
)

async function handleGrantInvalidated(token: string) {
  if (grant.value?.token !== token || invalidatedToken === token) return
  invalidatedToken = token
  const generation = ++accessGeneration
  grant.value = null
  grantInvalidated.value = true
  validationMessage.value = invalidationMessage
  unlockError.value = ''
  result.value = null

  let failure: unknown = null
  try {
    await refreshPhotos()
  } catch (error) {
    failure = error
  }
  if (generation !== accessGeneration || grant.value) return

  const requestError = failure ?? photosError.value
  if (!requestError) {
    grantInvalidated.value = false
    validationMessage.value = ''
    invalidatedToken = null
    return
  }
  validationMessage.value = isAlbumGrantAuthorizationError(requestError)
    ? invalidationMessage
    : albumGrantErrorMessage(requestError) || invalidationMessage
}

function rejectGrant(token: string) {
  if (grant.value?.token !== token) return
  const stored = grants.getAlbumGrant(id)
  if (stored && stored.token !== token) return
  if (!grants.clearAlbum(id, token)) {
    void handleGrantInvalidated(token)
  }
}

function handleImageError(error: unknown) {
  if (!isAlbumGrantAuthorizationError(error)) return
  const requestError = error as { grantToken?: string; src?: string }
  const token = requestError.grantToken
  if (!token || token !== grant.value?.token) return
  if (requestError.src && !result.value?.data?.some((photo) => photoFileUrl(photo) === requestError.src)) {
    return
  }
  rejectGrant(token)
}

async function unlockAlbum() {
  const candidate = passwordInput.value
  if (!candidate) {
    validationMessage.value = '请输入相册密码'
    return
  }
  validationMessage.value = ''
  const generation = ++unlockGeneration
  submitting.value = true
  unlockError.value = ''
  try {
    const response = await $fetch<UnlockResponse>(`/api/v2/explore/albums/${id}/unlock`, {
      baseURL: apiBase,
      method: 'POST',
      credentials: 'include',
      headers: useCsrfHeaders(),
      referrerPolicy: 'no-referrer',
      body: { password: candidate },
    })
    if (generation !== unlockGeneration) return
    const remembered = grants.rememberAlbum(id, response.grant)
    if (!remembered) throw new Error('相册授信响应无效')
    grant.value = remembered
    accessGeneration += 1
    invalidatedToken = null
    grantInvalidated.value = false
    validationMessage.value = ''
    unlockError.value = ''
    passwordInput.value = ''
    await refreshPhotos()
    if (generation !== unlockGeneration || grant.value?.token !== remembered.token) return
    if (isAlbumGrantAuthorizationError(photosError.value)) {
      rejectGrant(remembered.token)
    }
  } catch (error) {
    if (generation !== unlockGeneration) return
    if (grant.value && isAlbumGrantAuthorizationError(error)) {
      rejectGrant(grant.value.token)
      return
    }
    unlockError.value = albumGrantErrorMessage(error) || '解锁失败'
    validationMessage.value = unlockError.value
  } finally {
    if (generation === unlockGeneration) submitting.value = false
  }
}

const stopGrantInvalidation = grants.onInvalidated((event) => {
  if (event.kind === 'album' && event.id === id) {
    void handleGrantInvalidated(event.token)
  }
})

onBeforeUnmount(() => {
  accessGeneration += 1
  unlockGeneration += 1
  stopGrantInvalidation()
})

if (initialGrantToken) {
  const current = grants.getAlbumGrant(id)
  if (!current) {
    void handleGrantInvalidated(initialGrantToken)
  } else if (isAlbumGrantAuthorizationError(photosError.value)) {
    rejectGrant(initialGrantToken)
  }
}

function photoFileUrl(photo: Photo) {
  return `${config.public.apiBase}/api/v2/photos/${photo.id}/file`
}

function photoPage(photo: Photo) {
  if (grant.value) grants.rememberPhoto(photo.id, id, grant.value)
  return `/photos/${photo.id}`
}

useHead({
  title: () => `${album.value?.name || '相册'} · OneimgPro`,
  meta: [{ name: 'referrer', content: 'no-referrer' }]
})
</script>

<template>
  <section>
    <h1>{{ album?.name || '相册' }}</h1>
    <p v-if="album">{{ album.created_at }}</p>

    <form
      v-if="passwordFormVisible"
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
          @input="validationMessage = ''; unlockError = ''"
        >
      </label>
      <button type="submit" :disabled="submitting || photosPending">
        {{ submitting || photosPending ? '验证中…' : '查看相册' }}
      </button>
    </form>

    <p v-else-if="photoErrorMessage">{{ photoErrorMessage }}</p>
    <p v-else-if="photosPending">正在加载图片…</p>

    <div v-if="!passwordFormVisible" class="grid">
      <article v-for="photo in result?.data || []" :key="photo.id" class="card">
        <NuxtLink :to="photoPage(photo)">
          <GrantImage
            :src="photoFileUrl(photo)"
            :alt="photo.filename"
            :grant="grant"
            @error="handleImageError"
          />
        </NuxtLink>
        <p>{{ photo.filename }}</p>
      </article>
    </div>
  </section>
</template>
