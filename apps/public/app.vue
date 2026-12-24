<template>
  <div class="shell">
    <header>
      <NuxtLink to="/">OneimgPro</NuxtLink>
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

main {
  padding: 24px 0;
}
</style>

