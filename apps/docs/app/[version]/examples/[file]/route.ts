import { examples, findVersion, readExample, versions } from '@/lib/versions';

export const dynamic = 'force-static';
export const dynamicParams = false;

export const generateStaticParams = () =>
  versions.flatMap((version) => examples(version).map((file) => ({ version: version.folder, file })));

export async function GET(_: Request, { params }: { params: Promise<{ version: string; file: string }> }) {
  const { version, file } = await params;
  return new Response(readExample(findVersion(version), file));
}
