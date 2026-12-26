import { notFound } from 'next/navigation';
import { DocsBody, DocsDescription, DocsPage, DocsTitle } from 'fumadocs-ui/layouts/docs/page';
import { sourceOf } from '@/lib/source';
import { components } from '@/lib/mdx';
import { canonicalUrl } from '@/lib/site';
import { DraftNote } from '@/lib/draft-note';
import { findVersion, versions } from '@/lib/versions';

type Props = { params: Promise<{ version: string; slug: string[] }> };

export const dynamicParams = false;

export function generateStaticParams() {
  return versions.flatMap((version) => sourceOf(version).getPages()
    .filter(({ slugs }) => slugs.length > 0)
    .map(({ slugs }) => ({ version: version.folder, slug: slugs })));
}

async function find({ params }: Props) {
  const { version: folder, slug } = await params;
  const version = findVersion(folder);
  const page = sourceOf(version).getPage(slug);
  if (!page) notFound();
  return { version, page };
}

export async function generateMetadata(props: Props) {
  const { page } = await find(props);

  return {
    title: page.data.title,
    description: page.data.description,
    alternates: { canonical: canonicalUrl(page.url) },
  };
}

export default async function Article(props: Props) {
  const { version, page } = await find(props);

  const { body: Content, toc, title, description } = page.data;
  const titleId = toc.find(({ depth }) => depth === 1)?.url.slice(1);
  const headings = toc.filter(({ depth }) => depth > 1 && (page.path !== 'glossary.md' || depth === 2));
  return (
    <DocsPage
      toc={headings}
      tableOfContent={{ container: { role: 'navigation', 'aria-labelledby': 'toc-title' } }}
      tableOfContentPopover={{ container: { role: 'navigation', 'aria-label': 'On this page' } }}
    >
      <DocsTitle id={titleId} className="docs-title">{title}</DocsTitle>
      <DocsDescription className={`docs-description ${version.draft ? 'mb-0' : ''}`}>{description}</DocsDescription>
      <DraftNote version={version} path={page.path} />
      <DocsBody className={version.pictures ? 'docs-copy pictures' : 'docs-copy'}><Content components={components(version, page)} /></DocsBody>
    </DocsPage>
  );
}
