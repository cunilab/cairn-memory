import { DocsLayout } from 'fumadocs-ui/layouts/docs';
import { navigation } from '@/lib/navigation';
import { sourceOf } from '@/lib/source';
import { findVersion } from '@/lib/versions';

export default async function Layout({ params, children }: { params: Promise<{ version: string }>; children: React.ReactNode }) {
  const version = findVersion((await params).version);
  return <DocsLayout tree={sourceOf(version).getPageTree()} tabs={false} {...navigation(version)}>{children}</DocsLayout>;
}
