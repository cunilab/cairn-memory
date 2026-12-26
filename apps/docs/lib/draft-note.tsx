import { Callout } from 'fumadocs-ui/components/callout';
import type { Version } from './versions';

/** On every page of a draft: what isn't true yet. */
export function DraftNote({ version: { version, draft, describes }, path }: { version: Version; path: string }) {
  if (!draft) return null;
  return describes?.paths.some((start) => path.startsWith(start)) ? (
    <Callout type="warn" title={`This page still describes Cairn ${describes.version}`}>
      The code of {version} isn’t written yet. This page changes when it is.
    </Callout>
  ) : (
    <Callout type="warn" title={`Draft for ${version}`}>
      Cairn {version} is planned and not built. Nothing marked as planned works yet. To use Cairn today, choose the
      latest version.
    </Callout>
  );
}
