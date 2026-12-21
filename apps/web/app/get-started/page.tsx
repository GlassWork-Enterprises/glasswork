import { redirect } from 'next/navigation';

export default function GetStarted() {
  const cloudBase = (process.env.NEXT_PUBLIC_CLOUD_API_BASE || 'https://api.glasswork.app').replace(/\/$/, '');
  redirect(`${cloudBase}/auth/web-start?plan=free` as never);
}
