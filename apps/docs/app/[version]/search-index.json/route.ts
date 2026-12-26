import { createFromSource } from 'fumadocs-core/search/server';
import { sourceOf } from '@/lib/source';
import { findVersion, versions } from '@/lib/versions';

export const dynamic = 'force-static';
export const dynamicParams = false;

export const generateStaticParams = () => versions.map(({ folder }) => ({ version: folder }));

export async function GET(_: Request, { params }: { params: Promise<{ version: string }> }) {
  return createFromSource(sourceOf(findVersion((await params).version))).staticGET();
}
