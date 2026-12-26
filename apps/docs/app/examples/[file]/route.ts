import { examples, latest, readExample } from '@/lib/versions';

export const dynamic = 'force-static';
export const dynamicParams = false;

// These files had an address without a version before.
export const generateStaticParams = () => examples(latest).map((file) => ({ file }));

export async function GET(_: Request, { params }: { params: Promise<{ file: string }> }) {
  return new Response(readExample(latest, (await params).file));
}
