import Link from "next/link";
import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

const ROW_LINK =
  "rounded-sm text-left font-medium wrap-anywhere text-foreground underline-offset-4 outline-none hover:underline focus-visible:ring-3 focus-visible:ring-ring/50";

// Let normal words size auto-layout columns while capping unbroken titles.
const TABLE_ROW_LINK =
  "in-data-[slot=table-cell]:inline-block in-data-[slot=table-cell]:max-w-xs in-data-[slot=table-cell]:wrap-break-word lg:in-data-[slot=table-cell]:max-w-sm";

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
  const classes = cn(ROW_LINK, TABLE_ROW_LINK, className);
  if (href) {
    return (
      <Link href={href} className={classes}>
        {children}
      </Link>
    );
  }
  return (
    <button type="button" onClick={onClick} className={classes}>
      {children}
    </button>
  );
}
