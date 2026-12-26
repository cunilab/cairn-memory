import type { BaseLayoutProps } from 'fumadocs-ui/layouts/shared';
import { basePath, draft, repository } from './site';

export const navigation = {
  nav: {
    url: '/',
    title: (
      <span className="flex items-center gap-2.5 font-semibold">
        <img src={`${basePath}/cairn-logo.svg`} alt="" width={28} height={28} />
        Cairn Memory
      </span>
    ),
  },
  links: draft ? [
    { text: 'Quickstart', url: '/docs/start/' },
    { text: 'Fix a problem', url: '/docs/fix/' },
    { text: 'Commands', url: '/docs/commands/' },
    { text: 'GitHub', url: repository, external: true },
  ] : [
    { text: 'Users', url: '/docs/users/', active: 'nested-url' },
    { text: 'Technical', url: '/docs/technical/', active: 'nested-url' },
    { text: 'Glossary', url: '/docs/glossary/' },
    { text: 'GitHub', url: repository, external: true },
  ],
} satisfies BaseLayoutProps;
