import { Callout } from 'fumadocs-ui/components/callout';
import type { Version } from './versions';

/** On every page of a draft: what isn't true yet. */
export function DraftNote({ version: { version, draft, describes, stays }, path }: { version: Version; path: string }) {
  if (!draft) return null;
  if (describes?.paths.some((start) => path.startsWith(start))) {
    return (
      <Callout type="warn" title={`This page describes Cairn ${describes.version}`}>
        The pull request that changes this part for {version} updates this page.
      </Callout>
    );
  }
  if (stays?.some((start) => path.startsWith(start))) {
    return <Callout title={`True today, and for ${version}`}>This page doesn’t describe planned work.</Callout>;
  }
  return (
    <Callout type="warn" title={`Draft for ${version}`}>
      Cairn {version} is planned and not built. Nothing marked as planned works yet. To use Cairn today, choose the
      latest version.
    </Callout>
  );
}
