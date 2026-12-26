import { RootProvider } from 'fumadocs-ui/provider/next';
import { basePath } from '@/lib/site';
import { VersionBar } from '@/lib/version-bar';
import { findVersion, label, latest, versions } from '@/lib/versions';

type Props = { params: Promise<{ version: string }>; children: React.ReactNode };

export const dynamicParams = false;

export const generateStaticParams = () => versions.map(({ folder }) => ({ version: folder }));

// Search engines get the latest version only.
export async function generateMetadata({ params }: Props) {
  return (await params).version === latest.folder ? {} : { robots: { index: false } };
}

export default async function VersionLayout({ params, children }: Props) {
  const version = findVersion((await params).version);
  return (
    <RootProvider search={{ options: { type: 'static', api: `${basePath}/${version.folder}/search-index.json` } }}>
      <VersionBar
        here={version.folder}
        latest={{ folder: latest.folder, version: latest.version }}
        versions={versions.map((item) => ({ folder: item.folder, label: label(item) }))}
        draft={version.draft}
      />
      {children}
    </RootProvider>
  );
}
