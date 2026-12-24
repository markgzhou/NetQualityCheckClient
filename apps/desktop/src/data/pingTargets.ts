/**
 * 探测目标清单 —— 按网络环境分组，用于判定「当前用户处在什么网络里」。
 *
 * 用途：桌面端做网络环境体检时，从每组里取目标跑 ICMP，按「哪些组通、哪些组不通」
 * 推断出口线路（例如：大陆组全通 + 海外组通 + 封锁组不通 → 正常大陆家宽；
 * 大陆组全通 + 海外组全不通 → 受限网络；海外组通而大陆组全不通 → 境外线路）。
 *
 * 约定：
 * - `host` 一律是 `netprobe --target` 能直接吃的**纯主机名或 IPv4**，不带 `https://`、不带路径；
 * - 只用域名或 IP，**不要**写成 URL —— 内核会自己取主机名，多一层转换只会让排障变复杂；
 * - 本文件只是数据，不含探测逻辑；探测走 `services/probe.ts` 的 `startProbe`（一次一个目标，MVP 单目标）；
 * - 增删目标只改这里，不要在页面里硬编码字符串。
 *
 * 实测基线（2026-12-21，Windows，本机家宽，`netprobe -n 2 -w 1500`）：
 * 大陆组与海外组全部 2/2 回包；封锁组四个域名全部 100% 丢包（DNS 可解析但 ICMP 无响应，符合预期）。
 * 这组数字只用于验证「清单本身是可 ping 的」，**不要**把它写成断言或阈值 —— 不同地区、不同运营商差异很大。
 */

/** 目标所属的网络环境分组。 */
export type PingTargetRegion = "mainland" | "overseas" | "blocked";

/**
 * 主界面的**方向轴**（ui-spec §3.1：左右两栏）。
 * 方向只决定「兜底延迟阈值取哪一个」（cn 300 ms / intl 800 ms），与身份无关。
 */
export type PingDirection = "cn" | "intl";

/** 目标的**职责轴**（与方向正交）。 */
export type PingRole = "quality" | "reachability";

/** 单个探测目标。 */
export interface PingTarget {
  /** 传给 `netprobe --target` 的原值：纯域名或 IPv4。 */
  host: string;
  /** 界面展示用的短名。 */
  label: string;
  /** 目标类型：域名需先解析，IP 直连，排障时用来区分「DNS 挂了」还是「网络不通」。 */
  kind: "domain" | "ip";
  /** 方向轴：cn = 国内线路，intl = 国际出口。 */
  direction: PingDirection;
  /**
   * 职责轴：quality 参与「延迟/丢包是否异常」的结论；
   * reachability 只用于回答「通不通」（封锁组在大陆 100% 丢包是预期，不该算异常）。
   */
  role: PingRole;
  /** 备注：归属、用途或已知限制。 */
  note?: string;
}

/**
 * 分组元信息（按界面展示顺序排列）。
 * `expectReachableInMainland` 是该组的**设计意图**，不是实测结果：
 * 大陆组与外网组在大陆网络下都应当可达；封锁组在大陆网络下应当不可达，
 * 一旦它通了，通常说明出口在境外（或走了代理）。
 */
export interface PingTargetGroup {
  region: PingTargetRegion;
  /** 界面分组标题。 */
  title: string;
  /** 一句话说明这组测的是什么。 */
  description: string;
  targets: PingTarget[];
}

/** 中国大陆常用站点与公共 DNS：检验国内线路的连通性与时延。 */
const MAINLAND_TARGETS: PingTarget[] = [
  { host: "mi.cn", label: "小米", kind: "domain", direction: "cn", role: "quality", note: "国内 CDN，回包稳定" },
  { host: "360.cn", label: "360", kind: "domain", direction: "cn", role: "quality" },
  { host: "weibo.com", label: "微博", kind: "domain", direction: "cn", role: "quality" },
  { host: "alipay.com", label: "支付宝", kind: "domain", direction: "cn", role: "quality" },
  { host: "www.10010.com", label: "中国联通", kind: "domain", direction: "cn", role: "quality", note: "运营商自有站点，可辅助判断线路归属" },
  { host: "223.5.5.5", label: "阿里公共DNS", kind: "ip", direction: "cn", role: "quality", note: "AliDNS，无域名解析环节" },
  { host: "119.29.29.29", label: "腾讯公共DNS", kind: "ip", direction: "cn", role: "quality", note: "DNSPod，无域名解析环节" },
];

/** 海外公共 DNS：检验国际出口是否可用、跨境时延多少。 */
const OVERSEAS_TARGETS: PingTarget[] = [
  { host: "8.8.8.8", label: "Google DNS", kind: "ip", direction: "intl", role: "quality", note: "国际出口基线，通常可 ping 通" },
  { host: "9.9.9.9", label: "Quad9 DNS", kind: "ip", direction: "intl", role: "quality" },
  { host: "1.1.1.1", label: "Cloudflare DNS", kind: "ip", direction: "intl", role: "quality", note: "跨境时延通常高于 8.8.8.8" },
];

/**
 * 在中国大陆被明确封锁的站点：作为「出口是否在境内」的反向探针。
 * 注意：这类域名可能被投毒解析到不可达地址，**100% 丢包是预期结果**，不是故障。
 * 因此 `role` 是 `reachability`：只在「全球畅通」身份下才展示，且不参与异常判定。
 */
const BLOCKED_TARGETS: PingTarget[] = [
  { host: "google.com", label: "Google", kind: "domain", direction: "intl", role: "reachability" },
  { host: "youtube.com", label: "YouTube", kind: "domain", direction: "intl", role: "reachability" },
  { host: "x.com", label: "X", kind: "domain", direction: "intl", role: "reachability" },
  { host: "chatgpt.com", label: "ChatGPT", kind: "domain", direction: "intl", role: "reachability" },
];

/** 按区域索引的目标表。 */
export const PING_TARGETS: Record<PingTargetRegion, PingTarget[]> = {
  mainland: MAINLAND_TARGETS,
  overseas: OVERSEAS_TARGETS,
  blocked: BLOCKED_TARGETS,
};

/** 按界面展示顺序排列的分组（实时探测页 / 体检页直接遍历这个数组）。 */
export const PING_TARGET_GROUPS: PingTargetGroup[] = [
  {
    region: "mainland",
    title: "中国大陆",
    description: "国内站点与公共 DNS，检验本地线路质量与时延",
    targets: MAINLAND_TARGETS,
  },
  {
    region: "overseas",
    title: "海外",
    description: "海外公共 DNS，检验国际出口与国际时延",
    targets: OVERSEAS_TARGETS,
  },
  {
    region: "blocked",
    title: "大陆封锁",
    description: "在大陆应不可达；能通通常说明出口在境外，100% 丢包属正常",
    targets: BLOCKED_TARGETS,
  },
];

/** 默认首测目标：国内、回包最稳的一个（不要换成封锁组，首次体验会很差）。 */
export const DEFAULT_PROBE_TARGET = "mi.cn";

/** 取某一组的目标（组不存在返回空数组，方便页面调用不必判空）。 */
export function targetsOf(region: PingTargetRegion): PingTarget[] {
  return PING_TARGETS[region] ?? [];
}

/** 按 host 查目标；找不到返回 `undefined`（用于历史记录回填展示名）。 */
export function findTarget(host: string): PingTarget | undefined {
  return PING_TARGET_GROUPS.flatMap((group) => group.targets).find((target) => target.host === host);
}

/**
 * 目标清单的唯一出处保证：下面这些扁平常量与查询函数都从上面的三组常量派生，
 * **不**另写一份目标 / 分组。大陆 7 + 海外 3 + 封锁 4 = 14 个目标。
 */

/** 全部 14 个目标（扁平、只读，顺序 = 分组展示顺序）。 */
export const ALL_PING_TARGETS: readonly PingTarget[] = [
  ...MAINLAND_TARGETS,
  ...OVERSEAS_TARGETS,
  ...BLOCKED_TARGETS,
];

/** 全部 14 个 host（扁平、只读）——下发目标集 / `set_monitor_targets` 时从这里取。 */
export const ALL_PING_HOSTS: readonly string[] = ALL_PING_TARGETS.map((target) => target.host);

/** host → 分组 的只读映射表（应用层分组判据的唯一下发来源）。 */
export const HOST_REGION_MAP: ReadonlyMap<string, PingTargetRegion> = new Map(
  PING_TARGET_GROUPS.flatMap((group) =>
    group.targets.map((target) => [target.host, group.region] as const),
  ),
);

/** 按 host 查所属分组；未知 host 返回 `undefined`。 */
export function regionOf(host: string): PingTargetRegion | undefined {
  return HOST_REGION_MAP.get(host);
}

/* ------------------------------------------------------------------ *
 * 方向轴（ui-spec §3.1 左右两栏的唯一出处）
 * ------------------------------------------------------------------ */

/** 方向元信息：栏标题、兜底延迟阈值归属、栏内子分组。 */
export interface DirectionMeta {
  key: PingDirection;
  title: string;
  subtitle: string;
  /** 拦截/不可达判定与延迟兜底阈值（ms）—— 只在这里定义一次。 */
  latencyFallbackMs: number;
  /** 栏内子分组（质量组 / 可达性组），顺序即展示顺序。 */
  sections: { role: PingRole; title: string; hint: string; targets: readonly PingTarget[] }[];
}

/** 两个方向（左=国内，右=国际）。 */
export const DIRECTIONS: readonly DirectionMeta[] = [
  {
    key: "cn",
    title: "中国大陆方向",
    subtitle: "国内站点与公共 DNS，看本地线路质量",
    latencyFallbackMs: 300,
    sections: [
      {
        role: "quality",
        title: "质量监测",
        hint: "延迟、丢包、断连都参与判定",
        targets: MAINLAND_TARGETS,
      },
    ],
  },
  {
    key: "intl",
    title: "国际方向",
    subtitle: "国际出口与海外站点，看跨境质量",
    latencyFallbackMs: 800,
    sections: [
      {
        role: "quality",
        title: "质量监测",
        hint: "延迟、丢包、断连都参与判定",
        targets: OVERSEAS_TARGETS,
      },
      {
        role: "reachability",
        title: "敏感站点（仅参考）",
        hint: "大陆网络下不可达属预期；只回答「通不通」，不算异常",
        targets: BLOCKED_TARGETS,
      },
    ],
  },
];

/** 方向 → 目标（扁平）。 */
export const TARGETS_BY_DIRECTION: Record<PingDirection, readonly PingTarget[]> = {
  cn: DIRECTIONS[0].sections.flatMap((section) => section.targets),
  intl: DIRECTIONS[1].sections.flatMap((section) => section.targets),
};

/** 按 host 查方向；未知 host 返回 `undefined`。 */
export function directionOf(host: string): PingDirection | undefined {
  return ALL_PING_TARGETS.find((target) => target.host === host)?.direction;
}

/** 按 host 查职责；未知 host 返回 `undefined`。 */
export function roleOf(host: string): PingRole | undefined {
  return ALL_PING_TARGETS.find((target) => target.host === host)?.role;
}
