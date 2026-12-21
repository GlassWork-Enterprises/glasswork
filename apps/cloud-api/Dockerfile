FROM node:22.11-alpine AS deps
WORKDIR /repo
# Pin pnpm without Corepack so Railway builds are not blocked by stale signature keys.
RUN npm install -g pnpm@10.28.1
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY apps/cloud-api/package.json ./apps/cloud-api/package.json
COPY apps/desktop/package.json ./apps/desktop/package.json
COPY apps/web/package.json ./apps/web/package.json
COPY packages/design-system/package.json ./packages/design-system/package.json
RUN pnpm install --frozen-lockfile --filter @glasswork/cloud

FROM deps AS build
COPY apps/cloud-api ./apps/cloud-api
COPY packages/design-system ./packages/design-system
RUN pnpm --filter @glasswork/cloud build

FROM node:22.11-alpine AS runtime
WORKDIR /repo
ENV NODE_ENV=production
RUN apk add --no-cache poppler-utils tesseract-ocr
RUN npm install -g pnpm@10.28.1
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY apps/cloud-api/package.json ./apps/cloud-api/package.json
COPY apps/desktop/package.json ./apps/desktop/package.json
COPY apps/web/package.json ./apps/web/package.json
COPY packages/design-system/package.json ./packages/design-system/package.json
RUN pnpm install --prod --frozen-lockfile --filter @glasswork/cloud
COPY --from=build /repo/apps/cloud-api/dist ./apps/cloud-api/dist
WORKDIR /repo/apps/cloud-api
EXPOSE 3000
CMD ["sh", "-c", "node --enable-source-maps dist/db/migrate.js && pnpm start"]
