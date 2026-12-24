<script setup lang="ts">
const config = useRuntimeConfig()
const name = ref('')
const email = ref('')
const password = ref('')
const message = ref('')
const router = useRouter()
const csrfHeaders = useCsrfHeaders()

useHead({ title: '注册 · OneimgPro' })

async function submit() {
  try {
    await $fetch('/api/v2/auth/register', {
      baseURL: config.public.apiBase,
      method: 'POST',
      credentials: 'include',
      headers: csrfHeaders,
      body: { name: name.value, email: email.value, password: password.value },
    })
    message.value = '注册成功'
    await router.push('/upload')
  } catch (error) {
    message.value = error instanceof Error ? error.message : '注册失败'
  }
}
</script>

<template>
  <section class="page-card">
    <h1>注册 OneimgPro</h1>
    <form class="form" @submit.prevent="submit">
      <label>名称<input v-model="name" autocomplete="name"></label>
      <label>邮箱<input v-model="email" type="email" required></label>
      <label>密码<input v-model="password" type="password" minlength="8" required></label>
      <button type="submit">注册</button>
    </form>
    <p v-if="message">{{ message }}</p>
    <p>已有账号？<NuxtLink to="/login">登录</NuxtLink></p>
  </section>
</template>
