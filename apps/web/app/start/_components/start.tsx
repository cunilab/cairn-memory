"use client";

import Link from "next/link";
import { FormEvent, useEffect, useState } from "react";
import { CheckIcon, TriangleAlertIcon } from "lucide-react";
import { CairnLogo } from "@/components/cairn-logo";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Spinner } from "@/components/ui/spinner";
import { ApiError, cairn } from "@/lib/cairn";
import type { LoadedBackup } from "@/lib/generated/LoadedBackup";
import type { StartPage } from "@/lib/generated/StartPage";

type View = "checking" | "gone" | "down" | "account" | "password" | "backup" | "made" | "changed" | "loaded";

/** After this long without news, the install line was closed on the server. */
const QUIET_MS = 60_000;

const post = <T,>(path: string, body: unknown) => cairn<T>(path, { method: "POST", body: JSON.stringify(body) });

export function Start() {
  const [secret, setSecret] = useState("");
  const [view, setView] = useState<View>("checking");
  const [page, setPage] = useState<StartPage | null>(null);
  const [loaded, setLoaded] = useState<LoadedBackup | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const [quiet, setQuiet] = useState(false);

  useEffect(() => {
    const given = window.location.hash.slice(1);
    let active = true;
    post<StartPage>("v2/start/page", { secret: given })
      .then((found) => {
        if (!active) return;
        setSecret(given);
        setPage(found);
        setView(found.used ? (found.new_password ? "changed" : "made") : found.new_password ? "password" : "account");
      })
      .catch((cause) => {
        if (active) setView(cause instanceof ApiError && cause.status === 404 ? "gone" : "down");
      });
    return () => {
      active = false;
    };
  }, []);

  // The install line goes on by itself on the server and says here how it went.
  useEffect(() => {
    if (view !== "made" || page?.computer) return;
    const begun = Date.now();
    const timer = setInterval(() => {
      post<StartPage>("v2/start/page", { secret })
        .then((found) => setPage(found))
        .catch(() => {});
      setQuiet(Date.now() - begun > QUIET_MS);
    }, 1500);
    return () => clearInterval(timer);
  }, [view, page?.computer, secret]);

  async function run(work: () => Promise<View>) {
    setPending(true);
    setError(null);
    try {
      setView(await work());
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "That didn't work");
    } finally {
      setPending(false);
    }
  }

  function begin(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const given = new FormData(event.currentTarget);
    const isNew = view === "account";
    void run(async () => {
      const email = isNew ? String(given.get("email")) : null;
      await post("v2/start", { secret, email, password: String(given.get("password")) });
      return isNew ? "made" : "changed";
    });
  }

  function load(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const file = new FormData(event.currentTarget).get("file");
    if (!(file instanceof File)) return;
    void run(async () => {
      const headers = { "cairn-start": secret, "content-type": "application/octet-stream" };
      setLoaded(await cairn<LoadedBackup>("v2/start/backup", { method: "POST", body: file, headers }));
      return "loaded";
    });
  }

  const [title, about] = texts(view, loaded);
  return (
    <Card>
      <CardHeader>
        <CairnLogo className="mb-4" />
        <CardTitle className="text-xl">{title}</CardTitle>
        {about ? <CardDescription>{about}</CardDescription> : null}
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {view === "account" || view === "password" ? (
          <form onSubmit={begin}>
            <FieldGroup>
              {view === "account" ? (
                <Field>
                  <FieldLabel htmlFor="email">Email</FieldLabel>
                  <Input id="email" name="email" type="email" autoComplete="username" required />
                </Field>
              ) : null}
              <Field>
                <FieldLabel htmlFor="password">{view === "account" ? "Password" : "New password"}</FieldLabel>
                <Input id="password" name="password" type="password" autoComplete="new-password" minLength={12} required />
                <FieldDescription>At least 12 characters</FieldDescription>
              </Field>
              <Problem text={error} />
              <Button type="submit" size="lg" disabled={pending}>
                {pending ? <Spinner aria-hidden /> : null}
                {view === "account" ? "Create account" : "Save the new password"}
              </Button>
              {view === "account" ? (
                <Button type="button" variant="ghost" disabled={pending} onClick={() => { setError(null); setView("backup"); }}>
                  Use a backup
                </Button>
              ) : null}
            </FieldGroup>
          </form>
        ) : null}
        {view === "backup" ? (
          <form onSubmit={load}>
            <FieldGroup>
              <Field>
                <FieldLabel htmlFor="file">Backup</FieldLabel>
                <Input id="file" name="file" type="file" accept=".dump" required />
                <FieldDescription>On the old server: Settings, Server, Download a backup</FieldDescription>
              </Field>
              <Problem text={error} />
              <Button type="submit" size="lg" disabled={pending}>
                {pending ? <Spinner aria-hidden /> : null}
                {pending ? "Loading it…" : "Use this backup"}
              </Button>
              <Button type="button" variant="ghost" disabled={pending} onClick={() => { setError(null); setView("account"); }}>
                Create an account instead
              </Button>
            </FieldGroup>
          </form>
        ) : null}
        {view === "made" ? <Computer page={page} quiet={quiet} /> : null}
        {view === "made" || view === "changed" ? (
          <Button size="lg" nativeButton={false} render={<Link href="/" />}>Open Cairn</Button>
        ) : null}
        {view === "loaded" ? (
          <Button size="lg" nativeButton={false} render={<Link href="/login" />}>Sign in</Button>
        ) : null}
        {view === "down" ? (
          <Button size="lg" onClick={() => window.location.reload()}>Try again</Button>
        ) : null}
      </CardContent>
    </Card>
  );
}

function texts(view: View, loaded: LoadedBackup | null): [string, string | null] {
  switch (view) {
    case "checking":
      return ["Checking the link", null];
    case "gone":
      return ["This link doesn't work any more", "Each link works once, for 24 hours. Paste the install line on the server again for a new one."];
    case "down":
      return ["The server doesn't answer", null];
    case "account":
      return ["Create the first account", "You become the administrator of this server."];
    case "password":
      return ["Choose a new password", "For the administrator. All browsers sign in again."];
    case "backup":
      return ["Use a backup", "Its accounts and memories move to this server. Passwords and connected computers stay as they were."];
    case "made":
      return ["Your account is ready", null];
    case "changed":
      return ["The new password is saved", null];
    case "loaded":
      return ["Done", loaded ? `${loaded.memories.toLocaleString("en")} memories and ${loaded.accounts.toLocaleString("en")} accounts are here. Sign in as before.` : null];
  }
}

function Problem({ text }: { text: string | null }) {
  return text ? (
    <Alert variant="destructive">
      <AlertDescription className="text-destructive">{text}</AlertDescription>
    </Alert>
  ) : null;
}

function Computer({ page, quiet }: { page: StartPage | null; quiet: boolean }) {
  const computer = page?.computer;
  if (!computer) {
    return (
      <p className="flex items-center gap-2 text-sm text-muted-foreground" role="status">
        {quiet ? null : <Spinner aria-hidden />}
        {quiet ? "The install line has ended on the server. Paste it again to connect the agents there." : "Connecting the agents on the server's computer…"}
      </p>
    );
  }
  return (
    <div className="flex flex-col gap-2 text-sm" role="status">
      <Row good>
        {computer.connected.length > 0 ? `Connected: ${computer.connected.join(", ")}` : "No agent is installed on the server's computer"}
      </Row>
      <Row good={computer.works}>{computer.works ? "Saved a memory, and found it again" : "The test memory didn't come back"}</Row>
      {computer.problem ? <p className="text-muted-foreground">{computer.problem}</p> : null}
      <p className="mt-2 text-muted-foreground">Now tell your agent in a project: “Use Cairn in this project.”</p>
    </div>
  );
}

function Row({ good, children }: { good: boolean; children: React.ReactNode }) {
  const Icon = good ? CheckIcon : TriangleAlertIcon;
  return (
    <p className="flex items-center gap-2">
      <Icon className={good ? "size-4 text-primary" : "size-4 text-destructive"} aria-hidden />
      {children}
    </p>
  );
}
