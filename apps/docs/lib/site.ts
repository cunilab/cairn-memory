export const basePath = process.env.NEXT_PUBLIC_BASE_PATH ?? '/cairn-memory';
export const origin = process.env.NEXT_PUBLIC_SITE_ORIGIN ?? 'https://cunilab.github.io';
export const repository = 'https://github.com/cunilab/cairn-memory';

/** The address on this host. The loader gives page addresses without the closing slash that Pages needs. */
export const pagePath = (path: string) => `${basePath}${path.endsWith('/') ? path : path + '/'}`;

export const canonicalUrl = (path: string) => origin + pagePath(path);
