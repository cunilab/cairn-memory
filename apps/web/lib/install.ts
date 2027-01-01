import { forwardedHeaders } from "@/lib/proxy";

/** The install script, with the address and the version of this server in it. Nobody is signed in when it is loaded. */
export async function installScript(request: Request, name: string, apiUrl: string, fetchImpl: typeof fetch = fetch): Promise<Response> {
  try {
    const url = `${apiUrl.replace(/\/$/, "")}/cairn-memory/v2/install/${name}`;
    const script = await fetchImpl(url, { headers: forwardedHeaders(request), cache: "no-store" });
    if (!script.ok) return new Response("The server didn't give the script\n", { status: script.status });
    return new Response(await script.text(), { headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "no-store" } });
  } catch {
    return new Response("The server of Cairn can't be reached\n", { status: 502 });
  }
}
