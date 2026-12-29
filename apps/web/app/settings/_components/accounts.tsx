"use client";

import { useCallback, useEffect, useMemo, useState } from "react";
import { useRouter } from "next/navigation";
import { MoreHorizontalIcon, PlusIcon, ShieldAlertIcon, UsersIcon } from "lucide-react";
import { toast } from "sonner";
import { DataTable, type DataColumn } from "@/components/data-table";
import { checkNewPassword, FormDialog, MIN_PASSWORD } from "@/components/form-dialog";
import { ErrorAlert } from "@/components/states";
import { Avatar, AvatarFallback } from "@/components/ui/avatar";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty";
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { Time } from "@/components/time";
import { useAccount } from "@/hooks/use-account";
import { useResetOnHide } from "@/hooks/use-reset-on-hide";
import { cairn } from "@/lib/cairn";
import { loginHref, SessionRequiredError } from "@/lib/session";
import type { Account } from "@/lib/generated/Account";
import { accessAction, canReceiveProjects, closeRequest, openRequest, statusLabel, withAccount } from "../_lib/account-access";

/** Menu items are at least 44 px high on a phone. */
const MENU_ITEM = "min-h-11 sm:min-h-8";

function PasswordFields({ label = "Password", prefix }: { label?: string; prefix: string }) {
  return (
    <>
      <Field>
        <FieldLabel htmlFor={`${prefix}-password`}>{label}</FieldLabel>
        <Input
          id={`${prefix}-password`}
          name="password"
          type="password"
          autoComplete="new-password"
          required
        />
        <FieldDescription>At least {MIN_PASSWORD} characters.</FieldDescription>
      </Field>
      <Field>
        <FieldLabel htmlFor={`${prefix}-confirm`}>Confirm password</FieldLabel>
        <Input
          id={`${prefix}-confirm`}
          name="confirm"
          type="password"
          autoComplete="new-password"
          required
        />
      </Field>
    </>
  );
}

function RoleBadge({ account }: { account: Account }) {
  return account.is_admin ? <Badge variant="brand">Admin</Badge> : <Badge variant="outline">User</Badge>;
}

function StatusBadge({ account }: { account: Account }) {
  return (
    <Badge variant={account.status === "disabled" ? "destructive" : "success"}>{statusLabel(account)}</Badge>
  );
}

export function Accounts() {
  const router = useRouter();
  const account = useAccount();
  const [rows, setRows] = useState<Account[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [transferring, setTransferring] = useState<Account | null>(null);
  const [resetting, setResetting] = useState<Account | null>(null);
  const [closing, setClosing] = useState<Account | null>(null);
  const [opening, setOpening] = useState<Account | null>(null);
  const admin = account?.is_admin === true;

  useResetOnHide(() => {
    setRows(null);
    setError(null);
    setCreating(false);
    setResetting(null);
    setTransferring(null);
    setClosing(null);
    setOpening(null);
  });

  const load = useCallback(async () => {
    try {
      setRows(await cairn<Account[]>("auth/accounts"));
      setError(null);
    } catch (cause) {
      if (cause instanceof SessionRequiredError) {
        router.replace(loginHref());
        return;
      }
      setError(`Accounts could not be loaded. ${cause instanceof Error ? cause.message : "Check that the server is running, then retry."}`);
    }
  }, [router]);

  useEffect(() => {
    if (admin) {
      // eslint-disable-next-line react-hooks/set-state-in-effect
      void load();
    }
  }, [admin, load]);

  const columns = useMemo<DataColumn<Account>[]>(
    () => [
      {
        id: "email",
        header: "Email",
        accessorFn: (row) => row.email,
        cell: ({ row }) => (
          <div className="flex min-w-0 items-center gap-2.5">
            <Avatar className="size-6 rounded-md">
              <AvatarFallback className="rounded-md text-xs">
                {row.original.email.slice(0, 1).toUpperCase()}
              </AvatarFallback>
            </Avatar>
            <div className="min-w-0">
              <span className="text-sm break-all">{row.original.email}</span>
              {/* A phone has no room for the Role and Status columns. */}
              <div className="mt-1 flex flex-wrap gap-1 sm:hidden">
                <RoleBadge account={row.original} />
                <StatusBadge account={row.original} />
              </div>
            </div>
          </div>
        ),
      },
      {
        id: "role",
        header: "Role",
        accessorFn: (row) => (row.is_admin ? "Admin" : "User"),
        cell: ({ row }) => <RoleBadge account={row.original} />,
        meta: { className: "hidden sm:table-cell" },
      },
      {
        id: "status",
        header: "Status",
        accessorFn: statusLabel,
        cell: ({ row }) => <StatusBadge account={row.original} />,
        meta: { className: "hidden sm:table-cell" },
      },
      {
        id: "created",
        header: "Created",
        accessorFn: (row) => Number(row.created_at),
        cell: ({ row }) => (
          <Time value={row.original.created_at} className="text-xs whitespace-nowrap text-muted-foreground" />
        ),
        meta: { className: "hidden sm:table-cell" },
      },
      {
        id: "actions",
        header: () => <span className="sr-only">Actions</span>,
        enableSorting: false,
        cell: ({ row }) => (
          <div className="flex justify-end">
            <DropdownMenu>
              <DropdownMenuTrigger
                render={
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    className="size-11 sm:size-7"
                    aria-label={`Actions for ${row.original.email}`}
                  />
                }
              >
                <MoreHorizontalIcon />
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-56">
                <DropdownMenuItem className={MENU_ITEM} onClick={() => setResetting(row.original)}>
                  Reset password
                </DropdownMenuItem>
                {canReceiveProjects(row.original) ? (
                  <DropdownMenuItem className={MENU_ITEM} onClick={() => setTransferring(row.original)}>
                    Transfer project ownership
                  </DropdownMenuItem>
                ) : null}
                {accessAction(row.original) === "close" ? (
                  <>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem
                      variant="destructive"
                      className={MENU_ITEM}
                      onClick={() => setClosing(row.original)}
                    >
                      Close account
                    </DropdownMenuItem>
                  </>
                ) : null}
                {accessAction(row.original) === "open" ? (
                  <>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem className={MENU_ITEM} onClick={() => setOpening(row.original)}>
                      Open again
                    </DropdownMenuItem>
                  </>
                ) : null}
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        ),
        meta: { className: "w-10" },
      },
    ],
    [],
  );

  return (
    <div className="flex flex-col gap-4">
      <p className="max-w-prose text-sm text-muted-foreground">
        Everyone who can sign in to this Cairn server. Register accounts for teammates and reset a password when someone is locked out.
      </p>
      {account === undefined ? (
        <div role="status">
          <span className="sr-only">Loading…</span>
          <Skeleton className="h-64 w-full" />
        </div>
      ) : admin ? (
        <>
          {error ? <ErrorAlert message={error} onRetry={() => void load()} /> : null}
          {rows === null && !error ? (
            <div role="status">
              <span className="sr-only">Loading accounts…</span>
              <Skeleton className="h-64 w-full" />
            </div>
          ) : null}
          {rows ? (
            <DataTable
              label="accounts"
              data={rows}
              columns={columns}
              getRowId={(row) => row.person_id}
              filterPlaceholder="Filter accounts"
              initialSort={[{ id: "created", desc: true }]}
              toolbar={
                <Button type="button" className="min-h-11 sm:ml-auto sm:min-h-8" onClick={() => setCreating(true)}>
                  <PlusIcon />
                  Register account
                </Button>
              }
              empty={
                <Empty className="border-0 p-6">
                  <EmptyHeader>
                    <EmptyMedia variant="icon">
                      <UsersIcon />
                    </EmptyMedia>
                    <EmptyTitle>No accounts</EmptyTitle>
                  </EmptyHeader>
                </Empty>
              }
            />
          ) : null}
        </>
      ) : (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ShieldAlertIcon />
            </EmptyMedia>
            <EmptyTitle>Admins only</EmptyTitle>
            <EmptyDescription role="alert">Only an admin can manage accounts.</EmptyDescription>
          </EmptyHeader>
        </Empty>
      )}

      <FormDialog
        open={creating}
        onOpenChange={setCreating}
        title="Register account"
        description="They sign in with this email and password. Your own session is not changed."
        submitLabel="Register account"
        onSubmit={async (data) => {
          const email = String(data.get("email")).trim();
          const password = String(data.get("password"));
          checkNewPassword(password, String(data.get("confirm")));
          await cairn("auth/register", {
            method: "POST",
            body: JSON.stringify({ email, password }),
          });
          toast.success(`Account registered for ${email}`);
          await load();
        }}
      >
        <Field>
          <FieldLabel htmlFor="new-user-email">Email</FieldLabel>
          <Input id="new-user-email" name="email" type="email" autoComplete="off" required />
        </Field>
        <PasswordFields prefix="new-user" />
      </FormDialog>

      <FormDialog
        open={resetting !== null}
        onOpenChange={(open) => !open && setResetting(null)}
        title="Reset password"
        description={
          <>
            Set a new password for{" "}
            <span className="font-medium break-all text-foreground">{resetting?.email}</span>. This
            revokes their web sessions, so they must sign in again with the new password.
            {resetting?.status === "disabled" ? " The account stays closed until you open it again." : null}
          </>
        }
        submitLabel="Reset password"
        onSubmit={async (data) => {
          if (!resetting) {
            return;
          }
          const password = String(data.get("password"));
          checkNewPassword(password, String(data.get("confirm")));
          await cairn(`auth/accounts/${encodeURIComponent(resetting.person_id)}/password`, {
            method: "POST",
            body: JSON.stringify({ password }),
          });
          toast.success(
            `Password reset for ${resetting.email}. They are signed out of web sessions.`,
          );
        }}
      >
        <PasswordFields label="New password" prefix="reset" />
      </FormDialog>
      <FormDialog
        open={closing !== null}
        onOpenChange={(open) => !open && setClosing(null)}
        title="Close account"
        description={
          <>
            Close <span className="font-medium break-all text-foreground">{closing?.email}</span>? It
            takes effect at once.
          </>
        }
        submitLabel="Close account"
        onSubmit={async () => {
          if (!closing) return;
          const updated = await cairn<Account>(...closeRequest(closing));
          setRows((current) => current && withAccount(current, updated));
          toast.success(`Account closed: ${updated.email}`);
        }}
      >
        <ul className="flex list-disc flex-col gap-2 pl-4 text-sm">
          <li>Stops now: signing in, the web console and every connected computer and agent.</li>
          <li>
            Stays: memories, projects, skills and notes. What this account shared stays readable for
            others.
          </li>
          <li>Captures wait on the computer and are sent after the account is open again.</li>
          <li>To undo this, choose Open again.</li>
        </ul>
      </FormDialog>
      <FormDialog
        open={opening !== null}
        onOpenChange={(open) => !open && setOpening(null)}
        title="Open again"
        description={
          <>
            <span className="font-medium break-all text-foreground">{opening?.email}</span> can sign in
            again with the current password. Connected devices work again by themselves. A removed device
            stays removed.
          </>
        }
        submitLabel="Open again"
        onSubmit={async (data) => {
          if (!opening) return;
          const updated = await cairn<Account>(...openRequest(opening, data));
          setRows((current) => current && withAccount(current, updated));
          toast.success(`Account open again: ${updated.email}`);
        }}
      >
        <div>
          <Label className="flex min-h-11 items-center gap-2 text-sm leading-snug">
            <input
              type="checkbox"
              name="disconnect_devices"
              className="size-4 shrink-0"
              aria-describedby="disconnect-devices-hint"
            />
            Disconnect all devices of this account
          </Label>
          <FieldDescription id="disconnect-devices-hint">
            Choose this if a device was lost or stolen; each computer must then be connected again.
          </FieldDescription>
        </div>
      </FormDialog>
      <FormDialog
        open={transferring !== null}
        onOpenChange={(open) => !open && setTransferring(null)}
        title="Transfer project ownership"
        description={`Make ${transferring?.email ?? "this account"} the owner of a project they already belong to. This records an audit event.`}
        submitLabel="Transfer ownership"
        onSubmit={async (data) => {
          if (!transferring) return;
          const projectId = String(data.get("projectId")).trim();
          await cairn(`projects/${encodeURIComponent(projectId)}/ownership`, {
            method: "POST",
            body: JSON.stringify({ personId: transferring.person_id }),
          });
          toast.success("Project ownership transferred.");
        }}
      >
        <Field>
          <FieldLabel htmlFor="transfer-project-id">Project ID</FieldLabel>
          <Input id="transfer-project-id" name="projectId" required autoComplete="off" />
        </Field>
      </FormDialog>
    </div>
  );
}
