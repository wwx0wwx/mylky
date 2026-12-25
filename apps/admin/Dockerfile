FROM node:22-alpine AS build
WORKDIR /app
RUN corepack enable && corepack prepare pnpm@9.15.9 --activate
COPY package.json pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY . .
RUN pnpm build

FROM nginx:1.27-alpine
ENV ONEIMG_CORE_URL=http://core:18090 \
    ONEIMG_ADMIN_LISTEN_PORT=80 \
    ONEIMG_ADMIN_ROOT=/usr/share/nginx/html
COPY --from=build /app/dist /usr/share/nginx/html
COPY nginx/default.conf.template /etc/nginx/templates/default.conf.template
EXPOSE 80

