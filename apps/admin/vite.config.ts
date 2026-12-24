import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

export default defineConfig({
  plugins: [vue()],
  server: {
    port: 5173,
    proxy: {
      '/api': 'http://127.0.0.1:18090',
      '/internal': 'http://127.0.0.1:18090',
      '/uploads': 'http://127.0.0.1:18090',
    },
  },
})

