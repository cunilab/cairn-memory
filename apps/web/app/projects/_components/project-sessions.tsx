"use client";

import { useMemo } from "react";
import Link from "next/link";
import type { ColumnDef } from "@tanstack/react-table";
import { DataTable } from "@/components/data-table";
import { RowLink } from "@/components/row-link";
import { Time } from "@/components/time";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useAccount } from "@/hooks/use-account";
import type { SessionReport } from "@/lib/generated/SessionReport";
import { sessionTitle } from "@/lib/provenance";
import {
  formatWhyNone,
  hasHandoff,
  hasSaves,
  renderOutcomeStatus,
  summaryLine,
} from "../_lib/session-summary";

function whyNothing(session: SessionReport): string | null {
  if (session.no_activity || session.linked_outputs === null || hasSaves(session) || renderOutcomeStatus(session)) return null;
  if (session.linked_outputs === undefined && hasHandoff(session)) return null;
  const reasons = session.why_none?.filter((reason) => reason !== session.handoff_outcome);
  return reasons?.length ? formatWhyNone(reasons) : null;
}

export function ProjectSessions({
  sessions,
  showNoActivity,
  onShowNoActivityChange,
  initialFilter = "",
  recent = false,
}: {
  sessions: SessionReport[];
  showNoActivity: boolean;
  onShowNoActivityChange: (show: boolean) => void;
  initialFilter?: string;
  recent?: boolean;
}) {
  const account = useAccount();
  const included = showNoActivity ? sessions : sessions.filter((session) => !session.no_activity);
  const withSaves = included.filter(hasSaves).length;
  const withHandoff = included.filter(hasHandoff).length;
  const rows = recent ? included.slice(0, 5) : included;
  const linked = sessions.length === 0 || sessions.some((session) => session.linked_outputs !== undefined);
  const countLabel = linked ? "Linked outputs" : "New records in this time window";

  const columns = useMemo<ColumnDef<SessionReport>[]>(
    () => [
      {
        id: "open",
        header: "Session",
        cell: ({ row }) => {
          const session = row.original;
          if (session.chat && session.person_id !== account?.person_id) {
            return <span className="text-muted-foreground">—</span>;
          }
          const query = new URLSearchParams({ person: session.person_id, session: session.session_id });
          return (
            <RowLink href={`/session?${query}`}>
              {sessionTitle(session.branch)}
            </RowLink>
          );
        },
      },
      {
        accessorKey: "started_at",
        header: "Started",
        cell: ({ row }) => (
          <Time
            value={row.original.started_at}
            className="text-xs whitespace-nowrap text-muted-foreground"
          />
        ),
      },
      {
        id: "branch",
        header: "Branch",
        accessorFn: (s) => s.branch ?? "",
        cell: ({ row: { original: session } }) => (
          <div className="flex min-w-0 flex-wrap items-center gap-1.5">
            <code className="min-w-0 font-mono text-xs [overflow-wrap:anywhere]">
              {session.branch ?? "—"}
            </code>
            {session.automated ? <Badge variant="outline">auto</Badge> : null}
            {session.linked_outputs !== null ? (
              <span className="text-xs text-muted-foreground tabular-nums md:hidden">
                {countLabel} · {linked ? session.linked_outputs : session.agent_saves}
              </span>
            ) : null}
          </div>
        ),
      },
      {
        accessorKey: "files_changed",
        header: "Files",
        meta: { className: "hidden md:table-cell" },
        cell: ({ row }) => (
          <span className="tabular-nums">
            {row.original.files_changed !== null ? row.original.files_changed : "—"}
          </span>
        ),
      },
      {
        accessorKey: "notes_written",
        header: "Notes",
        meta: { className: "hidden md:table-cell" },
        cell: ({ row }) => (
          <span className="tabular-nums">
            {row.original.notes_written !== null ? row.original.notes_written : "—"}
          </span>
        ),
      },
      {
        id: "handoff",
        header: "Handoff",
        cell: ({ row: { original: session } }) => {
          if (session.no_activity) return <Badge variant="outline">No activity</Badge>;
          const status = renderOutcomeStatus(session);
          if (status) return <Badge variant="outline">{status}</Badge>;
          const outcome = session.handoff_outcome;
          const reason = whyNothing(session);
          return (
            <div className="grid justify-items-start gap-1">
              {outcome && outcome !== "none" ? (
                <Badge variant={outcome === "written" ? "brand" : "outline"}>{outcome}</Badge>
              ) : <span className="text-muted-foreground">—</span>}
              {reason ? <span className="text-xs text-muted-foreground md:hidden">{reason}</span> : null}
            </div>
          );
        },
      },
      {
        id: "output_count",
        accessorFn: (session) => linked ? session.linked_outputs : session.agent_saves,
        header: countLabel,
        meta: { className: "hidden md:table-cell" },
        cell: ({ getValue }) => (
          <span className="tabular-nums">{getValue<number | null>() ?? "—"}</span>
        ),
      },
      {
        id: "why_nothing",
        header: "Why nothing",
        meta: { className: "hidden md:table-cell" },
        cell: ({ row }) => <span className="text-xs text-muted-foreground">{whyNothing(row.original) ?? "—"}</span>,
      },
    ],
    [account?.person_id, countLabel, linked],
  );

  return (
    <div className="flex flex-col gap-3">
      <div className="text-sm text-muted-foreground">
        <p className="font-medium">{summaryLine(included.length, withHandoff, withSaves, showNoActivity, linked)}</p>
        <p>{linked
          ? "Linked outputs counts records you can open from this session, including a linked handoff. Zero means there are no visible links."
          : "Counts are new records during each session’s time window."}</p>
      </div>
      <label className="flex w-fit items-center gap-2 text-sm">
        <input type="checkbox" checked={showNoActivity} onChange={(event) => onShowNoActivityChange(event.target.checked)} />
        Show sessions with no activity
      </label>
      <DataTable
        label="project sessions"
        data={rows}
        columns={columns}
        getRowId={(s) => `${s.person_id}/${s.session_id}`}
        initialFilter={recent ? "" : initialFilter}
        searchable={!recent}
        filterPlaceholder="Filter sessions"
        empty={
          <p className="p-6 text-sm text-muted-foreground">
            {showNoActivity ? "No sessions recorded for this project yet." : "No sessions with activity in this period."}
          </p>
        }
      />
      {recent && included.length > 5 ? (
        <Button nativeButton={false} variant="outline" size="sm" render={<Link href="?tab=sessions" />}>
          All {included.length} {showNoActivity ? "sessions" : "sessions with activity"}
        </Button>
      ) : null}
    </div>
  );
}
