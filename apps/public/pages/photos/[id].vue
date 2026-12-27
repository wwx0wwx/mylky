<script setup lang="ts">
type Photo = { id: string; filename: string; path: string; mime: string; size: number; width: number | null; height: number | null; album_id?: string | null }
type UnlockResponse = { album_id: string; grant: AlbumGrantResponse }

const config = useRuntimeConfig()
const apiBase = useApiBase()
const route = useRoute()
const id = String(route.params.id)
const grants = useAlbumGrants()
const grant = ref<AlbumGrant | null>(grants.getPhotoGrant(id))
const initialGrantToken = grant.value?.token
const albumId = ref<string | null>(grants.getPhotoAlbumId(id))
const passwordInput = ref('')
const submitting = ref(false)
const validationMessage = ref('')
const unlockError = ref('')
const grantInvalidated = ref(false)
const invalidationMessage = '图片授信已失效，请重新输入密码。'
let accessGeneration = 0
let unlockGeneration = 0
let invalidatedToken: string | null = null

const {
  data: photo,
  error,
  pending,
  refresh,
} = await useFetch<Photo>(`/api/v2/photos/${id}`, {
  baseURL: apiBase,
  credentials: 'include',
  referrerPolicy: 'no-referrer',
  headers: computed(() => grants.headers(grant.value)),
  watch: false,
})

watch(
  photo,
  (value) => {
    if (value?.album_id) albumId.value = value.album_id
  },
  { immediate: true },
)

const errorMessage = computed(() => {
  if (unlockError.value) return unlockError.value
  return albumGrantErrorMessage(error.value)
})
const passwordRequired = computed(() =>
  grantInvalidated.value || errorMessage.value.includes('album password is required'),
)
const passwordIncorrect = computed(() =>
  errorMessage.value.includes('album password is incorrect'),
)
const passwordFormVisible = computed(() =>
  passwordRequired.value || passwordIncorrect.value || Boolean(validationMessage.value),
)
const fileUrl = computed(() => {
  if (!photo.value) return ''
  return `${config.public.apiBase}/api/v2/photos/${photo.value.id}/file`
})

async function handleGrantInvalidated(token: string) {
  if (grant.value?.token !== token || invalidatedToken === token) return
  invalidatedToken = token
  const generation = ++accessGeneration
  grant.value = null
  grantInvalidated.value = true
  validationMessage.value = invalidationMessage
  unlockError.value = ''
  photo.value = null

  let failure: unknown = null
  try {
    await refresh()
  } catch (requestError) {
    failure = requestError
  }
  if (generation !== accessGeneration || grant.value) return

  const requestError = failure ?? error.value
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
  const storedPhoto = grants.getPhotoGrant(id)
  const storedAlbum = albumId.value ? grants.getAlbumGrant(albumId.value) : null
  if (storedPhoto && storedPhoto.token !== token) return
  if (storedAlbum && storedAlbum.token !== token) return
  const photoCleared = grants.clearPhoto(id, token)
  const albumCleared = albumId.value ? grants.clearAlbum(albumId.value, token) : false
  if (!photoCleared && !albumCleared) {
    void handleGrantInvalidated(token)
  }
}

function handleImageError(error: unknown) {
  if (!isAlbumGrantAuthorizationError(error)) return
  const requestError = error as { grantToken?: string; src?: string }
  const token = requestError.grantToken
  if (!token || token !== grant.value?.token) return
  if (requestError.src && requestError.src !== fileUrl.value) return
  rejectGrant(token)
}

async function unlockPhoto() {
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
    const response = await $fetch<UnlockResponse>(`/api/v2/explore/photos/${id}/unlock`, {
      baseURL: apiBase,
      method: 'POST',
      credentials: 'include',
      headers: useCsrfHeaders(),
      referrerPolicy: 'no-referrer',
      body: { password: candidate },
    })
    if (generation !== unlockGeneration) return
    const remembered = grants.rememberPhoto(id, response.album_id, response.grant)
    if (!remembered) throw new Error('图片授信响应无效')
    const rememberedAlbum = grants.rememberAlbum(response.album_id, response.grant)
    const current = grants.getPhotoGrant(id)
    if (
      !rememberedAlbum ||
      !current ||
      current.token !== remembered.token ||
      current.expiresAt !== remembered.expiresAt
    ) {
      throw new Error('图片授信响应无效')
    }
    albumId.value = response.album_id
    grant.value = current
    accessGeneration += 1
    invalidatedToken = null
    grantInvalidated.value = false
    validationMessage.value = ''
    unlockError.value = ''
    passwordInput.value = ''
    await refresh()
    if (generation !== unlockGeneration || grant.value?.token !== remembered.token) return
    if (isAlbumGrantAuthorizationError(error.value)) {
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
  if (event.token !== grant.value?.token) return
  if (
    (event.kind === 'photo' && event.id === id) ||
    (event.kind === 'album' && event.albumId === albumId.value)
  ) {
    void handleGrantInvalidated(event.token)
  }
})

onBeforeUnmount(() => {
  accessGeneration += 1
  unlockGeneration += 1
  stopGrantInvalidation()
})

if (initialGrantToken) {
  const current = grants.getPhotoGrant(id)
  if (!current) {
    void handleGrantInvalidated(initialGrantToken)
  } else if (isAlbumGrantAuthorizationError(error.value)) {
    rejectGrant(initialGrantToken)
  }
}

useHead({
  title: () => `${photo.value?.filename || '图片'} · OneimgPro`,
  meta: [
    { name: 'referrer', content: 'no-referrer' },
    { name: 'description', content: () => `OneimgPro 图片 ${photo.value?.filename || ''}` },
    { property: 'og:title', content: () => photo.value?.filename || 'OneimgPro' },
    { property: 'og:image', content: () => grant.value ? undefined : fileUrl.value },
  ],
})
</script>

<template>
  <section v-if="photo && !passwordFormVisible">
    <h1>{{ photo.filename }}</h1>
    <GrantImage
      :src="fileUrl"
      :alt="photo.filename"
      :grant="grant"
      image-class="preview"
      @error="handleImageError"
    />
    <p>{{ photo.mime }} · {{ photo.size }} bytes · {{ photo.width }} × {{ photo.height }}</p>
  </section>
  <form
    v-else-if="passwordFormVisible"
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
        @input="validationMessage = ''; unlockError = ''"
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
