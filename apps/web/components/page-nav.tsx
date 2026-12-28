"use client";

import { ChevronLeftIcon, ChevronRightIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { cn } from "@/lib/utils";

export const PAGE_SIZES = [25, 50, 100] as const;

const PAGE_SIZE_ITEMS = PAGE_SIZES.map((size) => ({
  value: String(size),
  label: `${size} per page`,
}));

/** Numbered pager for every list. `page` is 1-based and already clamped by the server. Controls appear past one page of the smallest size; phones show "2 / 5" instead of numbers. */
export function PageNav({
  page,
  pageSize,
  total,
  onPage,
  onPageSize,
  pending = false,
}: {
  page: number;
  pageSize: number;
  total: number;
  onPage: (page: number) => void;
  onPageSize: (size: number) => void;
  /** The next answer is loading: dim the old one and ignore clicks, but keep keyboard focus. */
  pending?: boolean;
}) {
  const pages = Math.max(1, Math.ceil(total / pageSize));
  const start = total === 0 ? 0 : (page - 1) * pageSize + 1;
  const end = Math.min(page * pageSize, total);
  const numbers = windowAround(page, pages);
  return (
    <nav aria-label="Pagination" aria-busy={pending || undefined} className={cn("flex flex-wrap items-center justify-between gap-3 text-sm", pending && "opacity-70")}>
      <p className="tabular-nums text-muted-foreground">
        {start}–{end} of {total}
      </p>
      {total > PAGE_SIZES[0] ? (
        <div className="flex items-center gap-2">
          <div className="hidden sm:flex">
            <Select
              items={PAGE_SIZE_ITEMS}
              value={String(pageSize)}
              readOnly={pending}
              onValueChange={(next) => {
                if (next == null) return;
                onPageSize(Number(next));
              }}
            >
              <SelectTrigger className="w-32" aria-label="Page size">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {PAGE_SIZE_ITEMS.map((item) => (
                  <SelectItem key={item.value} value={item.value}>
                    {item.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <Button type="button" variant="outline" size="icon" aria-label="Previous page" disabled={pending || page <= 1} focusableWhenDisabled={pending} onClick={() => onPage(page - 1)}>
            <ChevronLeftIcon aria-hidden />
          </Button>
          <div className="hidden items-center gap-2 sm:flex">
            {numbers.map((number, index) =>
              number === null ? (
                <span key={`gap-${index}`} className="px-1 text-muted-foreground" aria-hidden>
                  …
                </span>
              ) : (
                <Button
                  key={number}
                  type="button"
                  size="icon"
                  variant={number === page ? "default" : "outline"}
                  aria-label={`Page ${number}`}
                  aria-current={number === page ? "page" : undefined}
                  disabled={pending}
                  focusableWhenDisabled={pending}
                  onClick={() => onPage(number)}
                >
                  {number}
                </Button>
              ),
            )}
          </div>
          <span className="tabular-nums text-muted-foreground sm:hidden">{page} / {pages}</span>
          <Button type="button" variant="outline" size="icon" aria-label="Next page" disabled={pending || page >= pages} focusableWhenDisabled={pending} onClick={() => onPage(page + 1)}>
            <ChevronRightIcon aria-hidden />
          </Button>
        </div>
      ) : null}
    </nav>
  );
}

function windowAround(page: number, pages: number): Array<number | null> {
  if (pages <= 7) return Array.from({ length: pages }, (_, index) => index + 1);
  const items: Array<number | null> = [1];
  const start = Math.max(2, page - 1);
  const end = Math.min(pages - 1, page + 1);
  if (start > 2) items.push(null);
  for (let number = start; number <= end; number += 1) items.push(number);
  if (end < pages - 1) items.push(null);
  items.push(pages);
  return items;
}
