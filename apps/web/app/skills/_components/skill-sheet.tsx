"use client";

import { useEffect, useState, type FormEvent } from "react";
import { LoadingBlock } from "@/components/states";
import { TextReview } from "@/components/text-review";
import { Time } from "@/components/time";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet";
import { Textarea } from "@/components/ui/textarea";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { useAccount } from "@/hooks/use-account";
import { ApiError, cairn } from "@/lib/cairn";
import { useOpenMemory } from "@/hooks/use-query-params";
import type { SkillCard } from "@/lib/generated/SkillCard";
import type { SkillDetail } from "@/lib/generated/SkillDetail";
import type { SkillVersion } from "@/lib/generated/SkillVersion";
import { moveEdit, startEdit, type SkillEdit } from "@/lib/text-review";

export function postSkill<T>(path: string, body?: object): Promise<T> {
  return cairn<T>(`skills/${path}`, { method: "POST", body: body && JSON.stringify(body) });
}

export function SkillSheet({ id, onClose, onChange }: {
  id: string;
  onClose: () => void;
  onChange: (id: string) => void;
}) {
  const account = useAccount();
  const openMemory = useOpenMemory();
  const isNew = id === "new";
  const [skill, setSkill] = useState<SkillDetail>();
  const [history, setHistory] = useState<SkillVersion[]>([]);
  const [version, setVersion] = useState<number>();
  const [edit, setEdit] = useState<SkillEdit | undefined>(() => (isNew ? startEdit() : undefined));
  const editing = edit !== undefined;
  /** The typed vote note, `undefined` while it shows the saved one. */
  const [note, setNote] = useState<string>();
  const [rollback, setRollback] = useState(false);
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState("");

  useEffect(() => {
    if (isNew) return;
    let active = true;
    const query = version === undefined ? "" : `?version=${version}`;
    Promise.all([cairn<SkillDetail>(`skills/${id}${query}`), cairn<SkillVersion[]>(`skills/${id}/history`)])
      .then(([detail, versions]) => {
        if (active) {
          setSkill(detail);
          setHistory(versions);
          if (version === undefined) setEdit((current) => current && moveEdit(current, detail));
        }
      }).catch((failure: Error) => {
        if (active) setError(failure.message);
      });
    return () => { active = false; };
  }, [id, isNew, version, revision]);

  async function mutate(path: string, body?: object, toLatest = false) {
    setBusy(true);
    setError("");
    try {
      const result = await postSkill<SkillCard | null>(path, body);
      if (toLatest) setVersion(undefined);
      if (path === "feedback") setNote(undefined);
      setRevision((value) => value + 1);
      setEdit(undefined);
      setRollback(false);
      onChange(result?.id ?? id);
    } catch (failure) {
      if (failure instanceof ApiError && failure.code === "text_changed") {
        setError(path === "save"
          ? "Nothing was saved: this skill changed while you were editing. Your text is still here."
          : "Nothing was saved: this skill changed meanwhile. Check the version history, then save the rollback again.");
        // Read what is current now; the form stays as typed.
        setRevision((value) => value + 1);
      } else {
        setError((failure as Error).message);
      }
    } finally {
      setBusy(false);
    }
  }

  function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!edit) return;
    const body = { ...edit.draft, name: skill?.name ?? edit.draft.name };
    void mutate(isNew ? "create" : "save", isNew ? body : { ...body, version: edit.version }, true);
  }

  const type = (field: keyof SkillEdit["draft"]) => (event: { target: { value: string } }) => {
    const { value } = event.target;
    setEdit((current) => current && { ...current, draft: { ...current.draft, [field]: value } });
  };

  const archived = skill?.archived_at != null;
  const hasLoadedVersion = skill && (version === undefined || version === skill.version);
  const historical = skill && history[0]?.version !== skill.version;

  return (
    <Sheet open onOpenChange={(open) => { if (!open) onClose(); }}>
      <SheetContent className="w-full overflow-y-auto sm:max-w-xl">
        <SheetHeader>
          <SheetTitle>{isNew ? "New skill" : skill?.title ?? "Skill"}</SheetTitle>
          {skill && <SheetDescription>{skill.name} · Version {skill.version}</SheetDescription>}
        </SheetHeader>
        <div className="space-y-5 px-4 pb-4">
          {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
          {edit ? (
            <form className="space-y-3" onSubmit={save}>
              {edit.moved && skill ? (
                <div role="note" className="space-y-2 rounded-lg border border-destructive/50 p-3 text-sm">
                  <p>Version {skill.version} was saved while you were editing. Your text is still here; fields you had not changed show the newer text. Saving replaces version {skill.version}.</p>
                  <details>
                    <summary className="cursor-pointer font-medium max-sm:py-3">Read version {skill.version}</summary>
                    <p className="mt-2 [overflow-wrap:anywhere]">{skill.title}</p>
                    <p className="text-muted-foreground [overflow-wrap:anywhere]">{skill.description}</p>
                    <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-words rounded-lg border bg-muted p-3 font-mono text-xs">{skill.body}</pre>
                  </details>
                </div>
              ) : null}
              {isNew && <div className="space-y-1"><Label htmlFor="skill-name">Name</Label><Input id="skill-name" name="name" className="max-sm:min-h-11" required maxLength={64} pattern="[a-z0-9]+(-[a-z0-9]+)*" value={edit.draft.name} onChange={type("name")} /></div>}
              <div className="space-y-1"><Label htmlFor="skill-title">Title</Label><Input id="skill-title" name="title" className="max-sm:min-h-11" required maxLength={80} value={edit.draft.title} onChange={type("title")} /></div>
              <div className="space-y-1"><Label htmlFor="skill-description">Description</Label><Input id="skill-description" name="description" className="max-sm:min-h-11" required maxLength={240} value={edit.draft.description} onChange={type("description")} /></div>
              <div className="space-y-1"><Label htmlFor="skill-body">Markdown instructions</Label><Textarea id="skill-body" name="body" rows={12} required maxLength={32000} value={edit.draft.body} onChange={type("body")} /></div>
              <div className="space-y-1"><Label htmlFor="skill-change">Change note</Label><Input id="skill-change" name="change_note" className="max-sm:min-h-11" required maxLength={240} value={edit.draft.change_note} onChange={type("change_note")} /></div>
              <div className="flex gap-2">
                <Button type="submit" className="max-sm:min-h-11" disabled={busy}>{isNew ? "Create global skill" : "Save new version"}</Button>
                <Button type="button" variant="ghost" className="max-sm:min-h-11" disabled={busy} onClick={() => isNew ? onClose() : setEdit(undefined)}>Cancel</Button>
              </div>
            </form>
          ) : hasLoadedVersion ? (
            <>
              <p className="text-sm text-muted-foreground">{skill.description}</p>
              {!historical && skill.source ? (
                <p className="text-sm">
                  Source memory →{" "}
                  <Button type="button" variant="link" className="h-auto p-0 max-sm:min-h-11" onClick={() => openMemory(skill.source?.memory_id ?? null)}>
                    {skill.source.title}
                  </Button>
                  {skill.source.project_name ? <span className="text-muted-foreground"> · {skill.source.project_name}</span> : null}
                </p>
              ) : null}
              {skill.can_edit ? null : (
                <p className="text-sm text-muted-foreground">Only an admin or whoever created this skill can change it. Your agent can suggest a change.</p>
              )}
              <div className="flex flex-wrap gap-2">
                {skill.can_edit && !archived && !historical && <Button className="max-sm:min-h-11" onClick={() => { setError(""); setEdit(startEdit(skill)); }} disabled={busy}>Edit</Button>}
                {skill.can_edit && !archived && historical && <Button className="max-sm:min-h-11" onClick={() => setRollback(true)} disabled={busy}>Roll back to this version</Button>}
                {account?.is_admin ? (
                  <Button variant="outline" className="max-sm:min-h-11" disabled={busy}
                    onClick={() => void mutate(`${id}/${archived ? "restore" : "archive"}`)}>
                    {archived ? "Restore" : "Archive"}
                  </Button>
                ) : (
                  <Tooltip>
                    <TooltipTrigger render={<span tabIndex={0} />}>
                      <Button variant="outline" className="max-sm:min-h-11" disabled>{archived ? "Restore" : "Archive"}</Button>
                    </TooltipTrigger>
                    <TooltipContent>{archived ? "Only admins can restore skills" : "Only admins can archive skills"}</TooltipContent>
                  </Tooltip>
                )}
              </div>
              {rollback && (
                <form className="flex flex-wrap items-end gap-2" onSubmit={(event) => {
                  event.preventDefault();
                  const change_note = new FormData(event.currentTarget).get("change_note");
                  void mutate(`${id}/rollback`, { version: skill.version, current_version: history[0]?.version, change_note }, true);
                }}>
                  <div className="space-y-1"><Label htmlFor="rollback-note">Change note</Label><Input id="rollback-note" name="change_note" className="max-sm:min-h-11" maxLength={240} required /></div>
                  <Button type="submit" className="max-sm:min-h-11" disabled={busy}>Save rollback as a new version</Button>
                  <Button type="button" variant="ghost" className="max-sm:min-h-11" disabled={busy} onClick={() => setRollback(false)}>Cancel</Button>
                </form>
              )}
              {!historical && (
                <TextReview
                  name={skill.id}
                  revision={`${skill.version}:${revision}`}
                  onDecided={() => { setRevision((value) => value + 1); onChange(skill.id); }}
                  onStale={() => setRevision((value) => value + 1)}
                />
              )}
              <pre className="whitespace-pre-wrap break-words rounded-lg border bg-muted p-3 font-mono text-xs">{skill.body}</pre>
              <form className="space-y-2" onSubmit={(event) => {
                event.preventDefault();
                const action = (event.nativeEvent as SubmitEvent).submitter as HTMLButtonElement | null;
                if (action) void mutate("feedback", {
                  name_or_id: id, version: skill.version, vote: action.value,
                  note: new FormData(event.currentTarget).get("note"),
                });
              }}>
                {!archived && <div className="space-y-1"><Label htmlFor="skill-vote-note">Vote note (optional)</Label><Input id="skill-vote-note" name="note" className="max-sm:min-h-11" value={note ?? skill.my_note ?? ""} onChange={(event) => setNote(event.target.value)} maxLength={240} /></div>}
                <div className="flex gap-2">
                  <Button type="submit" variant="outline" className="max-sm:min-h-11" value="helpful" aria-pressed={skill.my_vote === "helpful"} disabled={archived || busy}>Helpful · {skill.votes.helpful}</Button>
                  <Button type="submit" variant="outline" className="max-sm:min-h-11" value="wrong" aria-pressed={skill.my_vote === "wrong"} disabled={archived || busy}>Wrong · {skill.votes.wrong}</Button>
                </div>
              </form>
            </>
          ) : !error && <LoadingBlock label="Loading skill…" rows={3} />}
          {history.length > 0 && !editing && (
            <section aria-labelledby="skill-history">
              <h2 id="skill-history" className="font-medium">Version history</h2>
              <ul className="mt-2 divide-y rounded-lg border">
                {history.map((item, index) => (
                  <li key={item.version} className="p-3 text-sm">
                    <Button size="sm" variant="link" className="h-auto p-0 max-sm:min-h-11" aria-current={skill?.version === item.version}
                      onClick={() => { setVersion(index === 0 ? undefined : item.version); setRollback(false); setNote(undefined); setError(""); }}>
                      Version {item.version}
                    </Button>
                    <p>{item.change_note}</p>
                    <p className="break-all text-xs text-muted-foreground"><Time value={item.created_at} /> · {item.author_id === account?.person_id ? "by you" : "by another person"}</p>
                  </li>
                ))}
              </ul>
            </section>
          )}
        </div>
      </SheetContent>
    </Sheet>
  );
}
