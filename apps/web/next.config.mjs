/** @type {import('next').NextConfig} */
const nextConfig = {
  reactStrictMode: true,
  eslint: {
    ignoreDuringBuilds: true,
  },
  // The site is static-friendly: every page is RSC and the only dynamic
  // bit is reading the User-Agent header / GitHub Release JSON. We let
  // Next.js do its default SSR + ISR; no need for output: 'export'.
  typedRoutes: true,
};

export default nextConfig;
