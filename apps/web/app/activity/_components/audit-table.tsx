"use client";

import { useMemo } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import { DataTable } from "@/components/data-table";
import { RowLink } from "@/components/row-link";
import { ErrorAlert, LoadingBlock } from "@/components/states";
import { Time } from "@/components/time";
import { useOpenMemory, usePageParams, useQueryText } from "@/hooks/use-query-params";
import type { AuditEvent } from "@/lib/generated/AuditEvent";
import { auditLabel } from "../_lib/events";
import { useAuditPage } from "../_lib/use-audit";

export function AuditTable() {
  const { page, pageSize } = usePageParams();
  const { text, setText, value: filter } = useQueryText();
  const { events, total, error, retry } = useAuditPage("person", page, pageSize, filter);
  const openMemory = useOpenMemory();

  const columns = useMemo<ColumnDef<AuditEvent>[]>(
    () => [
      {
        accessorKey: "created_at",
        header: "Time",
        cell: ({ row }) => <Time value={row.original.created_at} className="text-xs whitespace-nowrap text-muted-foreground" />,
      },
      { id: "action", header: "Action", accessorFn: (e) => auditLabel(e.action) },
      {
        id: "subject",
        header: "Subject",
        accessorFn: (e) => e.subject_id ?? "",
        cell: ({ row }) => {
          const subject_id = row.original.subject_id;
          const title = subject_id ? row.original.titles?.[subject_id] : undefined;
          if (!subject_id) return <span className="text-muted-foreground">—</span>;
          if (typeof title === "string") {
            return (
              <RowLink className="text-sm" onClick={() => openMemory(subject_id)}>
                {title}
              </RowLink>
            );
          }
          if (subject_id.startsWith("proj_")) {
            return (
              <RowLink className="font-mono text-xs" href={`/projects/${encodeURIComponent(subject_id)}`}>
                {subject_id}
              </RowLink>
            );
          }
          return <code className="font-mono text-xs break-all text-muted-foreground">{subject_id}</code>;
        },
        meta: { className: "hidden md:table-cell" },
      },
      {
        id: "device",
        header: "Device",
        accessorFn: (e) => e.device_name ?? "",
        cell: ({ row }) => row.original.device_name ?? <span className="text-muted-foreground">—</span>,
        meta: { className: "hidden md:table-cell" },
      },
    ],
    [openMemory],
  );

  if (error) return <ErrorAlert message={error} onRetry={retry} />;
  if (events === null) return <LoadingBlock label="Loading audit log…" rows={6} />;
  return (
    <div className="flex flex-col gap-3">
      <DataTable
        label="audit log"
        data={events}
        columns={columns}
        getRowId={(e) => e.audit_id}
        filterPlaceholder="Filter audit log"
        server={{ total, search: { text, onChange: setText } }}
        empty={<p className="p-6 text-sm text-muted-foreground">{filter ? "Nothing matches this filter." : "No sign-ins or changes recorded yet."}</p>}
      />
    </div>
  );
}
