export default defineNuxtRouteMiddleware((to) => {
  if (!/^\/(albums|photos)\//.test(to.path)) return

  const query = { ...to.query }
  let changed = false
  for (const key of ['password', 'grant']) {
    if (Object.prototype.hasOwnProperty.call(query, key)) {
      delete query[key]
      changed = true
    }
  }
  if (!changed) return

  return navigateTo(
    { path: to.path, query, hash: to.hash },
    { replace: true, redirectCode: 302 },
  )
})
