import { RootProvider } from 'fumadocs-ui/provider/next';
import { repository } from '@/lib/site';
import { VersionBar } from '@/lib/version-bar';
import { label, latest, versions } from '@/lib/versions';

export const metadata = { title: 'Older releases', robots: { index: false } };

const older = ['0.1.10', '0.1.9', '0.1.8', '0.1.7', '0.1.6', '0.1.5', '0.1.4', '0.1.3', '0.1.2', '0.1.0'];

export default function Older() {
  return (
    <RootProvider search={{ enabled: false }}>
      <VersionBar
        here="older"
        latest={{ folder: latest.folder, version: latest.version }}
        versions={versions.map((item) => ({ folder: item.folder, label: label(item) }))}
      />
      <main className="version-page">
        <h1 className="docs-title font-semibold">Older releases</h1>
        <p>Releases before {versions.at(-1)!.version} had no docs site. Their docs are files on GitHub:</p>
        <ul>{older.map((version) => <li key={version}><a href={`${repository}/tree/v${version}/docs`}>Cairn {version}</a></li>)}</ul>
      </main>
    </RootProvider>
  );
}
