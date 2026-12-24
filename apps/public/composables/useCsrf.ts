export function useCsrfHeaders(): Record<string, string> {
  if (typeof document === 'undefined') return {}
  const cookie = document.cookie
    .split('; ')
    .find((value) => value.startsWith('oneimg_csrf='))
  const token = cookie?.split('=')[1]
  return token ? { 'x-csrf-token': decodeURIComponent(token) } : {}
}
