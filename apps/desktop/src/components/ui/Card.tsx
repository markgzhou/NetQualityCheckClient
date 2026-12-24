import type { HTMLAttributes } from "react";

export function Card({ className = "", ...props }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      className={`rounded-xl border border-border bg-card p-4 text-card-foreground shadow-sm ${className}`}
      {...props}
    />
  );
}
