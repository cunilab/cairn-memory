import posix from 'node:path/posix';
import Link from 'next/link';
import { useId, type ComponentProps, type ReactNode } from 'react';
import defaultComponents from 'fumadocs-ui/mdx';
import { CodeBlock, Pre } from 'fumadocs-ui/components/codeblock';
import { Tab, Tabs } from 'fumadocs-ui/components/tabs';
import { Steps, Step } from 'fumadocs-ui/components/steps';
import type { MDXComponents } from 'mdx/types';
import { render } from 'pele';
import { sourceOf, type Source } from './source';
import { StepThrough } from './step-through';
import { isReleased, type Version } from './versions';
import { basePath, repository } from './site';
import { DiagramViewer } from './diagram-viewer';

function Mermaid({ chart, maxWidth }: { chart: string; maxWidth?: number }) {
  const id = useId();
  const label = /^\s*accTitle: (.+)$/m.exec(chart)?.[1] ?? 'Diagram';
  const settings = { fontSize: 18, padding: 12 };
  const wide = render(chart, { ...settings, idPrefix: id, maxWidth });
  const narrow = wide.width > 280
    ? render(chart, { ...settings, idPrefix: `${id}-small`, maxWidth: 280 })
    : undefined;
  return <DiagramViewer label={label} wide={{ svg: wide.svg, width: wide.width }} narrow={
    narrow && narrow.width < wide.width ? { svg: narrow.svg, width: narrow.width } : undefined
  } />;
}

/** A planned command is dashed and has no Copy button, so nobody runs one that doesn't exist. */
const planned = (title: unknown) => typeof title === 'string' && title.startsWith('Planned');

function Code({ children, ...props }: ComponentProps<typeof CodeBlock>) {
  const soon = planned(props.title);
  return <CodeBlock {...props} allowCopy={!soon} className={soon ? 'planned' : undefined}><Pre>{children}</Pre></CodeBlock>;
}

function Term({ title, children }: { title: string; children: ReactNode }) {
  return <Code title={title}><code className="block px-4">{children}</code></Code>;
}

export function components(version: Version, page: NonNullable<ReturnType<Source['getPage']>>): MDXComponents {
  const root = `apps/docs/content/v${version.version}`;
  const link = ({ href, children, ...props }: ComponentProps<'a'>) => {
    if (!href || /^(?:[a-z]+:|#|\/\/)/i.test(href)) {
      return <a href={href} {...props}>{children}</a>;
    }

    const [target, fragment] = href.split('#', 2);
    const suffix = fragment ? `#${fragment}` : '';
    const path = posix.normalize(posix.join(posix.dirname(page.path), target));
    const linked = sourceOf(version).getPages().find((candidate) => candidate.path === path);
    if (linked) return <Link href={linked.url + suffix} {...props}>{children}</Link>;

    const file = posix.normalize(posix.join(root, path));
    if (file.startsWith(`${root}/examples/`)) {
      return <a href={`${basePath}/${version.folder}/${file.slice(root.length + 1)}${suffix}`} {...props}>{children}</a>;
    }

    return <a href={`${repository}/blob/${isReleased(version) ? `v${version.version}` : 'main'}/${file}${suffix}`} {...props}>{children}</a>;
  };

  return {
    ...defaultComponents,
    Mermaid,
    Steps,
    Step,
    Tab,
    Tabs,
    // Keep headings in source for GitHub. Layouts render the page title.
    h1: () => null,
    a: link,
    // For pictures: HTML in a page doesn't get the components above.
    Go: link,
    ...(version.pictures && {
      pre: Code,
      // The text column. A wider picture is cut at the right until somebody drags it.
      Mermaid: ({ chart }: { chart: string }) => <Mermaid chart={chart} maxWidth={656} />,
    }),
    Pair: ({ children }) => <div className="pair">{children}</div>,
    StepThrough,
    Term,
  };
}
