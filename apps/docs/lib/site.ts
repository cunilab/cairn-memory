export const basePath = process.env.NEXT_PUBLIC_BASE_PATH ?? '/cairn-memory';
/** The folder of the pages in this build, and the planned version if they are a draft. */
export const content = process.env.NEXT_PUBLIC_DOCS_CONTENT ?? 'content';
export const draft = process.env.NEXT_PUBLIC_DOCS_DRAFT ?? '';
export const origin = process.env.NEXT_PUBLIC_SITE_ORIGIN ?? 'https://cunilab.github.io';
export const repository = 'https://github.com/cunilab/cairn-memory';

export function canonicalUrl(path: string) {
  return `${origin}${basePath}${path.endsWith('/') ? path : path + '/'}`;
}
