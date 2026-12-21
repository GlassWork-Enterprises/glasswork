import Link from 'next/link';
import Image from 'next/image';

export function Header() {
  return (
    <header className="sticky top-0 z-40 bg-background/90 backdrop-blur">
      <div className="mx-auto flex h-16 max-w-page items-center px-5 sm:px-6">
        <Link href="/" className="flex items-center gap-2.5">
          <Image
            src="/logo.png?v=20260729"
            alt="GlassWork"
            width={32}
            height={32}
            priority
            className="rounded-md"
          />
          <span className="text-base font-semibold">GlassWork</span>
        </Link>
      </div>
    </header>
  );
}
