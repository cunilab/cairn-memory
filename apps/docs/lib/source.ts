import { loader } from 'fumadocs-core/source';
import { docs } from '@/.source/server';
import { versions, type Version } from './versions';

const all = docs.toFumadocsSource();

/** One source for each version, so its menu, links and search hold that version only. */
function load({ version, folder }: Version) {
  const root = `v${version}/`;
  return loader({
    baseUrl: `/${folder}/docs`,
    url: (slugs) => (slugs.length ? `/${folder}/docs/${slugs.join('/')}/` : `/${folder}/`),
    source: {
      ...all,
      files: all.files
        .filter(({ path }) => path.startsWith(root))
        .map((file) => ({ ...file, path: file.path.slice(root.length) })),
    } as typeof all,
  });
}

export type Source = ReturnType<typeof load>;

const sources = new Map(versions.map((version) => [version.version, load(version)]));

export const sourceOf = ({ version }: Version) => sources.get(version)!;
