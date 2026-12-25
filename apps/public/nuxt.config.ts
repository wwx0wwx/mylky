export default defineNuxtConfig({
  ssr: true,
  devtools: false,
  runtimeConfig: {
    serverApiBase:
      process.env.NUXT_SERVER_API_BASE ||
      process.env.ONEIMG_API_BASE ||
      process.env.NUXT_PUBLIC_API_BASE ||
      'http://127.0.0.1:18090',
    public: {
      apiBase:
        process.env.NUXT_PUBLIC_API_BASE || 'http://127.0.0.1:18090',
    },
  },
  app: {
    head: {
      title: 'OneimgPro',
      meta: [{ name: 'description', content: 'OneimgPro image hosting' }],
      link: [{ rel: 'icon', type: 'image/svg+xml', href: '/logo.svg' }],
    },
  },
})

