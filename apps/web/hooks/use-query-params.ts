import { useCallback, useEffect, useState } from "react";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { PAGE_SIZES } from "@/components/page-nav";

type Patch = Record<string, string | null | undefined>;

/**
 * The URL's search params and a setter. Empty values drop the key. Filters and tabs replace
 * the history entry; opening a detail sheet pushes one, so Back closes it.
 * Callers must sit under a Suspense boundary (useSearchParams).
 */
export function useQueryParams() {
  const router = useRouter();
  const pathname = usePathname();
  const params = useSearchParams();
  const set = useCallback(
    (patch: Patch, mode: "push" | "replace" = "replace") => {
      const next = new URLSearchParams(window.location.search);
      for (const [key, value] of Object.entries(patch)) {
        if (value) next.set(key, value);
        else next.delete(key);
      }
      const query = next.toString();
      router[mode](query ? `${pathname}?${query}` : pathname, { scroll: false });
    },
    [pathname, router],
  );
  return [params, set] as const;
}

/** Opens the memory detail sheet (`?memory=<id>`) from any page. */
export function useOpenMemory(): (id: string | null) => void {
  const [, set] = useQueryParams();
  return useCallback((id) => set({ memory: id }, "push"), [set]);
}

/** A tab name kept in `?tab=`. Unknown or missing values fall back to the first tab. */
export function useTabParam<T extends string>(valid: readonly T[]): [T, (tab: T) => void] {
  const [params, set] = useQueryParams();
  const raw = params.get("tab");
  const tab = valid.find((name) => name === raw) ?? valid[0];
  // A page number belongs to the tab it was made on, so a tab change drops it.
  return [tab, (next) => set({ tab: next === valid[0] ? null : next, page: null })];
}

/**
 * A numbered pager kept in the URL (`?page=` and `?pageSize=`), so Back steps through pages.
 * A second table on one page passes its own `key` (`branchPage` pairs with `branchPageSize`).
 */
export function usePageParams(key = "page") {
  const [params, set] = useQueryParams();
  const sizeKey = `${key}Size`;
  const page = Math.max(1, Number(params.get(key)) || 1);
  const pageSize = PAGE_SIZES.find((size) => size === Number(params.get(sizeKey))) ?? PAGE_SIZES[0];
  return {
    page,
    pageSize,
    setPage: (next: number, mode: "push" | "replace" = "push") => set({ [key]: next === 1 ? null : String(next) }, mode),
    setPageSize: (size: number) => set({ [sizeKey]: size === PAGE_SIZES[0] ? null : String(size), [key]: null }),
    resetPage: () => page > 1 && set({ [key]: null }),
  };
}

/**
 * A search box kept in `?q=`: typing shows at once, the URL follows after a pause and the list
 * returns to page 1. Back and links put their text back in the box. `value` is what the URL holds.
 */
export function useQueryText(delay = 250) {
  const [params, set] = useQueryParams();
  const value = params.get("q") ?? "";
  const [text, setText] = useState(value);
  const [seen, setSeen] = useState(value);
  if (seen !== value) {
    setSeen(value);
    setText(value);
  }
  useEffect(() => {
    if (text === value) return;
    const timer = setTimeout(() => set({ q: text || null, page: null }, "push"), delay);
    return () => clearTimeout(timer);
  }, [text, value, delay, set]);
  return { text, setText, value };
}
