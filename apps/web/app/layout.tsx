import type { Metadata, Viewport } from 'next';
import './globals.css';

export const metadata: Metadata = {
  title: 'GlassWork',
  description:
    'GlassWork is your AI coworker for knowledge work.',
  metadataBase: new URL('https://www.glasswork.app'),
  alternates: {
    canonical: 'https://www.glasswork.app',
  },
  openGraph: {
    title: 'GlassWork',
    description:
      'GlassWork is your AI coworker for knowledge work.',
    type: 'website',
    url: 'https://www.glasswork.app',
  },
  twitter: {
    card: 'summary_large_image',
    title: 'GlassWork',
    description: 'GlassWork is your AI coworker for knowledge work.',
  },
};

export const viewport: Viewport = {
  themeColor: '#0a0a0f',
  colorScheme: 'dark',
};

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en">
      <body className="min-h-screen bg-background text-foreground antialiased">{children}</body>
    </html>
  );
}
