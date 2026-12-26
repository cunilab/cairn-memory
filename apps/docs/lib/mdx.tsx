import posix from 'node:path/posix';
import Link from 'next/link';
import { useId, type ComponentProps, type ReactNode } from 'react';
import defaultComponents from 'fumadocs-ui/mdx';
import { CodeBlock, Pre } from 'fumadocs-ui/components/codeblock';
import { Tab, Tabs } from 'fumadocs-ui/components/tabs';
import { Steps, Step } from 'fumadocs-ui/components/steps';
import type { MDXComponents } from 'mdx/types';
import { render } from 'pele';
import { source } from './source';
import { basePath, content, draft, repository } from './site';
import { StepThrough } from './step-through';
import { DiagramViewer } from './diagram-viewer';

function Mermaid({ chart }: { chart: string }) {
  const id = useId();
  const label = /^\s*accTitle: (.+)$/m.exec(chart)?.[1] ?? 'Diagram';
  const settings = { fontSize: 18, padding: 12 };
  const wide = render(chart, { ...settings, idPrefix: id });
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

function Term({ planned: soon, children }: { planned?: boolean; children: ReactNode }) {
  const title = soon ? 'Planned for 0.2.0. Doesn’t work yet' : 'Works today';
  return <Code title={title}><code className="block px-4">{children}</code></Code>;
}

export function components(page: NonNullable<ReturnType<typeof source.getPage>>): MDXComponents {
  const link = ({ href, children, ...props }: ComponentProps<'a'>) => {
    if (!href || /^(?:[a-z]+:|#|\/\/)/i.test(href)) {
      return <a href={href} {...props}>{children}</a>;
    }

    const [target, fragment] = href.split('#', 2);
    const suffix = fragment ? `#${fragment}` : '';
    const path = posix.normalize(posix.join(posix.dirname(page.path), target));
    const linked = source.getPages().find((candidate) => candidate.path === path);
    if (linked) return <Link href={linked.url + suffix} {...props}>{children}</Link>;

    const file = posix.normalize(posix.join('apps/docs', content, path));
    if (file.startsWith('apps/docs/public/')) {
      return <a href={`${basePath}/${file.slice('apps/docs/public/'.length)}${suffix}`} {...props}>{children}</a>;
    }

    return <a href={`${repository}/blob/main/${file}${suffix}`} {...props}>{children}</a>;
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
    // For pictures in the draft: HTML in a page doesn't get the components above.
    Go: link,
    ...(draft && { pre: Code }),
    Pair: ({ children }) => <div className="pair">{children}</div>,
    StepThrough,
    Term,
  };
}
