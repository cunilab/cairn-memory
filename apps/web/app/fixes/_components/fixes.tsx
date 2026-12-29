"use client";

import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";
import { DataTable, type DataColumn } from "@/components/data-table";
import { FilterSelect } from "@/components/filter-select";
import { RowLink } from "@/components/row-link";
import { ErrorAlert, LoadingBlock } from "@/components/states";
import { TextReview } from "@/components/text-review";
import { Time } from "@/components/time";
import { Button } from "@/components/ui/button";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { useAccount } from "@/hooks/use-account";
import { usePageParams, useQueryParams, useTabParam } from "@/hooks/use-query-params";
import { cairn, cairnPage } from "@/lib/cairn";
import { buttonsFor, issueTitle } from "../_lib/fixes-buttons";

type Fix = Parameters<typeof buttonsFor>[0] & {
  fix_id: string;
  detector: string;
  fingerprint: string;
  subject_id: string | null;
  project_id: string | null;
  project_name: string | null;
  /** The skill or instruction of an F14 fix. */
  subject_name?: string;
  device_id: string | null;
  device_name: string | null;
  owner_email: string | null;
  action: { type?: string; memory_id?: string; source_id?: string };
  evidence: Record<string, unknown>;
  error: string | null;
  prompt: string | null;
};
type Search = { query: string | null; email: string; at: number };
const TABS = ["action", "waiting", "history", "searches", "pending"] as const;
const NEEDS_ACTION = ["pending", "failed"];
const WAITING = ["queued", "waiting", "applying"];
const DETECTORS = ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14"];
const HISTORY_STATUS = ["applying", "done", "failed", "resolved", "ignored", "expired"];

function affected(fix: Fix): string {
  if (fix.subject_name) return [fix.subject_name, fix.project_name].filter(Boolean).join(" · ");
  return fix.project_name ?? fix.device_name ?? fix.subject_id ?? "Server";
}

function historyPath(detector: string, status: string, page: number, pageSize: number) {
  const params = new URLSearchParams({ group: "history" });
  if (detector) params.set("detector", detector);
  if (status) params.set("status", status);
  params.set("offset", String((page - 1) * pageSize));
  params.set("limit", String(pageSize));
  return `admin/fixes?${params.toString()}`;
}

export function Fixes() {
  const account = useAccount();
  const [rawTab, setTab] = useTabParam(TABS);
  const tab = rawTab === "pending" ? "action" : rawTab;
  const [, setParams] = useQueryParams();
  const { page, pageSize, resetPage } = usePageParams("historyPage");
  const [fixes, setFixes] = useState<Fix[]>([]);
  const [history, setHistory] = useState<Fix[]>([]);
  const [historyTotal, setHistoryTotal] = useState(0);
  const [searches, setSearches] = useState<Search[] | null>(null);
  const [selected, setSelected] = useState<Fix | null>(null);
  /** Whether the open F14 fix has a suggestion that can be accepted; `undefined` until read. */
  const [suggestion, setSuggestion] = useState<boolean>();
  const [detector, setDetector] = useState("");
  const [status, setStatus] = useState("");
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [revision, setRevision] = useState(0);
  const refresh = useCallback(async () => {
    try {
      const rows = await cairn<Fix[]>("admin/fixes?group=open");
      setFixes(rows);
      setError(null);
      setRevision((n) => n + 1);
      window.dispatchEvent(new Event("cairn-fixes-changed"));
    } catch (e) {
      setError(e instanceof Error ? e.message : "Could not load fixes.");
    }
  }, []);
  useEffect(() => {
    if (account?.is_admin) void Promise.resolve().then(refresh);
  }, [account, refresh]);
  useEffect(() => {
    if (!account?.is_admin || tab !== "searches" || searches !== null) return;
    void cairn<Search[]>("admin/searches")
      .then(setSearches)
      .catch((e) => setError(e instanceof Error ? e.message : "Could not load searches."));
  }, [account, tab, searches]);
  useEffect(() => {
    if (!account?.is_admin || tab !== "history") return;
    let cancelled = false;
    void cairnPage<Fix>(historyPath(detector, status, page, pageSize))
      .then((page) => {
        if (cancelled) return;
        setHistory(page.items);
        setHistoryTotal(page.total ?? page.items.length);
      })
      .catch((e) => {
        if (!cancelled) setError(e instanceof Error ? e.message : "Could not load history.");
      });
    return () => {
      cancelled = true;
    };
  }, [account, tab, detector, status, revision, page, pageSize]);
  async function action(button: string) {
    if (!selected) return;
    setBusy(true);
    try {
      if (button === "Copy prompt") {
        if (!selected.prompt) throw new Error("No prompt is available.");
        await navigator.clipboard.writeText(selected.prompt);
      }
      const operation = button === "Apply"
        ? "apply"
        : button === "Ignore"
          ? "ignore"
          : button === "Mark done"
            ? "done"
            : "copied";
      const updated = await cairn<Fix>(`admin/fixes/${encodeURIComponent(selected.fix_id)}/${operation}`, {
        method: "POST",
        body: JSON.stringify(operation === "apply" ? { fingerprint: selected.fingerprint } : {}),
      });
      setSelected(updated);
      await refresh();
      toast.success(button === "Copy prompt" ? "Prompt copied" : "Fix updated");
    } catch (e) {
      toast.error(e instanceof Error ? e.message : "Could not update fix.");
    } finally {
      setBusy(false);
    }
  }
  /** The text of the open fix changed under it: read it again, and keep no old prompt meanwhile. */
  async function reread(id: string) {
    setSelected((open) => (open?.fix_id === id ? { ...open, prompt: null } : open));
    void refresh();
    try {
      const updated = await cairn<Fix>(`admin/fixes/${encodeURIComponent(id)}`);
      setSelected((open) => (open?.fix_id === id ? updated : open));
    } catch {
      setSelected((open) => (open?.fix_id === id ? null : open));
    }
  }
  const openFix = (fix: Fix) => {
    setSuggestion(undefined);
    setSelected(fix);
  };
  const reviewed = selected?.detector === "F14" && selected.subject_id !== null;
  const columns: DataColumn<Fix>[] = [
    {
      id: "issue",
      header: "Issue",
      accessorFn: (fix) => issueTitle(fix.detector),
      cell: ({ row }) => (
        <RowLink onClick={() => openFix(row.original)}>{issueTitle(row.original.detector)}</RowLink>
      ),
    },
    {
      id: "subject",
      header: "Affected",
      accessorFn: affected,
      cell: ({ row }) => affected(row.original),
    },
    { accessorKey: "status", header: "Status" },
  ];
  const table = (rows: Fix[], empty: string) => (
    <DataTable
      columns={columns}
      data={rows}
      label="Fixes"
      filterPlaceholder="Filter fixes"
      empty={error ? "Could not load this list." : empty}
    />
  );
  if (account === undefined) return <LoadingBlock label="Loading fixes…" rows={5} />;
  if (!account?.is_admin) {
    return <p className="text-sm text-muted-foreground">Only the admin can review and apply fixes.</p>;
  }
  return (
    <>
      {error ? <ErrorAlert message={error} onRetry={() => void refresh()} /> : null}
      <Tabs value={tab} onValueChange={(value) => setTab(value as typeof TABS[number])}>
        <TabsList>
          <TabsTrigger value="action">Needs action</TabsTrigger>
          <TabsTrigger value="waiting">Waiting</TabsTrigger>
          <TabsTrigger value="history">History</TabsTrigger>
          <TabsTrigger value="searches">Searches</TabsTrigger>
        </TabsList>
        <TabsContent value="action">
          {table(fixes.filter((fix) => NEEDS_ACTION.includes(fix.status)), "No fixes need attention")}
        </TabsContent>
        <TabsContent value="waiting">
          {table(fixes.filter((fix) => WAITING.includes(fix.status)), "Nothing is waiting.")}
        </TabsContent>
        <TabsContent value="history">
          <div className="grid gap-3 py-2 sm:max-w-lg sm:grid-cols-2">
            <FilterSelect
              label="Detector"
              allLabel="All detectors"
              value={detector}
              options={DETECTORS.map((v) => ({ value: v, label: issueTitle(v) }))}
              onChange={(value) => {
                setDetector(value);
                resetPage();
              }}
            />
            <FilterSelect
              label="Status"
              allLabel="All statuses"
              value={status}
              options={HISTORY_STATUS.map((v) => ({ value: v, label: v[0].toUpperCase() + v.slice(1) }))}
              onChange={(value) => {
                setStatus(value);
                resetPage();
              }}
            />
          </div>
          <DataTable
            columns={columns}
            data={history}
            label="Fixes"
            filterPlaceholder="Filter fixes"
            empty={error ? "Could not load this list." : "No history yet."}
            server={{ total: historyTotal }}
            pageKey="historyPage"
          />
        </TabsContent>
        <TabsContent value="searches">
          {searches === null ? (
            <LoadingBlock label="Loading searches…" />
          ) : (
            <DataTable<Search>
              columns={[
                { accessorKey: "query", header: "Search phrase" },
                { accessorKey: "email", header: "Account" },
                { id: "at", header: "Time", cell: ({ row }) => <Time value={row.original.at} /> },
              ]}
              data={searches}
              label="Searches"
              filterPlaceholder="Filter searches"
              empty="No recent searches."
            />
          )}
        </TabsContent>
      </Tabs>
      <Sheet open={selected !== null} onOpenChange={(open) => { if (!open) setSelected(null); }}>
        <SheetContent className="w-full overflow-y-auto data-[side=right]:w-full data-[side=right]:sm:max-w-lg">
          <SheetHeader>
            <SheetTitle>{selected ? issueTitle(selected.detector) : "Fix"}</SheetTitle>
            <SheetDescription>{selected?.status}</SheetDescription>
          </SheetHeader>
          {selected ? (
            <div className="space-y-4 px-4 pb-6 text-sm">
              {reviewed && suggestion ? (
                <p role="status" className="font-medium">A suggestion is waiting. Accept or refuse it below before you ask for another.</p>
              ) : null}
              <p>
                {selected.owner_email
                  ? `Personal memory of ${selected.owner_email}`
                  : affected(selected)}
              </p>
              {selected.fix_type === "computer" ? <p>Device: {selected.device_name ?? selected.device_id}</p> : null}
              {selected.fix_type === "computer" ? <p>Runs on {selected.device_name ?? selected.device_id} the next time someone there runs cairn doctor, cairn init or cairn fixes apply.</p> : null}
              {selected.action.memory_id || selected.action.source_id ? (
                <Button
                  variant="outline"
                  className="max-sm:min-h-11"
                  onClick={() => {
                    const memory = selected.action.memory_id ?? selected.action.source_id;
                    setSelected(null);
                    setParams({ memory });
                  }}
                >
                  Open memory
                </Button>
              ) : null}
              {selected.detector === "F14" && selected.subject_id ? (
                <TextReview
                  key={selected.fix_id}
                  name={selected.subject_id}
                  projectId={selected.project_id}
                  onDecided={() => { setSelected(null); void refresh(); }}
                  onStale={() => void reread(selected.fix_id)}
                  onWaiting={setSuggestion}
                />
              ) : null}
              {selected.owner_email && selected.prompt ? <p>Only {selected.owner_email} can run this prompt.</p> : null}
              {selected.status === "queued" ? <p>Queued for {selected.device_name}</p> : null}
              {selected.detector === "F6" && selected.fix_type === "computer" ? (
                <p className="font-bold">This joins the person to the project.</p>
              ) : null}
              {selected.detector === "F9" ? (
                <p className="font-bold">
                  This redacts the secret in the title, summary, reason, and kind fields.
                  It can remain in evidence or an older version. Rotate the secret now.
                </p>
              ) : null}
              {selected.status !== "resolved" && <p>Next: {reviewed && suggestion ? "decide on the suggestion" : (selected.action.type?.replaceAll("_", " ") ?? "Report")}</p>}
              <details>
                <summary className="cursor-pointer font-medium max-sm:py-3">Diagnostics</summary>
                <p className="mt-2 font-mono text-xs">{selected.detector}</p>
                <pre className="whitespace-pre-wrap break-words">{JSON.stringify(selected.action, null, 2)}</pre>
                <pre className="whitespace-pre-wrap break-words">{JSON.stringify(selected.evidence, null, 2)}</pre>
              </details>
              {selected.prompt && !(reviewed && suggestion) ? <p className="whitespace-pre-wrap">{selected.prompt}</p> : null}
              {selected.error ? <ErrorAlert message={selected.error} /> : null}
              <div className="flex flex-wrap gap-2">
                {buttonsFor(selected, reviewed && suggestion !== false).map((button) => (
                  <Button
                    key={button}
                    className="max-sm:min-h-11"
                    disabled={busy}
                    onClick={() =>
                      button === "Apply" && selected.detector === "F9" ? setConfirming(true) : void action(button)
                    }
                  >
                    {button}
                  </Button>
                ))}
              </div>
            </div>
          ) : null}
        </SheetContent>
      </Sheet>
      <AlertDialog open={confirming} onOpenChange={setConfirming}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Apply secret redaction?</AlertDialogTitle>
            <AlertDialogDescription className="font-bold">
              This redacts the secret in the title, summary, reason, and kind fields.
              It can remain in evidence or an older version. Rotate the secret now.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction onClick={() => void action("Apply")}>Confirm</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
