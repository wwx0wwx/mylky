export function useApiBase(): string {
  const config = useRuntimeConfig()
  return import.meta.server
    ? config.serverApiBase
    : config.public.apiBase
}
