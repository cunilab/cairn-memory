import { createMDX } from 'fumadocs-mdx/next';

const basePath = process.env.NEXT_PUBLIC_BASE_PATH ?? '/cairn-memory';
// CAIRN_DOCS_CONTENT=draft-0.2.0 builds the draft for a planned release in place of content/.
const content = process.env.CAIRN_DOCS_CONTENT || 'content';

export default createMDX()({
  output: 'export',
  trailingSlash: true,
  basePath,
  env: {
    NEXT_PUBLIC_BASE_PATH: basePath,
    NEXT_PUBLIC_DOCS_CONTENT: content,
    NEXT_PUBLIC_DOCS_DRAFT: content.replace(/^(draft-|content$)/, ''),
  },
});
