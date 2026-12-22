# GlassWork Web

Public site for `glasswork.app`.

## Stack

- Next.js 15 App Router
- Tailwind CSS
- Server-side platform detection from `User-Agent`
- GitHub Releases lookup cached for 10 minutes

## Local Development

```bash
cd apps/web
corepack pnpm install
corepack pnpm dev
```

## Release Honesty

The download UI must not fabricate direct asset URLs. The site links the newest published release that has a Mac installer, pre-releases included. If GitHub has none, or cannot be reached, the site should point users to release status rather than linking to a dead direct download.

Canonical releases live at:

https://github.com/GlassWork-Enterprises/glasswork/releases

## Deploy

Deploy on Vercel with the root directory set to `apps/web/`.
The committed `apps/web/vercel.json` pins the install/build commands for that
setup, while the repo-root `vercel.json` supports deployments whose Vercel
root directory is left at the monorepo root.

## License

This first-party source is licensed under Apache-2.0; see the repository-root `LICENSE` and `LICENSE.APACHE` files.
