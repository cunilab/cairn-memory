'use client';

import { usePathname } from 'next/navigation';
import { useEffect, useState } from 'react';
import { basePath } from './site';

type Index = Record<string, string[]>;
type Props = {
  here: string;
  latest: { folder: string; version: string };
  versions: { folder: string; label: string }[];
  draft?: boolean;
};

/** The list on top of every page. It opens the same page in another version, else the closest one above it. */
export function VersionBar({ here, latest, versions, draft }: Props) {
  const pathname = usePathname();
  const [pages, setPages] = useState<Index>({});

  useEffect(() => {
    fetch(`${basePath}/versions.json`).then((reply) => reply.json()).then(setPages, () => {});
  }, []);

  function address(folder: string) {
    let route = pathname.slice(here.length + 2);
    if (route && !route.endsWith('/')) route += '/';
    while (route && !pages[folder]?.includes(route)) route = route.replace(/[^/]*\/$/, '');
    return `${basePath}/${folder}/${route}`;
  }

  return (
    <nav className="version-bar" aria-label="Version">
      <label>
        Version{' '}
        <select value={versions.some(({ folder }) => folder === here) ? here : ''} onChange={(event) => location.assign(event.target.value ? address(event.target.value) : `${basePath}/older/`)}>
          {versions.map(({ folder, label }) => <option key={folder} value={folder}>{label}</option>)}
          <option value="">Older releases</option>
        </select>
      </label>
      {here !== latest.folder && (
        <a href={address(latest.folder)}>{draft ? `Not built yet. Read ${latest.version}` : `Read the docs for ${latest.version}`}</a>
      )}
    </nav>
  );
}
