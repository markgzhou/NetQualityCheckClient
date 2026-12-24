import type { JudgeResult } from "../../services/judge";

/** 判定结果的统一视觉映射：状态名只描述现象，配色也只表达严重度。 */
export type VerdictTone = "ok" | "warn" | "bad" | "muted";

export function toneOf(result: JudgeResult): VerdictTone {
  switch (result.lossState) {
    case "normal":
      return result.latencyState === "stable" ? "ok" : "warn";
    case "mild_loss":
      return "warn";
    case "severe_loss":
    case "unreachable":
    case "intermittent":
      return "bad";
    case "no_sample":
    default:
      return "muted";
  }
}

export const toneText: Record<VerdictTone, string> = {
  ok: "text-success",
  warn: "text-warning",
  bad: "text-destructive",
  muted: "text-muted-foreground",
};

export const toneBar: Record<VerdictTone, string> = {
  ok: "bg-success",
  warn: "bg-warning",
  bad: "bg-destructive",
  muted: "bg-muted-foreground",
};

export const toneRing: Record<VerdictTone, string> = {
  ok: "var(--success)",
  warn: "var(--warning)",
  bad: "var(--destructive)",
  muted: "var(--muted-foreground)",
};

/** 判定胶囊：一行目标右侧的那块小标签。 */
export function VerdictPill({ result }: { result: JudgeResult }) {
  const tone = toneOf(result);
  return (
    <span
      className={`shrink-0 rounded-full px-2 py-0.5 text-[11px] font-medium ${
        tone === "ok"
          ? "bg-success/10 text-success"
          : tone === "warn"
            ? "bg-warning/10 text-warning"
            : tone === "bad"
              ? "bg-destructive/10 text-destructive"
              : "bg-muted text-muted-foreground"
      }`}
      title={result.text}
    >
      {shortLabel(result)}
    </span>
  );
}

/** 胶囊里只放 2–4 个字，完整句子留给结论区与详情页。 */
export function shortLabel(result: JudgeResult): string {
  switch (result.lossState) {
    case "normal":
      return result.latencyState === "elevated"
        ? "延迟偏高"
        : result.latencyState === "fluctuating"
          ? "延迟波动"
          : "正常";
    case "mild_loss":
      return "轻度丢包";
    case "severe_loss":
      return "严重丢包";
    case "unreachable":
      return "不可达";
    case "intermittent":
      return "间歇断连";
    default:
      return "采样中";
  }
}

/** 延迟格子：`1.1.1.1` 这类 IP 显示原值，域名显示短名。 */
export function formatMs(value: number | null): string {
  if (value === null) return "—";
  if (value < 10) return `${value.toFixed(1)} ms`;
  return `${Math.round(value)} ms`;
}

/** 成功率显示：`null` 显示 `—`，其余保留一位小数（1.0 就是 1.0，不做四舍五入掩盖）。 */
export function formatRate(value: number | null): string {
  if (value === null) return "—";
  return `${(value * 100).toFixed(1)}%`;
}

/** 时长：`1:02:03` 这种紧凑格式，主界面不占宽。 */
export function formatUptime(ms: number): string {
  const total = Math.floor(ms / 1000);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  return `${m}:${String(s).padStart(2, "0")}`;
}
