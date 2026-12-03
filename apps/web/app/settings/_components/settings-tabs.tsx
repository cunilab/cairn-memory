"use client";

import { useAccount } from "@/hooks/use-account";
import { useTabParam } from "@/hooks/use-query-params";
import { AgentInstructionsEditor } from "@/components/agent-instructions-editor";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Accounts } from "./accounts";
import { DataTab } from "./data";
import { Devices } from "./devices";
import { AccountTab } from "./password";

const TABS = ["devices", "account", "data", "instructions", "accounts"] as const;
const ACCOUNT = [
  ["devices", "Devices"],
  ["account", "Profile"],
  ["data", "Data"],
] as const;
const ADMIN = [
  ["accounts", "Accounts"],
  ["instructions", "Agent instructions"],
] as const;

export function SettingsTabs() {
  const account = useAccount();
  const [tab, setTab] = useTabParam(TABS);
  const admin = account?.is_admin === true;
  const administration = admin ? ADMIN : [["instructions", "Agent instructions"] as const];
  const sections = [...ACCOUNT, ...administration];
  const sectionValue = sections.some((item) => item[0] === tab) ? tab : "devices";
  return (
    <div className="grid gap-4 md:grid-cols-[13rem_minmax(0,1fr)]">
      <nav aria-label="Settings sections" className="flex flex-col gap-3">
        <label className="grid gap-1 text-sm md:hidden">
          Section
          <Select
            items={sections.map(([value, label]) => ({ value, label }))}
            value={sectionValue}
            onValueChange={(next) => {
              if (next == null) return;
              setTab(next as (typeof TABS)[number]);
            }}
          >
            <SelectTrigger aria-label="Section" className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectGroup>
                <SelectLabel>Your account</SelectLabel>
                {ACCOUNT.map(([value, label]) => (
                  <SelectItem key={value} value={value}>{label}</SelectItem>
                ))}
              </SelectGroup>
              <SelectGroup>
                <SelectLabel>Administration</SelectLabel>
                {administration.map(([value, label]) => (
                  <SelectItem key={value} value={value}>{label}</SelectItem>
                ))}
              </SelectGroup>
            </SelectContent>
          </Select>
        </label>
        <div className="hidden flex-col gap-3 md:flex">
          <p className="text-xs font-medium text-muted-foreground">Your account</p>
          {ACCOUNT.map(([value, label]) => (
            <button key={value} type="button" aria-current={tab === value ? "page" : undefined} className="rounded-md px-2 py-1.5 text-left text-sm aria-[current=page]:bg-muted" onClick={() => setTab(value)}>
              {label}
            </button>
          ))}
          <p className="text-xs font-medium text-muted-foreground">Administration</p>
          {administration.map(([value, label]) => (
            <button key={value} type="button" aria-current={tab === value ? "page" : undefined} className="rounded-md px-2 py-1.5 text-left text-sm aria-[current=page]:bg-muted" onClick={() => setTab(value)}>
              {label}
            </button>
          ))}
        </div>
      </nav>
      <div className="min-w-0">
        {tab === "devices" ? <Devices /> : null}
        {tab === "account" ? <AccountTab /> : null}
        {tab === "data" ? <DataTab /> : null}
        {tab === "instructions" ? <AgentInstructionsEditor path="agent-instructions" scope="global" canEdit={admin} /> : null}
        {tab === "accounts" && admin ? <Accounts /> : null}
      </div>
    </div>
  );
}
