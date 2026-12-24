import {
  columnFilteringFeature,
  createFilteredRowModel,
  createSortedRowModel,
  globalFilteringFeature,
  metaHelper,
  rowSortingFeature,
  sortFn_alphanumeric,
  tableFeatures,
} from "@tanstack/react-table";

/** What the DataTable uses. */
export const features = tableFeatures({
  rowSortingFeature,
  columnFilteringFeature, // the global filter is built on it
  globalFilteringFeature,
  filteredRowModel: createFilteredRowModel(),
  sortedRowModel: createSortedRowModel(),
  sortFns: { alphanumeric: sortFn_alphanumeric },
  // className on a column lets it hide below md so phones keep one readable column.
  columnMeta: metaHelper<{ className?: string }>(),
});

// One sort rule for every column and table size: text without regard to case, digit groups as
// numbers, empty first. It reads anything but a string or a finite number as empty, and it
// splits decimals and negative numbers into digit groups. A column holding one of those, a
// boolean, a bigint or a Date sets its own built-in: `sortFn: sortFn_basic` or `sortFn_datetime`.
export const defaultColumn = { sortFn: "alphanumeric" } as const;
