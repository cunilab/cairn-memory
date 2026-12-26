import { canonicalUrl, pagePath } from './site';

export const redirectMetadata = (path: string) => ({
  title: 'Cairn Memory',
  robots: { index: false },
  alternates: { canonical: canonicalUrl(path) },
});

/** GitHub Pages has no redirect rules. The script keeps the #section, and the meta tag works without it. */
export function Redirect({ path }: { path: string }) {
  const target = pagePath(path);
  return (
    <main className="version-page">
      <meta httpEquiv="refresh" content={`1;url=${target}`} />
      <script dangerouslySetInnerHTML={{ __html: `location.replace(${JSON.stringify(target)}+location.search+location.hash)` }} />
      <p>This page is now at <a href={target}>{target}</a>.</p>
    </main>
  );
}
