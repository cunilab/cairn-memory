import { useCallback, useEffect, useState } from "react";
import { useRouter } from "next/navigation";
import { useResetOnHide } from "@/hooks/use-reset-on-hide";
import { cairn, cairnPage } from "@/lib/cairn";
import { loginHref, SessionRequiredError } from "@/lib/session";
import type { AuditEvent } from "@/lib/generated/AuditEvent";
import { actionsLabelled } from "./events";

const PAGE = 50;

type State = { key: string; events: AuditEvent[]; full: boolean; error: string | null };

/**
 * One slice of the audit log, newest first: `actor` picks Cairn's own actions or the person's,
 * `types` narrows to some actions. Older pages pass the last row's `before` + `before_id`
 * (rows within one second would be lost with `before` alone).
 */
export function useAudit(actor: "system" | "person", types: readonly string[] = []) {
  const router = useRouter();
  const typeParam = types.join(",");
  const base = `auth/audit?limit=${PAGE}&actor=${actor}${typeParam ? `&type=${encodeURIComponent(typeParam)}` : ""}`;
  const [state, setState] = useState<State | null>(null);
  const [more, setMore] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const key = `${base}#${attempt}`;
  useResetOnHide(() => setState(null));

  const fail = useCallback(
    (cause: unknown, prefix: string) => {
      if (cause instanceof SessionRequiredError) {
        router.replace(loginHref());
        return null;
      }
      return `${prefix} ${cause instanceof Error ? cause.message : "Check that the server is running, then retry."}`;
    },
    [router],
  );

  useEffect(() => {
    let cancelled = false;
    cairn<AuditEvent[]>(base)
      .then((events) => !cancelled && setState({ key, events, full: events.length === PAGE, error: null }))
      .catch((cause: unknown) => {
        const error = cancelled ? null : fail(cause, "Activity could not be loaded.");
        if (error) setState({ key, events: [], full: false, error });
      });
    return () => {
      cancelled = true;
    };
  }, [base, key, fail]);

  const current = state?.key === key ? state : null;

  const loadOlder = useCallback(async () => {
    const last = current?.events.at(-1);
    if (!current || !last) return;
    setMore(true);
    try {
      const older = await cairn<AuditEvent[]>(`${base}&before=${last.created_at}&before_id=${encodeURIComponent(last.audit_id)}`);
      setState((s) => (s && s.key === key ? { ...s, events: [...s.events, ...older], full: older.length === PAGE } : s));
    } catch (cause) {
      const error = fail(cause, "Older activity could not be loaded.");
      if (error) setState((s) => (s && s.key === key ? { ...s, error } : s));
    } finally {
      setMore(false);
    }
  }, [current, base, key, fail]);

  const retry = useCallback(() => {
    setState(null);
    setAttempt((n) => n + 1);
  }, []);

  return {
    events: current && !current.error ? current.events : null,
    error: current?.error ?? null,
    hasMore: current?.full ?? false,
    loadingMore: more,
    loadOlder,
    retry,
  };
}

type Numbered = { key: string; events: AuditEvent[]; total: number; error: string | null };

/** One numbered page of the audit log (`page` is 1-based) with the exact count of rows matching `text`. */
export function useAuditPage(actor: "system" | "person", page: number, pageSize: number, text = "") {
  const router = useRouter();
  const search = text.trim() ? `&q=${encodeURIComponent(text.trim())}&q_actions=${actionsLabelled(text).join(",")}` : "";
  const base = `auth/audit?actor=${actor}&total=true&limit=${pageSize}&offset=${(page - 1) * pageSize}${search}`;
  const [state, setState] = useState<Numbered | null>(null);
  const [attempt, setAttempt] = useState(0);
  useResetOnHide(() => setState(null));

  useEffect(() => {
    let cancelled = false;
    cairnPage<AuditEvent>(base)
      .then(({ items, total }) => !cancelled && setState({ key: base, events: items, total: total ?? items.length, error: null }))
      .catch((cause: unknown) => {
        if (cancelled) return;
        if (cause instanceof SessionRequiredError) {
          router.replace(loginHref());
          return;
        }
        const detail = cause instanceof Error ? cause.message : "Check that the server is running, then retry.";
        setState({ key: base, events: [], total: 0, error: `Activity could not be loaded. ${detail}` });
      });
    return () => {
      cancelled = true;
    };
  }, [base, attempt, router]);

  const retry = useCallback(() => {
    setState(null);
    setAttempt((n) => n + 1);
  }, []);

  // The previous page stays on screen while the next one loads.
  return { events: state && !state.error ? state.events : null, total: state?.total ?? 0, error: state?.error ?? null, retry };
}
