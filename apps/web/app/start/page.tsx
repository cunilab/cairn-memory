import type { Metadata } from "next";
import { Start } from "./_components/start";

export default function StartPage() {
  return (
    <main className="flex min-h-svh w-full flex-1 items-center justify-center bg-background p-4 md:p-10">
      <div className="w-full max-w-md">
        <Start />
      </div>
    </main>
  );
}

// The secret of the link stands in the address: no other page gets to know it.
export const metadata: Metadata = { title: "Start", referrer: "no-referrer", robots: { index: false } };
