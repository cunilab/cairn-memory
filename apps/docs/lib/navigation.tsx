import type { BaseLayoutProps } from 'fumadocs-ui/layouts/shared';
import { basePath, repository } from './site';
import type { Version } from './versions';

export const navigation = ({ folder, nav }: Version): BaseLayoutProps => ({
  nav: {
    url: `/${folder}/`,
    title: (
      <span className="flex items-center gap-2.5 font-semibold">
        <img src={`${basePath}/cairn-logo.svg`} alt="" width={28} height={28} />
        Cairn Memory
      </span>
    ),
  },
  links: [
    ...nav.map(({ text, path }) => ({ text, url: `/${folder}/docs/${path}/`, active: 'nested-url' as const })),
    { text: 'GitHub', url: repository, external: true },
  ],
});
