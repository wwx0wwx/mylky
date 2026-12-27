import { readFileSync, writeFileSync } from 'node:fs'

const cargoManifest = readFileSync(new URL('../Cargo.toml', import.meta.url), 'utf8')
const appVersion = cargoManifest.match(/^version = "([^"]+)"/m)?.[1]
if (!appVersion) throw new Error('Unable to read the workspace package version')

const source = readFileSync(new URL('../contracts/routes.csv', import.meta.url), 'utf8')
const rows = source
  .trim()
  .split(/\r?\n/)
  .slice(1)
  .map((line) => {
    const [method, path, owner, status, ...notes] = line.split(',')
    return { method: method.toLowerCase(), path, owner, status, notes: notes.join(',') }
  })

const paths = new Map()
for (const row of rows) {
  if (!paths.has(row.path)) paths.set(row.path, [])
  paths.get(row.path).push(row)
}

const quote = (value) => JSON.stringify(value ?? '')
const operationId = (row) => {
  const clean = row.path
    .replace(/^\/+/, '')
    .replace(/[{}]/g, '')
    .replace(/[^a-zA-Z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '')
  return row.method + '_' + (clean || 'root')
}
const tagFor = (path) => {
  if (path.startsWith('/internal/v1/admin')) return 'Admin'
  if (path.startsWith('/api/v1')) return 'Legacy V1'
  if (path.startsWith('/api/v3')) return 'V3'
  if (path.startsWith('/api/v2/user')) return 'User'
  if (path.startsWith('/api/v2')) return 'Public V2'
  if (path.startsWith('/uploads')) return 'Files'
  return 'System'
}
const needsAuth = (path) =>
  path.includes('/user/') ||
  path.startsWith('/internal/') ||
  path.includes('/oauth/binds') ||
  path.includes('/oauth/') && (path.endsWith('/bind') || path.endsWith('/unbind'))

const isUnlockPath = (path) =>
  /^\/api\/v2\/(?:explore\/)?(?:albums|photos)\/\{id\}\/unlock$/.test(path)
const grantProtectedPaths = new Set([
  '/api/v2/albums/{id}/photos',
  '/api/v2/explore/albums/{id}/photos',
  '/api/v2/photos/{id}',
  '/api/v2/explore/photos/{id}',
  '/api/v2/photos/{id}/likes',
  '/api/v2/photos/{id}/file',
  '/api/v2/photos/{id}/thumbnail',
  '/api/v2/photos/{id}/tags',
  '/uploads/{path}',
])
const isGrantProtected = (path) => grantProtectedPaths.has(path)
const isBinaryPath = (path) =>
  path === '/uploads/{path}' || /\/(?:file|thumbnail|download)$/.test(path)
const pathParameters = (path) =>
  [...path.matchAll(/\{([^}]+)\}/g)].map((match) => ({
    name: match[1],
    in: 'path',
    required: true,
    schema: { type: 'string' },
  }))
const jsonContent = (schema) => ({ 'application/json': { schema } })
const binaryContent = () => Object.fromEntries(
  ['image/png', 'image/jpeg', 'image/gif', 'image/webp'].map((mime) => [
    mime,
    { schema: { type: 'string', format: 'binary' } },
  ]),
)

const operationFor = (row, path) => {
  const operation = {
    operationId: operationId(row),
    summary: row.notes || row.method.toUpperCase() + ' ' + path,
    tags: [tagFor(path)],
  }
  const parameters = pathParameters(path)
  if (isGrantProtected(path)) {
    parameters.push({
      name: 'X-Album-Grant',
      in: 'header',
      required: false,
      description: 'Required for a password-protected album unless authenticated as its owner or an administrator.',
      schema: { type: 'string', pattern: '^[0-9a-fA-F]{64}$' },
    })
  }
  if (parameters.length) operation.parameters = parameters
  if (needsAuth(path)) {
    operation.security = [{ bearerAuth: [] }, { cookieAuth: [] }]
  } else if (isGrantProtected(path)) {
    operation.security = [
      { bearerAuth: [] },
      { cookieAuth: [] },
      { albumGrantAuth: [] },
      {},
    ]
  }
  if (isUnlockPath(path)) {
    operation.requestBody = {
      required: true,
      content: jsonContent({ $ref: '#/components/schemas/AlbumPasswordRequest' }),
    }
  } else if (['post', 'put', 'patch'].includes(row.method)) {
    operation.requestBody = { required: false, content: {} }
    if (path.includes('upload') || path.includes('/photos/upload')) {
      operation.requestBody.content['multipart/form-data'] = {
        schema: {
          type: 'object',
          properties: { file: { type: 'string', format: 'binary' } },
        },
      }
    } else {
      operation.requestBody.content['application/json'] = {
        schema: { type: 'object', additionalProperties: true },
      }
    }
  }
  if (path === '/uploads/{path}') operation['x-source-path'] = '/uploads/{*path}'
  const unlock = isUnlockPath(path)
  const binary = isBinaryPath(path) && row.method === 'get'
  operation.responses = {
    '200': {
      description: unlock ? 'Album unlocked' : 'Successful response',
      content: unlock
        ? jsonContent({ $ref: '#/components/schemas/AlbumUnlockResponse' })
        : binary
          ? binaryContent()
          : jsonContent({ $ref: '#/components/schemas/Envelope' }),
    },
    '400': {
      description: unlock
        ? 'Missing or incorrect album password'
        : isGrantProtected(path)
          ? 'Missing, invalid, or expired album grant'
          : 'Invalid request',
    },
    '401': { description: 'Unauthorized' },
    '404': { description: 'Not found' },
  }
  return operation
}

const documentPaths = {}
for (const [path, operations] of paths) {
  documentPaths[path] = {}
  for (const row of operations) documentPaths[path][row.method] = operationFor(row, path)
}

const document = {
  openapi: '3.1.0',
  info: {
    title: 'OneimgPro API',
    version: appVersion,
    description: 'Generated from contracts/routes.csv. Do not edit this file by hand.',
  },
  servers: [{ url: 'http://127.0.0.1:18090' }],
  tags: [
    { name: 'System' },
    { name: 'Public V2' },
    { name: 'User' },
    { name: 'Admin' },
    { name: 'Legacy V1' },
    { name: 'V3' },
    { name: 'Files' },
  ],
  paths: documentPaths,
  components: {
    securitySchemes: {
      bearerAuth: { type: 'http', scheme: 'bearer' },
      cookieAuth: { type: 'apiKey', in: 'cookie', name: 'oneimg_session' },
      albumGrantAuth: {
        type: 'apiKey',
        in: 'header',
        name: 'X-Album-Grant',
        description: 'Short-lived grant returned by an album or photo unlock endpoint.',
      },
    },
    schemas: {
      Envelope: { type: 'object', additionalProperties: true },
      AlbumPasswordRequest: {
        type: 'object',
        additionalProperties: false,
        required: ['password'],
        properties: {
          password: { type: 'string', minLength: 1, writeOnly: true },
        },
      },
      AlbumGrantResponse: {
        type: 'object',
        additionalProperties: false,
        required: ['token', 'expires_at'],
        properties: {
          token: { type: 'string', pattern: '^[0-9a-f]{64}$' },
          expires_at: { type: 'string', format: 'date-time' },
        },
      },
      AlbumUnlockResponse: {
        type: 'object',
        additionalProperties: false,
        required: ['album_id', 'unlocked', 'grant'],
        properties: {
          album_id: { type: 'string' },
          unlocked: { type: 'boolean', enum: [true] },
          grant: { $ref: '#/components/schemas/AlbumGrantResponse' },
        },
      },
    },
  },
}

const isContainer = (value) => value !== null && typeof value === 'object'
const yamlKey = (key) => /^[A-Za-z_][A-Za-z0-9_-]*$/.test(key) ? key : quote(key)
const yamlScalar = (value) => {
  if (typeof value === 'string') return quote(value)
  if (value === null) return 'null'
  return String(value)
}
const emptyContainer = (value) =>
  Array.isArray(value) ? value.length === 0 : Object.keys(value).length === 0

function appendYamlEntry(key, value, indent, output) {
  const padding = ' '.repeat(indent)
  if (!isContainer(value)) {
    output.push(padding + yamlKey(key) + ': ' + yamlScalar(value))
    return
  }
  if (emptyContainer(value)) {
    output.push(padding + yamlKey(key) + ': ' + (Array.isArray(value) ? '[]' : '{}'))
    return
  }
  output.push(padding + yamlKey(key) + ':')
  appendYaml(value, indent + 2, output)
}

function appendYaml(value, indent, output) {
  const padding = ' '.repeat(indent)
  if (!isContainer(value)) {
    output.push(padding + yamlScalar(value))
    return
  }
  if (!Array.isArray(value)) {
    for (const [key, child] of Object.entries(value)) {
      appendYamlEntry(key, child, indent, output)
    }
    return
  }
  for (const item of value) {
    if (!isContainer(item)) {
      output.push(padding + '- ' + yamlScalar(item))
      continue
    }
    const entries = Object.entries(item)
    if (!entries.length) {
      output.push(padding + '- {}')
      continue
    }
    const [firstKey, firstValue] = entries[0]
    if (!isContainer(firstValue)) {
      output.push(padding + '- ' + yamlKey(firstKey) + ': ' + yamlScalar(firstValue))
    } else if (emptyContainer(firstValue)) {
      output.push(padding + '- ' + yamlKey(firstKey) + ': ' + (Array.isArray(firstValue) ? '[]' : '{}'))
    } else {
      output.push(padding + '- ' + yamlKey(firstKey) + ':')
      appendYaml(firstValue, indent + 4, output)
    }
    for (const [key, child] of entries.slice(1)) {
      appendYamlEntry(key, child, indent + 2, output)
    }
  }
}

const yamlLines = []
appendYaml(document, 0, yamlLines)
writeFileSync(new URL('../contracts/openapi.yaml', import.meta.url), yamlLines.join('\n') + '\n')
writeFileSync(
  new URL('../contracts/openapi.json', import.meta.url),
  JSON.stringify(document, null, 2) + '\n',
)
console.log('Generated OpenAPI for ' + paths.size + ' paths and ' + rows.length + ' operations.')
