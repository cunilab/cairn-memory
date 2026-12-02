"use client";

import { useMemo, useState } from "react";
import Link from "next/link";
import { ChevronRightIcon, WorkflowIcon } from "lucide-react";
import { PageNav } from "@/components/page-nav";
import { ErrorAlert, LoadingBlock } from "@/components/states";
import { Time } from "@/components/time";
import { Button } from "@/components/ui/button";
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty";
import { useOpenMemory, usePageParams, useQueryParams } from "@/hooks/use-query-params";
import { cn } from "@/lib/utils";
import type { AuditEvent } from "@/lib/generated/AuditEvent";
import { dayKey, dayLabel, describeEvent, TIMELINE_FILTERS, touchedMemories } from "../_lib/events";
import { useAuditPage } from "../_lib/use-audit";

function Row({ event }: { event: AuditEvent }) {
  const [open, setOpen] = useState(false);
  const openMemory = useOpenMemory();
  const touched = touchedMemories(event);
  return (
    <li className="flex flex-col gap-1 py-2">
      <div className="flex items-start gap-3">
        <Time value={event.created_at} className="w-20 shrink-0 pt-0.5 text-xs text-muted-foreground tabular-nums" />
        <p className="min-w-0 flex-1 text-sm [overflow-wrap:anywhere]">{describeEvent(event)}</p>
        {touched.length > 0 ? (
          <Button
            type="button"
            variant="ghost"
            size="sm"
            aria-expanded={open}
            aria-label={`${open ? "Hide" : "Show"} ${touched.length} memories`}
            onClick={() => setOpen((value) => !value)}
          >
            {touched.length}
            <ChevronRightIcon className={cn("transition-transform", open && "rotate-90")} />
          </Button>
        ) : null}
      </div>
      {open ? (
        <ul className="ml-15 flex flex-col gap-1 text-sm">
          {touched.map((memory) => (
            <li key={memory.id}>
              <button
                type="button"
                className="rounded-sm text-left underline-offset-4 outline-none hover:underline focus-visible:ring-3 focus-visible:ring-ring/50"
                onClick={() => openMemory(memory.id)}
              >
                {memory.title}
              </button>
            </li>
          ))}
        </ul>
      ) : null}
    </li>
  );
}

/** Empty state. The audit log holds the person's own actions; point there when it has some. */
function EmptyTimeline() {
  const { total } = useAuditPage("person", 1, 25);
  const hasAudit = total > 0;
  return (
    <Empty className="border">
      <EmptyHeader>
        <EmptyMedia variant="icon">
          <WorkflowIcon />
        </EmptyMedia>
        <EmptyTitle>Nothing automatic yet</EmptyTitle>
        <EmptyDescription>
          Cairn starts merging, linking and checking memories once your agents save some.
          {hasAudit ? " Sign-ins, device changes and forgotten memories are in the Audit log." : ""}
        </EmptyDescription>
      </EmptyHeader>
      {hasAudit ? (
        <EmptyContent>
          <Button nativeButton={false} variant="outline" render={<Link href="/activity?tab=audit" />}>
            Open the Audit log
          </Button>
        </EmptyContent>
      ) : null}
    </Empty>
  );
}

export function Timeline() {
  const [params, set] = useQueryParams();
  const [now] = useState(() => Math.floor(Date.now() / 1000));
  const filter = TIMELINE_FILTERS.find((item) => item.value === params.get("type")) ?? TIMELINE_FILTERS[0];
  const { page, pageSize, setPage, setPageSize } = usePageParams("eventsPage");
  const { events, total, error, retry } = useAuditPage("system", page, pageSize, "", filter.actions);

  const days = useMemo(() => {
    const kept = events ?? [];
    const groups = new Map<string, AuditEvent[]>();
    for (const event of kept) {
      const key = dayKey(event.created_at);
      groups.set(key, [...(groups.get(key) ?? []), event]);
    }
    return [...groups];
  }, [events]);

  if (error) return <ErrorAlert message={error} onRetry={retry} />;
  if (events === null) return <LoadingBlock label="Loading timeline…" rows={6} />;

  return (
    <div className="flex flex-col gap-4">
      <div role="group" aria-label="Filter timeline" className="flex flex-wrap gap-2">
        {TIMELINE_FILTERS.map((item) => (
          <Button
            key={item.value}
            type="button"
            size="sm"
            variant={item.value === filter.value ? "default" : "outline"}
            aria-pressed={item.value === filter.value}
            onClick={() => set({ type: item.value === "all" ? null : item.value, eventsPage: null })}
          >
            {item.label}
          </Button>
        ))}
      </div>
      {days.length === 0 ? (
        <EmptyTimeline />
      ) : (
        days.map(([key, items]) => (
          <section key={key} aria-labelledby={`day-${key}`}>
            <h2 id={`day-${key}`} className="text-sm font-semibold">
              {dayLabel(key, now)}
            </h2>
            <ol className="divide-y">
              {items.map((event) => (
                <Row key={event.audit_id} event={event} />
              ))}
            </ol>
          </section>
        ))
      )}
      {total > 0 ? <PageNav page={page} pageSize={pageSize} total={total} onPage={setPage} onPageSize={setPageSize} /> : null}
    </div>
  );
}
