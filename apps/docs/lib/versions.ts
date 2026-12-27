import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

/** The content/v<version>/version.json file: what the frame around the pages shows for this version. */
type Settings = {
  nav: { text: string; path: string }[];
  home: {
    actions: { text: string; path: string }[];
    example?: { title: string; save: string; recall: string };
  };
  /** Pages with pictures from app/pictures.css. */
  pictures?: boolean;
  /** True until the code of this version exists. */
  draft?: boolean;
  /** Pages of a draft that still describe an earlier version, by the start of their path. */
  describes?: { version: string; paths: string[] };
  /** Pages of a draft that are true today and stay so, by the start of their path. */
  stays?: string[];
};

export type Version = Settings & { version: string; folder: string };

export const contentPath = join(process.cwd(), 'content');

const order = (version: string) => version.split('.').reduce((sum, part) => sum * 1000 + Number(part), 0);

/** Every folder in content/, newest first. */
export const versions: Version[] = readdirSync(contentPath)
  .filter((name) => /^v\d+\.\d+\.\d+$/.test(name))
  .map((name) => ({
    ...(JSON.parse(readFileSync(join(contentPath, name, 'version.json'), 'utf8')) as Settings),
    version: name.slice(1),
    // Next.js takes a last address part with a dot for a file and leaves out the closing slash.
    folder: name.replaceAll('.', '-'),
  }))
  .sort((a, b) => order(b.version) - order(a.version));

/** The newest release. The publishing workflow gives its tag. Without one, it is the newest version that isn't a draft. */
export const latest = (() => {
  const tag = process.env.DOCS_LATEST?.replace(/^v/, '');
  const found = versions.find(({ version, draft }) => (tag ? version === tag : !draft));
  if (!found) throw new Error(`No docs for ${tag ?? 'any release'} in apps/docs/content. Run scripts/new_docs_version.py`);
  return found;
})();

export const isReleased = ({ version }: Version) => order(version) <= order(latest.version);
export const released = versions.filter(isReleased);
export const label = (version: Version) =>
  version.version + (version === latest ? ' (latest)' : version.draft ? ' (draft)' : isReleased(version) ? '' : ' (not released yet)');

export function findVersion(folder: string) {
  const version = versions.find((candidate) => candidate.folder === folder);
  if (!version) throw new Error(`Unknown docs version: ${folder}`);
  return version;
}

/** Files for download, such as sample settings. */
export function examples({ version }: Version) {
  const path = join(contentPath, `v${version}`, 'examples');
  return existsSync(path) ? readdirSync(path) : [];
}

export const readExample = ({ version }: Version, file: string) =>
  readFileSync(join(contentPath, `v${version}`, 'examples', file));
