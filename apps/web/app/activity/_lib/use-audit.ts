import { useCallback, useEffect, useState } from "react";
import { useRouter } from "next/navigation";
import { useResetOnHide } from "@/hooks/use-reset-on-hide";
import { cairnPage } from "@/lib/cairn";
import { loginHref, SessionRequiredError } from "@/lib/session";
import type { AuditEvent } from "@/lib/generated/AuditEvent";
import { actionsLabelled } from "./events";

type Numbered = { key: string; events: AuditEvent[]; total: number; error: string | null };

/** One numbered page of the audit log (`page` is 1-based) with the exact count of rows matching `text`. */
export function useAuditPage(actor: "system" | "person", page: number, pageSize: number, text = "", types: readonly string[] = []) {
  const router = useRouter();
  const search = text.trim() ? `&q=${encodeURIComponent(text.trim())}&q_actions=${actionsLabelled(text).join(",")}` : "";
  const typeParam = types.join(",");
  const base = `auth/audit?actor=${actor}&total=true&limit=${pageSize}&offset=${(page - 1) * pageSize}${search}${typeParam ? `&type=${encodeURIComponent(typeParam)}` : ""}`;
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
