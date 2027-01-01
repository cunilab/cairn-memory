import { readFileSync } from "node:fs";
import type { NextConfig } from "next";

// The release bump changes package.json, so the console shows the version it was built from.
const { version } = JSON.parse(readFileSync("./package.json", "utf8")) as { version: string };

const nextConfig: NextConfig = {
  env: { NEXT_PUBLIC_CAIRN_VERSION: version },
  /* config options here */
  output: "standalone",
  // No page changes the size of a picture. Without these the build runs on every system, also where a release unpacks it.
  outputFileTracingExcludes: { "*": ["node_modules/@img/**", "node_modules/sharp/**"] },
  cacheComponents: true,
  partialPrefetching: true,
  // The old per-feature pages now live in tabs of Activity and Settings.
  async redirects() {
    return [
      { source: "/devices", destination: "/settings?tab=devices", permanent: false },
      { source: "/accounts", destination: "/settings?tab=accounts", permanent: false },
      { source: "/jobs", destination: "/activity?tab=jobs", permanent: false },
    ];
  },
  turbopack: {
    rules: {
      "*.css": {
        loaders: ["@tailwindcss/turbopack"],
        as: "*.css",
      },
    },
  },
};

export default nextConfig;
