<template>
  <div class="shell">
    <header>
      <NuxtLink to="/" class="brand">
        <img src="/logo.svg" alt="" class="brand-logo">
        <span>OneimgPro</span>
      </NuxtLink>
      <nav>
        <NuxtLink to="/explore">探索</NuxtLink>
        <NuxtLink to="/albums">相册</NuxtLink>
        <NuxtLink to="/upload">上传</NuxtLink>
        <NuxtLink to="/login">登录</NuxtLink>
      </nav>
    </header>
    <main>
      <NuxtPage />
    </main>
  </div>
</template>

<style>
:root {
  font-family: Inter, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  color: #172033;
  background: #f6f7fb;
}

body {
  margin: 0;
}

.shell {
  max-width: 1080px;
  margin: 0 auto;
  padding: 0 20px;
}

header {
  height: 64px;
  display: flex;
  align-items: center;
}

header a {
  color: #315efb;
  font-size: 20px;
  font-weight: 700;
  text-decoration: none;
}

.brand {
  display: inline-flex;
  align-items: center;
  gap: 10px;
}

.brand-logo {
  display: block;
  width: auto;
  height: 32px;
}

header {
  justify-content: space-between;
}

nav {
  display: flex;
  gap: 18px;
  align-items: center;
}

nav a {
  color: #344054;
  font-size: 14px;
  font-weight: 500;
}

main {
  padding: 24px 0;
}

.page-card,
.card {
  background: white;
  border-radius: 14px;
  padding: 20px;
  box-shadow: 0 8px 30px #17203312;
}

.form {
  display: grid;
  gap: 14px;
  max-width: 420px;
}

.form label {
  display: grid;
  gap: 6px;
  color: #475467;
}

.form input,
.form button {
  padding: 10px 12px;
  border-radius: 8px;
  border: 1px solid #ccd3e0;
  font: inherit;
}

.form button {
  background: #315efb;
  border: 0;
  color: white;
  cursor: pointer;
}

.grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(190px, 1fr));
  gap: 16px;
}

.card img,
.preview {
  width: 100%;
  max-height: 520px;
  object-fit: contain;
  border-radius: 10px;
  background: #e9edf7;
}

.card p {
  margin: 10px 0 0;
  overflow-wrap: anywhere;
}

.pagination {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 12px;
  margin-top: 22px;
}

.pagination button {
  padding: 8px 12px;
  border: 1px solid #ccd3e0;
  border-radius: 8px;
  background: white;
  color: #315efb;
  cursor: pointer;
}

.pagination button:disabled {
  color: #98a2b3;
  cursor: not-allowed;
}

@media (max-width: 640px) {
  header {
    height: auto;
    padding: 14px 0;
    gap: 12px;
    flex-wrap: wrap;
  }

  nav {
    gap: 12px;
    flex-wrap: wrap;
  }
}
</style>

