"use client";

import { Suspense, useEffect, useState, type ReactNode } from "react";
import {
  flexRender,
  getCoreRowModel,
  getFilteredRowModel,
  getSortedRowModel,
  useReactTable,
  type ColumnDef,
  type RowData,
  type SortingState,
} from "@tanstack/react-table";
import { ArrowDownIcon, ArrowUpDownIcon, ArrowUpIcon, SearchIcon } from "lucide-react";
import { PAGE_SIZES, PageNav } from "@/components/page-nav";
import { usePageParams } from "@/hooks/use-query-params";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { cn } from "@/lib/utils";

declare module "@tanstack/react-table" {
  // className on a column lets it hide below md so phones keep one readable column.
  // eslint-disable-next-line @typescript-eslint/no-unused-vars
  interface ColumnMeta<TData extends RowData, TValue> {
    className?: string;
  }
}

type DataTableProps<T> = {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  columns: ColumnDef<T, any>[];
  data: T[];
  /** Accessible name for the table and the filter box. */
  label: string;
  filterPlaceholder: string;
  empty: ReactNode;
  initialSort?: SortingState;
  toolbar?: ReactNode;
  getRowId?: (row: T) => string;
  /** Prefills the filter box. A branch link uses this; it is not a session citation. */
  initialFilter?: string;
  /** False when the caller filters (for example from the URL) and the box would duplicate it. */
  searchable?: boolean;
  /**
   * Rows come one server page at a time: `data` is the current page, `total` every row. Filtering
   * and sorting would only touch that page, so they are off; the caller fetches from usePageParams().
   * `search` is a filter box the caller sends to the server (see useQueryText).
   */
  server?: { total: number; search?: { text: string; onChange: (text: string) => void } };
  /** URL key of the page number when a page holds two paged tables (see usePageParams). */
  pageKey?: string;
};

/** Sortable, filterable table with the same numbered pager as Memories (shadcn data-table pattern on TanStack Table). */
export function DataTable<T>(props: DataTableProps<T>) {
  // TanStack Table calls Date.now() while building rows in development. That blocks
  // Cache Components prerender unless the table is under Suspense.
  return (
    <Suspense
      fallback={
        <DataTablePending
          label={props.label}
          filterPlaceholder={props.filterPlaceholder}
          empty={props.empty}
          searchable={props.searchable}
        />
      }
    >
      <DataTableReady {...props} />
    </Suspense>
  );
}

function DataTablePending({
  label,
  filterPlaceholder,
  empty,
  searchable = true,
}: Pick<DataTableProps<unknown>, "label" | "filterPlaceholder" | "empty" | "searchable">) {
  return (
    <div className="flex min-w-0 flex-col gap-3">
      {searchable ? (
        <InputGroup className="w-full sm:max-w-xs">
          <InputGroupAddon>
            <SearchIcon />
          </InputGroupAddon>
          <InputGroupInput
            type="search"
            aria-label={`Filter ${label}`}
            placeholder={filterPlaceholder}
            disabled
          />
        </InputGroup>
      ) : null}
      <div className="min-w-0 overflow-hidden rounded-lg border bg-card">{empty}</div>
    </div>
  );
}

function DataTableReady<T>({
  columns,
  data,
  label,
  filterPlaceholder,
  empty,
  initialSort = [],
  toolbar,
  getRowId,
  searchable: searchableProp = true,
  initialFilter = "",
  server,
  pageKey,
}: DataTableProps<T>) {
  const searchable = server ? server.search !== undefined : searchableProp;
  const [sorting, setSorting] = useState<SortingState>(initialSort);
  const [filter, setFilter] = useState(initialFilter);
  const { page, pageSize, setPage, setPageSize, resetPage } = usePageParams(pageKey);
  // TanStack Table returns unstable function references; nothing here is memoized on them.
  // eslint-disable-next-line react-hooks/incompatible-library
  const table = useReactTable({
    data,
    columns,
    getRowId,
    state: { sorting, globalFilter: filter },
    enableSorting: !server,
    onSortingChange: setSorting,
    onGlobalFilterChange: setFilter,
    getCoreRowModel: getCoreRowModel(),
    getSortedRowModel: getSortedRowModel(),
    getFilteredRowModel: getFilteredRowModel(),
  });
  const matching = table.getRowModel().rows;
  const total = server ? server.total : matching.length;
  const pages = Math.max(1, Math.ceil(total / pageSize));
  // A page past the end (rows were removed, or a stale link) shows the last one; the URL is left alone
  // unless this table is the only one the page asked the server for.
  const shown = Math.min(page, pages);
  const rows = server ? matching : matching.slice((shown - 1) * pageSize, shown * pageSize);
  useEffect(() => {
    if (server && page > pages) setPage(pages, "replace");
  }, [server, page, pages, setPage]);
  return (
    <div className="flex min-w-0 flex-col gap-3">
      {searchable || toolbar ? (
        <div className="flex flex-wrap items-center gap-2">
          {searchable ? (
            <InputGroup className="w-full sm:max-w-xs">
              <InputGroupAddon>
                <SearchIcon />
              </InputGroupAddon>
              <InputGroupInput
                type="search"
                aria-label={`Filter ${label}`}
                placeholder={filterPlaceholder}
                value={server?.search ? server.search.text : filter}
                onChange={(event) => {
                  if (server?.search) return server.search.onChange(event.target.value);
                  setFilter(event.target.value);
                  resetPage();
                }}
              />
            </InputGroup>
          ) : null}
          {toolbar}
        </div>
      ) : null}
      <div className="min-w-0 overflow-hidden rounded-lg border bg-card">
        <Table aria-label={label}>
          <TableHeader>
            {table.getHeaderGroups().map((group) => (
              <TableRow key={group.id} className="hover:bg-transparent">
                {group.headers.map((header) => {
                  const sorted = header.column.getIsSorted();
                  return (
                    <TableHead
                      key={header.id}
                      scope="col"
                      aria-sort={
                        sorted === "asc" ? "ascending" : sorted === "desc" ? "descending" : undefined
                      }
                      className={cn("h-9 text-xs font-medium text-muted-foreground", header.column.columnDef.meta?.className)}
                    >
                      {header.isPlaceholder ? null : header.column.getCanSort() ? (
                        <button
                          type="button"
                          onClick={(event) => {
                            header.column.getToggleSortingHandler()?.(event);
                            resetPage();
                          }}
                          className="-mx-1.5 inline-flex items-center gap-1 rounded-md px-1.5 py-1 outline-none hover:text-foreground focus-visible:ring-3 focus-visible:ring-ring/50"
                        >
                          {flexRender(header.column.columnDef.header, header.getContext())}
                          {sorted === "asc" ? (
                            <ArrowUpIcon className="size-3" aria-hidden />
                          ) : sorted === "desc" ? (
                            <ArrowDownIcon className="size-3" aria-hidden />
                          ) : (
                            <ArrowUpDownIcon className="size-3 opacity-50" aria-hidden />
                          )}
                        </button>
                      ) : (
                        flexRender(header.column.columnDef.header, header.getContext())
                      )}
                    </TableHead>
                  );
                })}
              </TableRow>
            ))}
          </TableHeader>
          <TableBody>
            {rows.length === 0 ? (
              <TableRow className="hover:bg-transparent">
                <TableCell colSpan={columns.length} className="h-24 text-center text-muted-foreground">
                  {data.length === 0 ? empty : "Nothing matches this filter."}
                </TableCell>
              </TableRow>
            ) : (
              rows.map((row) => (
                <TableRow key={row.id}>
                  {row.getVisibleCells().map((cell) => (
                    <TableCell
                      key={cell.id}
                      className={cn("align-top whitespace-normal", cell.column.columnDef.meta?.className)}
                    >
                      {flexRender(cell.column.columnDef.cell, cell.getContext())}
                    </TableCell>
                  ))}
                </TableRow>
              ))
            )}
          </TableBody>
        </Table>
      </div>
      {total > PAGE_SIZES[0] ? (
        <PageNav page={shown} pageSize={pageSize} total={total} onPage={setPage} onPageSize={setPageSize} />
      ) : null}
    </div>
  );
}
