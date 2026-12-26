import { Redirect, redirectMetadata } from '@/lib/redirect';
import { latest } from '@/lib/versions';

const path = `/${latest.folder}/`;

export const metadata = redirectMetadata(path);

export default function Home() {
  return <Redirect path={path} />;
}
