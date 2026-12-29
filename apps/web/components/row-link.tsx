import Link from "next/link";
import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

const ROW_LINK =
  "rounded-sm text-left font-medium wrap-anywhere text-foreground underline-offset-4 outline-none hover:underline focus-visible:ring-3 focus-visible:ring-ring/50";

/** The one look for a link that opens a row: plain text color, underline on hover. */
export function RowLink({
  href,
  onClick,
  className,
  children,
}: {
  href?: string;
  onClick?: () => void;
  className?: string;
  children: ReactNode;
}) {
  if (href) {
    return (
      <Link href={href} className={cn(ROW_LINK, className)}>
        {children}
      </Link>
    );
  }
  return (
    <button type="button" onClick={onClick} className={cn(ROW_LINK, className)}>
      {children}
    </button>
  );
}
