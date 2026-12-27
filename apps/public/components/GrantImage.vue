<script setup lang="ts">
import type { AlbumGrant } from '../composables/useAlbumGrants'

const props = withDefaults(defineProps<{
  src: string
  alt: string
  grant?: AlbumGrant | null
  imageClass?: string
}>(), {
  grant: null,
  imageClass: '',
})

const emit = defineEmits<{
  error: [error: unknown]
}>()

const grants = useAlbumGrants()
const imageSrc = ref(props.grant ? '' : props.src)
const loadError = ref(false)
let objectUrl: string | null = null
let requestGeneration = 0
let mounted = false

function revokeObjectUrl() {
  if (objectUrl) {
    URL.revokeObjectURL(objectUrl)
    objectUrl = null
  }
}

async function loadImage() {
  const generation = ++requestGeneration
  const requestSrc = props.src
  const requestGrant = props.grant
  revokeObjectUrl()
  loadError.value = false
  if (!requestGrant) {
    imageSrc.value = requestSrc
    return
  }
  imageSrc.value = ''
  try {
    const response = await fetch(requestSrc, {
      credentials: 'include',
      cache: 'no-store',
      referrerPolicy: 'no-referrer',
      headers: grants.headers(requestGrant),
    })
    if (!response.ok) {
      let message = 'Image request failed with HTTP ' + response.status
      try {
        const body = await response.json() as { message?: string }
        if (body.message) message = body.message
      } catch {}
      if (generation !== requestGeneration) return
      throw Object.assign(new Error(message), {
        status: response.status,
        grantToken: requestGrant.token,
        src: requestSrc,
      })
    }
    const blob = await response.blob()
    if (generation !== requestGeneration) return
    objectUrl = URL.createObjectURL(blob)
    imageSrc.value = objectUrl
  } catch (error) {
    if (generation === requestGeneration) {
      imageSrc.value = ''
      loadError.value = true
      emit('error', error)
    }
  }
}

function handleImageError(event: Event) {
  loadError.value = true
  imageSrc.value = ''
  revokeObjectUrl()
  emit('error', event)
}

onMounted(() => {
  mounted = true
  void loadImage()
})

watch(
  () => [props.src, props.grant?.token, props.grant?.expiresAt],
  () => {
    if (mounted) void loadImage()
  },
)

onBeforeUnmount(() => {
  mounted = false
  requestGeneration += 1
  revokeObjectUrl()
})
</script>

<template>
  <img
    v-if="imageSrc"
    :src="imageSrc"
    :alt="alt"
    :class="imageClass"
    referrerpolicy="no-referrer"
    @error="handleImageError"
  >
  <p v-if="loadError" role="alert">图片加载失败，请重试。</p>
</template>
