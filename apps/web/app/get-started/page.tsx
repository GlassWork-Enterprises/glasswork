import { redirect } from 'next/navigation';

// The cloud sign-up this page opened is off at launch.
export default function GetStarted() {
  redirect('/');
}
