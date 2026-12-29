"use client";

import { useCallback, useEffect, useState } from "react";
import { useRouter } from "next/navigation";
import { toast } from "sonner";
import { ErrorAlert } from "@/components/states";
import { Time } from "@/components/time";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { ApiError, cairn } from "@/lib/cairn";
import type { TextNote } from "@/lib/generated/TextNote";
import type { TextParts } from "@/lib/generated/TextParts";
import type { TextReview as Review } from "@/lib/generated/TextReview";
import type { TextSuggestion } from "@/lib/generated/TextSuggestion";
import { loginHref, SessionRequiredError } from "@/lib/session";
import { diffText, isLonger, sizeChange } from "@/lib/text-diff";
import { notesBehind, refusedDecision } from "@/lib/text-review";

const FIELDS = [
  ["title", "Title"],
  ["description", "Description"],
  ["body", "Text"],
] as const;

// Notes, suggestions and texts come from agents. React renders them as plain text: no HTML in them
// is read and no address in them becomes a link.

function Notes({ notes }: { notes: TextNote[] }) {
  return (
    <ul className="divide-y rounded-lg border">
      {notes.map((note, index) => (
        <li key={index} className="space-y-1 p-3 text-sm">
          <p className="whitespace-pre-wrap [overflow-wrap:anywhere]">{note.note}</p>
          <p className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            <span>{note.vote === "wrong" ? "Wrong" : "Helpful"} · version {note.version}</span>
            <span>{note.mine ? "by you" : (note.author ?? "a removed account")}{note.author_closed ? " (closed account)" : null}</span>
            <Time value={note.created_at} />
            {note.current ? null : <Badge variant="secondary">older text</Badge>}
          </p>
        </li>
      ))}
    </ul>
  );
}

function Difference({ label, before, after }: { label: string; before: string; after: string }) {
  return (
    <div className="space-y-1">
      <p className="text-xs font-medium text-muted-foreground">{label}: {sizeChange(before, after)}</p>
      <pre className="max-h-96 overflow-auto whitespace-pre-wrap rounded-lg border bg-muted/40 p-3 font-mono text-xs [overflow-wrap:anywhere]">
        {diffText(before, after).map((part, index) =>
          part.kind === "added" ? (
            <ins key={index} className="bg-emerald-500/20 no-underline">{part.text}</ins>
          ) : part.kind === "removed" ? (
            <del key={index} className="bg-destructive/20">{part.text}</del>
          ) : (
            <span key={index}>{part.text}</span>
          ),
        )}
      </pre>
    </div>
  );
}

function changed(current: TextParts, next: TextParts) {
  return FIELDS.flatMap(([key, label]) => {
    const before = current[key] ?? "";
    const after = next[key] ?? "";
    return before === after ? [] : [{ key, label, before, after }];
  });
}

function Suggestion({
  item,
  review,
  instruction,
  busy,
  stale,
  decide,
}: {
  item: TextSuggestion;
  review: Review;
  instruction: boolean;
  busy: boolean;
  /** The last read failed, so what is shown may be old. */
  stale: boolean;
  decide: (id: string, action: "accept" | "refuse", reason: string) => void;
}) {
  const [reason, setReason] = useState("");
  const changes = changed(review.current, item.text);
  // Agents read a skill's description in every search, and an instruction in every session.
  const longer = changes.some(
    (change) => (instruction || change.key === "description") && isLonger(change.before, change.after),
  );
  const behind = notesBehind(review.notes, item);
  return (
    <article className="space-y-3 rounded-lg border p-3">
      <p className="flex flex-wrap items-center gap-2 text-sm">
        <span className="font-medium">Suggested change</span>
        <span className="text-muted-foreground">
          by {item.mine ? "you" : (item.author ?? (review.can_decide ? "a removed account" : "another person"))}{item.author_closed ? " (closed account)" : null} · <Time value={item.created_at} />{item.base_known ? ` · written for version ${item.base_version}` : null}
        </span>
        {item.outdated ? <Badge variant="destructive">Outdated</Badge> : null}
      </p>
      {!item.base_known ? (
        <p role="note" className="text-sm font-medium">The version this was written for is unknown. Read it against the current text before you accept.</p>
      ) : null}
      {item.outdated ? (
        <p role="note" className="text-sm text-destructive">
          {!item.base_known
            ? "The text changed after this arrived."
            : item.base_version === review.version
            ? `The text changed after this was written for version ${item.base_version}.`
            : `Written for version ${item.base_version}; version ${review.version} is current.`} It cannot be accepted.
        </p>
      ) : null}
      <p className="whitespace-pre-wrap text-sm [overflow-wrap:anywhere]">{item.change_note}</p>
      {item.status === "open" && changes.length > 0 ? (
        <p className="text-xs text-muted-foreground">
          Compared with the current text, version {review.version}{item.outdated ? ", not with the text it was written for" : ""}.
        </p>
      ) : null}
      {changes.map((change) => (
        <Difference key={change.key} label={change.label} before={change.before} after={change.after} />
      ))}
      {longer ? <p role="note" className="text-sm text-amber-600 dark:text-amber-400">Agents will read more text because of this.</p> : null}
      {behind.length > 0 ? (
        <details>
          <summary className="cursor-pointer text-sm font-medium max-sm:py-3">Notes behind it ({behind.length})</summary>
          <div className="mt-2"><Notes notes={behind} /></div>
        </details>
      ) : null}
      {review.can_decide ? (
        <div className="space-y-2">
          <div className="max-w-sm space-y-1">
            <Label htmlFor={`reason-${item.id}`}>Reason for Accept or Refuse (optional)</Label>
            <Input
              id={`reason-${item.id}`}
              className="max-sm:min-h-11"
              maxLength={240}
              value={reason}
              onChange={(event) => setReason(event.target.value)}
            />
          </div>
          <div className="flex flex-wrap gap-2">
            <Button type="button" size="sm" className="max-sm:min-h-11 max-sm:min-w-24" disabled={busy || stale || item.outdated} onClick={() => decide(item.id, "accept", reason)}>Accept</Button>
            <Button type="button" size="sm" variant="outline" className="max-sm:min-h-11 max-sm:min-w-24" disabled={busy || stale} onClick={() => decide(item.id, "refuse", reason)}>Refuse</Button>
          </div>
        </div>
      ) : (
        <p className="text-sm text-muted-foreground">
          {review.archived ? "Restore the skill to decide."
            : review.project_id ? "The project's owner or a server admin decides."
            : instruction ? "A server admin decides."
            : "An admin or whoever created this skill decides."}
        </p>
      )}
    </article>
  );
}

/**
 * The notes on one skill or instruction, the changes agents suggest for it, and for an
 * instruction its earlier texts. Renders nothing when there is none of them.
 */
export function TextReview({
  name,
  projectId,
  revision = 0,
  onDecided,
  onStale,
  onWaiting,
  onRestore,
  saving = false,
}: {
  /** A skill's name or id, or `instruction:session|stop|chat`. */
  name: string;
  projectId?: string | null;
  /** Changes when the text was changed elsewhere, so the review is read again. */
  revision?: number | string;
  onDecided?: () => void;
  /** The server refused a decision because the text changed meanwhile. */
  onStale?: () => void;
  /** Told after each read whether a suggestion that can be accepted waits. Keep it stable. */
  onWaiting?: (waiting: boolean) => void;
  /** Saves an earlier instruction text again. */
  onRestore?: (text: string) => void;
  /** A save of this text is running, so nothing is brought back meanwhile. */
  saving?: boolean;
}) {
  const router = useRouter();
  const [review, setReview] = useState<Review>();
  const [loadError, setLoadError] = useState("");
  const [actionError, setActionError] = useState("");
  const [busy, setBusy] = useState(false);
  const [reads, setReads] = useState(0);
  const instruction = name.startsWith("instruction:");

  const fail = useCallback((failure: unknown, show: (message: string) => void) => {
    if (failure instanceof SessionRequiredError) router.replace(loginHref());
    else show(failure instanceof Error ? failure.message : "Could not load the notes and suggestions.");
  }, [router]);

  useEffect(() => {
    let active = true;
    const query = new URLSearchParams({ name });
    if (projectId) query.set("project_id", projectId);
    cairn<Review>(`text-review?${query}`)
      .then((next) => {
        if (!active) return;
        setReview(next);
        setLoadError("");
        onWaiting?.(next.suggestions.some((item) => item.status === "open" && !item.outdated));
      })
      .catch((failure: unknown) => {
        if (!active) return;
        fail(failure, setLoadError);
        onWaiting?.(false);
      });
    return () => { active = false; };
  }, [name, projectId, revision, reads, fail, onWaiting]);

  async function decide(id: string, action: "accept" | "refuse", reason: string) {
    setBusy(true);
    setActionError("");
    try {
      await cairn(`suggestions/${encodeURIComponent(id)}/${action}`, {
        method: "POST",
        body: JSON.stringify(reason.trim() ? { reason: reason.trim() } : {}),
      });
      toast.success(action === "accept" ? "Suggestion accepted" : "Suggestion refused");
      onDecided?.();
    } catch (failure) {
      const own = failure instanceof ApiError ? refusedDecision(failure, onStale) : null;
      if (own) setActionError(own);
      else fail(failure, setActionError);
    } finally {
      setBusy(false);
      setReads((value) => value + 1);
    }
  }

  const retry = () => setReads((value) => value + 1);
  if (!review) return loadError ? <ErrorAlert message={loadError} onRetry={retry} /> : null;
  const open = review.suggestions.filter((item) => item.status === "open");
  const decided = review.suggestions.filter((item) => item.status !== "open");
  const notes = review.notes.length + review.hidden_notes;
  if (!loadError && !actionError && open.length + decided.length + notes + review.history.length === 0) return null;
  return (
    <section aria-label="Notes and suggestions" className="space-y-3">
      {loadError ? <ErrorAlert message={`Could not read this again, so what is below may be old. ${loadError}`} onRetry={retry} /> : null}
      {actionError ? <ErrorAlert message={actionError} /> : null}
      {open.map((item) => (
        <Suggestion key={item.id} item={item} review={review} instruction={instruction} busy={busy} stale={loadError !== ""} decide={(...args) => void decide(...args)} />
      ))}
      {notes > 0 ? (
        <details open={open.length === 0 || undefined}>
          <summary className="cursor-pointer text-sm font-medium max-sm:py-3">Notes ({notes})</summary>
          <div className="mt-2 space-y-2">
            {review.notes.length > 0 ? <Notes notes={review.notes} /> : null}
            {review.hidden_notes > 0 ? (
              <p className="text-sm text-muted-foreground">{review.hidden_notes} from others, which you cannot read.</p>
            ) : null}
          </div>
        </details>
      ) : null}
      {decided.length > 0 ? (
        <details>
          <summary className="cursor-pointer text-sm font-medium max-sm:py-3">Decided suggestions ({decided.length})</summary>
          <ul className="mt-2 divide-y rounded-lg border">
            {decided.map((item) => (
              <li key={item.id} className="p-3 text-sm">
                <p>{item.status === "accepted" ? "Accepted" : "Refused"}: <span className="[overflow-wrap:anywhere]">{item.change_note}</span></p>
                {item.reason ? <p className="text-muted-foreground [overflow-wrap:anywhere]">Reason: {item.reason}</p> : null}
              </li>
            ))}
          </ul>
        </details>
      ) : null}
      {review.history.length > 0 ? (
        <details>
          <summary className="cursor-pointer text-sm font-medium max-sm:py-3">Earlier texts ({review.history.length})</summary>
          <ul className="mt-2 divide-y rounded-lg border">
            {review.history.map((item) => (
              <li key={item.version} className="space-y-2 p-3 text-sm">
                <p className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                  <span>Version {item.version}</span>
                  {item.changed_at === null ? <span>before the first change</span> : <><Time value={item.changed_at} /><span>{item.changed_by ?? "a removed account"}{item.changed_by_closed ? " (closed account)" : null}</span></>}
                </p>
                <p className="whitespace-pre-wrap [overflow-wrap:anywhere]">{item.text || "No own text: the inherited text of today applies."}</p>
                {review.can_decide && onRestore ? (
                  <Button type="button" size="sm" variant="outline" className="max-sm:min-h-11" disabled={saving || busy} onClick={() => onRestore(item.text)}>Bring back</Button>
                ) : null}
              </li>
            ))}
          </ul>
        </details>
      ) : null}
    </section>
  );
}
