import type { MetadataRoute } from 'next';
import { canonicalUrl } from '@/lib/site';
import { sourceOf } from '@/lib/source';
import { latest } from '@/lib/versions';

export const dynamic = 'force-static';

export default function sitemap(): MetadataRoute.Sitemap {
  return sourceOf(latest).getPages().map(({ url }) => ({ url: canonicalUrl(url) }));
}
