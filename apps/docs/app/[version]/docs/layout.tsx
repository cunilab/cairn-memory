import { DocsLayout } from 'fumadocs-ui/layouts/docs';
import { navigation } from '@/lib/navigation';
import { sourceOf } from '@/lib/source';
import { findVersion } from '@/lib/versions';

export default async function Layout({ params, children }: { params: Promise<{ version: string }>; children: React.ReactNode }) {
  const version = findVersion((await params).version);
  const tree = sourceOf(version).getPageTree();
  const frame = navigation(version);
  // The menu lists these pages already.
  const listed = new Set(tree.children.flatMap((item) => (item.type === 'page' ? [`${item.url.replace(/\/$/, '')}/`] : [])));
  const links = frame.links!.filter((link) => !('url' in link && listed.has(link.url!)));
  return <DocsLayout tree={tree} tabs={false} {...frame} links={links}>{children}</DocsLayout>;
}
