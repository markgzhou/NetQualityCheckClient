import type { HTMLAttributes } from "react";

type Tone = "neutral" | "running" | "completed" | "cancelled" | "failed";

const toneClasses: Record<Tone, string> = {
  neutral: "bg-muted text-muted-foreground",
  running: "bg-accent text-accent-foreground",
  completed: "bg-success/10 text-success",
  cancelled: "bg-warning/10 text-warning",
  failed: "bg-destructive/10 text-destructive",
};

interface BadgeProps extends HTMLAttributes<HTMLSpanElement> {
  tone?: Tone;
}

export function Badge({ tone = "neutral", className = "", ...props }: BadgeProps) {
  return (
    <span
      className={`inline-flex items-center rounded-full px-2.5 py-0.5 text-xs font-medium ${toneClasses[tone]} ${className}`}
      {...props}
    />
  );
}
