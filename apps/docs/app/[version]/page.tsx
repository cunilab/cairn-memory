import { HomeLayout } from 'fumadocs-ui/layouts/home';
import Link from 'next/link';
import { navigation } from '@/lib/navigation';
import { components } from '@/lib/mdx';
import { canonicalUrl } from '@/lib/site';
import { DraftNote } from '@/lib/draft-note';
import { sourceOf } from '@/lib/source';
import { findVersion } from '@/lib/versions';

type Props = { params: Promise<{ version: string }> };

export async function generateMetadata({ params }: Props) {
  return { alternates: { canonical: canonicalUrl(`/${(await params).version}/`) } };
}

export default async function Home({ params }: Props) {
  const version = findVersion((await params).version);
  const { actions, example } = version.home;
  const page = sourceOf(version).getPage([])!;
  const Content = page.data.body;
  const titleId = page.data.toc.find(({ depth }) => depth === 1)?.url.slice(1);

  return (
    <>
      <a href="#nd-page" className="not-focus-visible:sr-only fixed start-2 top-2 z-50 rounded-lg bg-fd-background px-3 py-2 shadow-lg">Skip to content</a>
      <HomeLayout {...navigation(version)}>
        <div id="nd-page" tabIndex={-1}>
          <section className="home-hero" aria-labelledby={titleId}>
            <div className={`mx-auto grid w-full max-w-6xl gap-10 px-5 sm:px-10 ${example ? 'py-12 sm:py-20 lg:grid-cols-[1.28fr_0.72fr] lg:items-center' : 'py-10 sm:py-12'}`}>
              <div>
                <h1 id={titleId} className={`${example ? 'max-w-xl' : 'max-w-4xl'} text-[clamp(2.6rem,5.6vw,4.25rem)] leading-[1.04] font-semibold tracking-[-0.06em]`}>{page.data.title}</h1>
                <p className={`mt-5 text-lg leading-relaxed text-fd-muted-foreground ${example ? 'max-w-lg' : 'max-w-2xl'}`}>{page.data.description}</p>
                <div className="mt-7 flex flex-wrap items-center gap-x-6 gap-y-3 text-sm font-semibold">
                  {actions.map(({ text, path }, index) => (
                    <Link key={path} href={`/${version.folder}/docs/${path}/`} className={index === 0
                      ? 'inline-flex min-h-11 items-center rounded-lg bg-(--hero-amber) px-5 text-[#231605] hover:brightness-95'
                      : 'inline-flex min-h-11 items-center text-fd-primary hover:underline'}>{text}</Link>
                  ))}
                </div>
              </div>
              {example && (
                <figure className="home-example p-4 sm:p-6">
                  <figcaption className="border-b border-fd-border pb-3 text-sm font-semibold">{example.title}</figcaption>
                  <dl className="mt-4 grid gap-3 text-sm leading-relaxed">
                    <div className="px-3">
                      <dt>Session 1 · Save</dt>
                      <dd>“{example.save}”</dd>
                    </div>
                    <div className="home-example-recall px-3 py-3">
                      <dt>Session 2 · Recall</dt>
                      <dd>{example.recall}</dd>
                    </div>
                  </dl>
                </figure>
              )}
            </div>
          </section>
          <div className="mx-auto w-full max-w-6xl px-5 sm:px-10">
            {version.pictures ? (
              <div className="docs-copy pictures prose max-w-none py-10">
                <DraftNote version={version} path={page.path} />
                <Content components={components(version, page)} />
              </div>
            ) : <Content components={components(version, page)} />}
          </div>
        </div>
      </HomeLayout>
    </>
  );
}
