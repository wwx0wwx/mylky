<script setup lang="ts">
const config = useRuntimeConfig()
const email = ref('')
const password = ref('')
const message = ref('')
const router = useRouter()
const csrfHeaders = useCsrfHeaders()

useHead({ title: '登录 · OneimgPro' })

async function submit() {
  try {
    await $fetch('/api/v2/auth/login', {
      baseURL: config.public.apiBase,
      method: 'POST',
      credentials: 'include',
      headers: csrfHeaders,
      body: { email: email.value, password: password.value },
    })
    message.value = '登录成功'
    await router.push('/upload')
  } catch (error) {
    message.value = error instanceof Error ? error.message : '登录失败'
  }
}
</script>

<template>
  <section class="page-card">
    <h1>登录 OneimgPro</h1>
    <form class="form" @submit.prevent="submit">
      <label>邮箱<input v-model="email" type="email" required></label>
      <label>密码<input v-model="password" type="password" required></label>
      <button type="submit">登录</button>
    </form>
    <p v-if="message">{{ message }}</p>
    <p>还没有账号？<NuxtLink to="/register">注册</NuxtLink></p>
  </section>
</template>
