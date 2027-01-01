import { installScript } from "@/lib/install";

export const GET = (request: Request) => installScript(request, "install.sh", process.env.CAIRN_API_URL ?? "http://127.0.0.1:3111");
