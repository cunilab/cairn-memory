import { sourceOf } from '@/lib/source';
import { versions } from '@/lib/versions';

export const dynamic = 'force-static';

/** The pages of each version, so the version list can open the same page elsewhere. */
export const GET = () => Response.json(Object.fromEntries(versions.map((version) => [
  version.folder,
  sourceOf(version).getPages().map(({ slugs }) => (slugs.length ? `docs/${slugs.join('/')}/` : '')),
])));
