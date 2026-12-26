import { Redirect, redirectMetadata } from '@/lib/redirect';
import { sourceOf } from '@/lib/source';
import { released } from '@/lib/versions';

type Props = { params: Promise<{ slug: string[] }> };

export const dynamicParams = false;

// Addresses from before the versions: each opens the newest release that has the page, never a draft.
const targets = new Map<string, string>();
for (const version of released) {
  for (const { slugs, url } of sourceOf(version).getPages()) {
    const route = slugs.join('/');
    if (route && !targets.has(route)) targets.set(route, url);
  }
}

export const generateStaticParams = () => [...targets.keys()].map((route) => ({ slug: route.split('/') }));

const target = async ({ params }: Props) => targets.get((await params).slug.join('/'))!;

export const generateMetadata = async (props: Props) => redirectMetadata(await target(props));

export default async function OldAddress(props: Props) {
  return <Redirect path={await target(props)} />;
}
