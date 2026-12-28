import { CircleAlertIcon, CircleCheckIcon, FolderIcon, GlobeIcon, ReplaceIcon, UserIcon } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import type { MemoryView } from "@/lib/generated/MemoryView";
import { cn } from "@/lib/utils";

function label(value: string): string {
  const text = value.replace(/_/g, " ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export function RoleBadge({ role }: { role: string }) {
  return <Badge variant={role === "owner" ? "brand" : "outline"}>{label(role)}</Badge>;
}

const SCOPE_ICON = { personal: UserIcon, project: FolderIcon, global: GlobeIcon } as const;

export function ScopeBadge({ scope }: { scope: string | null | undefined }) {
  if (!scope) {
    return <span className="text-muted-foreground">—</span>;
  }
  const Icon = SCOPE_ICON[scope as keyof typeof SCOPE_ICON];
  return (
    <Badge variant={scope === "project" ? "secondary" : "outline"}>
      {Icon ? <Icon aria-hidden /> : null}
      {label(scope)}
    </Badge>
  );
}

export function KindBadge({ kind }: { kind: string | null | undefined }) {
  if (!kind) {
    return <span className="text-muted-foreground">—</span>;
  }
  return <Badge variant="outline">{label(kind)}</Badge>;
}

export function SensitivityBadge({ sensitivity }: { sensitivity: string | null | undefined }) {
  if (!sensitivity) {
    return <span className="text-muted-foreground">—</span>;
  }
  const risky = sensitivity === "sensitive" || sensitivity === "secret";
  return (
    <Badge variant={risky ? "destructive" : sensitivity === "private" ? "secondary" : "outline"}>
      {label(sensitivity)}
    </Badge>
  );
}

export function DeviceStatusBadge({ status }: { status: string }) {
  return status === "revoked" ? (
    <Badge variant="destructive">Revoked</Badge>
  ) : (
    <Badge variant="success">Active</Badge>
  );
}

/** Freshness is a 0-100 score; the number is always text, the bar is decoration. */
export function Freshness({ value, className }: { value: number | null | undefined; className?: string }) {
  if (value === null || value === undefined) {
    return <span className="text-muted-foreground">—</span>;
  }
  return (
    <span className={cn("inline-flex items-center gap-2 tabular-nums", className)}>
      <span aria-hidden className="h-1 w-8 rounded-full bg-muted">
        <span
          className="block h-1 rounded-full bg-primary"
          style={{ width: `${Math.max(0, Math.min(100, value))}%` }}
        />
      </span>
      {value}
    </span>
  );
}

/** Identifiers stay mono and wrap; the full value is always in the title and the accessible text. */
export function IdText({ id, className }: { id: string; className?: string }) {
  return <code className={cn("font-mono text-xs break-all text-muted-foreground", className)}>{id}</code>;
}

const STATUS = {
  active: { text: "Active", icon: CircleCheckIcon, variant: "success", tip: "Agents can find this memory." },
  stale: { text: "Stale", icon: CircleAlertIcon, variant: "brand", tip: "Cairn doubts this memory." },
  superseded: { text: "Superseded", icon: ReplaceIcon, variant: "outline", tip: "Replaced by a newer memory." },
} as const;

/** Memory status: icon and text, never colour alone. `cause` explains a stale memory. */
export function StatusBadge({ status, cause }: { status: string; cause?: string | null }) {
  const shown = status === "active" && cause ? "stale" : status;
  const entry = STATUS[shown as keyof typeof STATUS];
  if (!entry) {
    return <Badge variant="outline">{label(shown)}</Badge>;
  }
  const Icon = entry.icon;
  const tip = shown === "stale" && cause ? `Cairn doubts this: ${cause}` : entry.tip;
  return (
    <Tooltip>
      <TooltipTrigger render={<span tabIndex={0} className="w-fit rounded-md outline-none focus-visible:ring-3 focus-visible:ring-ring/50" />}>
        <Badge variant={entry.variant}>
          <Icon aria-hidden />
          {entry.text}
        </Badge>
      </TooltipTrigger>
      <TooltipContent>{tip}</TooltipContent>
    </Tooltip>
  );
}

export function MemoryState({ memory }: { memory: Pick<MemoryView, "status" | "trust_level" | "stale_cause" | "usage"> }) {
  return (
    <>
      <StatusBadge status={memory.status} />
      <span className="text-xs text-muted-foreground">
        <span className="sr-only">Trust </span>{label(memory.trust_level)}
      </span>
      {memory.stale_cause ? <Badge variant="outline">Stale</Badge> : null}
      {memory.usage.muted ? <Badge variant="outline">Muted</Badge> : null}
    </>
  );
}
