"use client";

import { useMemo } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import { CopyButton } from "@/components/copy-button";
import { DataTable } from "@/components/data-table";
import { RowLink } from "@/components/row-link";
import { ErrorAlert, LoadingBlock } from "@/components/states";
import { Time } from "@/components/time";
import { useOpenMemory, usePageParams, useQueryText } from "@/hooks/use-query-params";
import type { AuditEvent } from "@/lib/generated/AuditEvent";
import { auditLabel } from "../_lib/events";
import { useAuditPage } from "../_lib/use-audit";

function AuditSubject({ event, openMemory }: { event: AuditEvent; openMemory: (id: string) => void }) {
  const id = event.subject_id;
  if (!id) return <span className="text-muted-foreground">—</span>;
  const title = event.titles?.[id];
  const name = event.subject_name;
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-1">
      {title ? (
        <RowLink className="min-w-0 text-sm [overflow-wrap:anywhere]" onClick={() => openMemory(id)}>{title}</RowLink>
      ) : name && id.startsWith("proj_") ? (
        <RowLink className="min-w-0 text-sm [overflow-wrap:anywhere]" href={`/projects/${encodeURIComponent(id)}`}>{name}</RowLink>
      ) : name ? (
        <span className="text-sm [overflow-wrap:anywhere]">{name}</span>
      ) : (
        <code className="font-mono text-xs break-all text-muted-foreground">{id}</code>
      )}
      <CopyButton text={id} label="Copy subject ID" className="min-h-11 px-2 sm:min-h-8" />
    </div>
  );
}

function AuditDevice({ event }: { event: AuditEvent }) {
  return event.device_name ?? event.device_id ?? <span className="text-muted-foreground">—</span>;
}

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
      {
        id: "action",
        header: "Action",
        accessorFn: (e) => auditLabel(e.action),
        cell: ({ row }) => (
          <div className="grid min-w-0 gap-1">
            <span>{auditLabel(row.original.action)}</span>
            <div className="grid min-w-0 gap-1 md:hidden">
              {row.original.subject_id ? <AuditSubject event={row.original} openMemory={openMemory} /> : null}
              {row.original.device_name || row.original.device_id ? (
                <span className="text-xs text-muted-foreground [overflow-wrap:anywhere]">
                  Device · <AuditDevice event={row.original} />
                </span>
              ) : null}
            </div>
          </div>
        ),
      },
      {
        id: "subject",
        header: "Subject",
        accessorFn: (e) => e.subject_id ?? "",
        cell: ({ row }) => <AuditSubject event={row.original} openMemory={openMemory} />,
        meta: { className: "hidden md:table-cell" },
      },
      {
        id: "device",
        header: "Device",
        accessorFn: (e) => e.device_name ?? "",
        cell: ({ row }) => <span className="[overflow-wrap:anywhere]"><AuditDevice event={row.original} /></span>,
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
