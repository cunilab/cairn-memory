import { Callout } from 'fumadocs-ui/components/callout';
import { draft } from './site';

export function DraftNote() {
  return (
    <Callout type="warn" title={`Draft for ${draft}`}>
      Cairn {draft} is planned and not built. Nothing marked as planned works yet. To use Cairn today, choose the
      latest version.
    </Callout>
  );
}
