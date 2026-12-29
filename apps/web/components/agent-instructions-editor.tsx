"use client";

import { useCallback, useEffect, useState } from "react";
import { useRouter } from "next/navigation";
import { toast } from "sonner";
import { ErrorAlert, LoadingBlock } from "@/components/states";
import { TextReview } from "@/components/text-review";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field";
import { Textarea } from "@/components/ui/textarea";
import {
  SHORT_NAME, SOURCE_LABEL, adoptInstructions, byteCounter, changedFields, overLimit, sampleStart, sampleStop,
  shownVersions, type FieldKey, type InstructionForm,
} from "@/lib/agent-instructions";
import { ApiError, cairn } from "@/lib/cairn";
import type { AgentInstructions } from "@/lib/generated/AgentInstructions";
import { loginHref, SessionRequiredError } from "@/lib/session";

const COPY: Record<FieldKey, { title: string; help: string; preview: (text: string) => string; where: string }> = {
  session_instruction: {
    title: "Session instruction",
    help: "The Cairn hook supplies the full instruction with the session brief. Grok receives it with its first tool result.",
    preview: sampleStart,
    where: "Added after the brief",
  },
  stop_nudge: {
    title: "Stop reminder",
    help: "Sent once, when a session changed files and saved nothing. {files} becomes the number of edited files. Set this to off to disable the ask.",
    preview: (text) => sampleStop(text),
    where: "Shown to the agent at Stop (with 3 edited files here)",
  },
  chat_instruction: {
    title: "Hermes chat instruction",
    help: "Hermes receives this on the first prompt of each Cairn gateway chat session.",
    preview: sampleStart,
    where: "Added after the chat brief",
  },
};

/**
 * The agent instruction texts at one scope: the global ones (`agent-instructions`) or a
 * project's overrides (`projects/<id>/agent-instructions`). Everyone reads; `canEdit` is only what
 * the server will accept, and the server checks it again.
 */
export function AgentInstructionsEditor({
  path,
  scope,
  canEdit,
  projectId,
}: {
  path: string;
  scope: "global" | "project";
  canEdit: boolean;
  /** Set at the project scope. */
  projectId?: string;
}) {
  const router = useRouter();
  const [form, setForm] = useState<InstructionForm | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [attempt, setAttempt] = useState(0);

  const adopt = useCallback((next: AgentInstructions, saved?: FieldKey[]) => {
    setForm((current) => adoptInstructions(current, next, saved));
    setLoadError(null);
  }, []);
  const reload = () => setAttempt((n) => n + 1);
  const edit = (key: FieldKey, text: string) =>
    setForm((current) => current && { ...current, draft: { ...current.draft, [key]: text } });
  /** Drops the typed text of one box for the saved one. */
  const takeSaved = (key: FieldKey) =>
    setForm((current) => current && {
      ...current,
      draft: { ...current.draft, [key]: current.data[key]?.own ?? "" },
      moved: { ...current.moved, [key]: false },
    });

  useEffect(() => {
    let cancelled = false;
    cairn<AgentInstructions>(path)
      .then((next) => {
        if (!cancelled) adopt(next);
      })
      .catch((cause: unknown) => {
        if (cancelled) return;
        if (cause instanceof SessionRequiredError) router.replace(loginHref());
        else setLoadError(cause instanceof Error ? cause.message : "Could not load the agent instructions.");
      });
    return () => {
      cancelled = true;
    };
  }, [path, attempt, adopt, router]);

  /** `fromForm` saves what is typed; a reset or bring-back leaves the boxes as they are. */
  async function save(body: Partial<Record<FieldKey, string>>, done: string, fromForm = false) {
    if (!form) return;
    const keys = Object.keys(body) as FieldKey[];
    setBusy(true);
    setSaveError(null);
    try {
      adopt(
        await cairn<AgentInstructions>(path, {
          method: "POST",
          body: JSON.stringify({ ...body, versions: shownVersions(form.data, keys) }),
        }),
        fromForm ? keys : [],
      );
      toast.success(done);
    } catch (cause) {
      if (cause instanceof SessionRequiredError) router.replace(loginHref());
      else if (cause instanceof ApiError && cause.code === "text_changed") {
        setSaveError("Nothing was saved: a text changed while you were editing. Your text is still here.");
        reload();
      } else setSaveError(cause instanceof Error ? cause.message : "Could not save.");
    } finally {
      setBusy(false);
    }
  }

  const retry = () => { setLoadError(null); reload(); };
  if (!form) {
    return loadError
      ? <ErrorAlert message={loadError} onRetry={retry} />
      : <LoadingBlock label="Loading agent instructions" rows={3} />;
  }
  const { data, draft, moved } = form;

  const changes = changedFields(draft, {
    session_instruction: data.session_instruction.own,
    stop_nudge: data.stop_nudge.own,
    chat_instruction: data.chat_instruction?.own ?? null,
  });
  const invalid = (Object.keys(draft) as FieldKey[]).some((key) => overLimit(draft[key], data.max_bytes));
  const clearLabel = scope === "project" ? "Clear override" : "Reset to default";

  return (
    <div className="flex max-w-2xl flex-col gap-6">
      <p className="text-sm text-muted-foreground">
        {scope === "project"
          ? "These apply to agents working in this project. A field you leave empty uses the global text, then the built-in default."
          : "Projects can override the session instruction and Stop reminder. A field you leave empty uses the built-in default."}{" "}
        {canEdit
          ? ""
          : scope === "project"
            ? "Only the project's owner or a server admin can change them."
            : "Only a server admin can change them."}
      </p>
      {(Object.keys(COPY) as FieldKey[]).map((key) => {
        const field = data[key];
        if (!field) return null;
        const copy = COPY[key];
        const typed = draft[key].trim();
        const shown = typed || field.inherited;
        const id = `${scope}-${key}`;
        return (
          <section key={key} className="flex flex-col gap-3">
            <Field>
              <div className="flex flex-wrap items-center gap-2">
                <FieldLabel htmlFor={id}>{copy.title}</FieldLabel>
                <Badge variant="secondary">Using {SOURCE_LABEL[field.source]}</Badge>
              </div>
              <FieldDescription>{copy.help}</FieldDescription>
              <Textarea
                id={id}
                value={draft[key]}
                placeholder={field.inherited}
                disabled={!canEdit || busy}
                aria-invalid={overLimit(draft[key], data.max_bytes)}
                aria-describedby={`${id}-count`}
                rows={4}
                onChange={(event) => edit(key, event.target.value)}
              />
              <p
                id={`${id}-count`}
                className={`text-xs tabular-nums ${overLimit(draft[key], data.max_bytes) ? "text-destructive" : "text-muted-foreground"}`}
              >
                {byteCounter(draft[key], data.max_bytes)}
              </p>
            </Field>
            {moved[key] ? (
              <div role="note" className="flex flex-col gap-2 rounded-lg border border-destructive/50 p-3 text-sm">
                <p>Changed while you were editing. Your text is still in the box, and Save replaces the newer one:</p>
                <pre className="whitespace-pre-wrap rounded-lg bg-muted/40 p-3 [overflow-wrap:anywhere]">
                  {field.own ?? `No own text. In use now: ${field.inherited}`}
                </pre>
                <div>
                  <Button type="button" variant="outline" size="sm" className="max-sm:min-h-11" disabled={busy} onClick={() => takeSaved(key)}>
                    Use the newer text
                  </Button>
                </div>
              </div>
            ) : null}
            <div className="flex flex-col gap-1">
              <p className="text-xs font-medium text-muted-foreground">Preview: {copy.where}</p>
              <pre className="whitespace-pre-wrap rounded-lg border bg-muted/40 p-3 text-sm [overflow-wrap:anywhere]">
                {copy.preview(shown)}
              </pre>
            </div>
            {canEdit && field.own ? (
              <div>
                <Button type="button" variant="outline" size="sm" className="max-sm:min-h-11" disabled={busy} onClick={() => void save({ [key]: "" }, `${copy.title} reset`)}>
                  {clearLabel}
                </Button>
              </div>
            ) : null}
            <TextReview
              name={`instruction:${SHORT_NAME[key]}`}
              projectId={projectId}
              revision={`${field.version}:${field.text}`}
              onDecided={reload}
              onStale={reload}
              saving={busy}
              onRestore={canEdit ? (text) => void save({ [key]: text }, `${copy.title} brought back`) : undefined}
            />
          </section>
        );
      })}
      {loadError ? <ErrorAlert message={loadError} onRetry={retry} /> : null}
      {saveError ? <ErrorAlert message={saveError} /> : null}
      {canEdit ? (
        <div>
          <Button
            type="button"
            className="max-sm:min-h-11"
            disabled={busy || invalid || Object.keys(changes).length === 0}
            onClick={() => void save(changes, "Agent instructions saved", true)}
          >
            Save
          </Button>
        </div>
      ) : null}
    </div>
  );
}
