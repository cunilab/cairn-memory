"use client";

import { Fragment, useMemo, useState } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import { DataTable } from "@/components/data-table";
import { ChevronRightIcon } from "lucide-react";
import { Time } from "@/components/time";
import { Button } from "@/components/ui/button";
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from "@/components/ui/empty";
import { cn } from "@/lib/utils";
import type { BranchHandoff } from "@/lib/generated/BranchHandoff";
import type { BranchSummary } from "@/lib/generated/BranchSummary";

function words(key: string): string {
  const text = key.replaceAll("_", " ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

function Handoff({ handoff }: { handoff: BranchHandoff }) {
  const [open, setOpen] = useState(false);
  const fields = Object.entries(handoff.fields ?? {});
  return (
    <div className="flex min-w-0 flex-col gap-2">
      <div className="flex items-start gap-1">
        <span className="min-w-0 flex-1 text-sm break-words">{handoff.summary}</span>
        {fields.length > 0 ? (
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-expanded={open}
            aria-label={open ? "Hide handoff details" : "Show handoff details"}
            onClick={() => setOpen((value) => !value)}
          >
            <ChevronRightIcon className={cn("transition-transform", open && "rotate-90")} />
          </Button>
        ) : null}
      </div>
      {open ? (
        <dl className="flex flex-col gap-1 text-sm">
          {fields.map(([key, value]) => (
            <Fragment key={key}>
              <dt className="text-xs font-medium text-muted-foreground">{words(key)}</dt>
              <dd className="[overflow-wrap:anywhere]">{Array.isArray(value) ? value.join(", ") : value}</dd>
            </Fragment>
          ))}
          {handoff.device_name ? <dd className="text-xs text-muted-foreground">Written on {handoff.device_name}</dd> : null}
        </dl>
      ) : null}
    </div>
  );
}

/** Read-only: where work stopped per branch. */
export function ProjectBranches({ branches }: { branches: BranchSummary[] }) {
  const columns = useMemo<ColumnDef<BranchSummary>[]>(
    () => [
      {
        accessorKey: "branch",
        header: "Branch",
        cell: ({ row }) => <code className="font-mono text-xs break-words whitespace-nowrap">{row.original.branch}</code>,
      },
      {
        accessorKey: "memories",
        header: "Memories",
        cell: ({ row }) => <span className="tabular-nums">{row.original.memories}</span>,
      },
      {
        id: "handoff",
        header: "Latest handoff",
        accessorFn: (branch) => branch.handoff?.summary ?? "",
        cell: ({ row }) => (row.original.handoff ? <Handoff handoff={row.original.handoff} /> : <span className="text-muted-foreground">—</span>),
        meta: { className: "hidden md:table-cell" },
      },
      {
        accessorKey: "last_updated",
        header: "Updated",
        cell: ({ row }) => <Time value={row.original.last_updated} className="text-xs whitespace-nowrap text-muted-foreground" />,
        meta: { className: "hidden sm:table-cell" },
      },
    ],
    [],
  );
  if (branches.length === 0) {
    return (
      <Empty className="border">
        <EmptyHeader>
          <EmptyTitle>No branches yet</EmptyTitle>
          <EmptyDescription>Branches appear when an agent saves a memory from a branch of this repository.</EmptyDescription>
        </EmptyHeader>
      </Empty>
    );
  }
  return (
    <DataTable
      label="branches"
      data={branches}
      columns={columns}
      getRowId={(b) => b.branch}
      filterPlaceholder="Filter branches"
      pageKey="branchPage"
      empty={<p className="p-6 text-sm text-muted-foreground">No branches yet.</p>}
    />
  );
}
