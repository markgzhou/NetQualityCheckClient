import { useRef, useState } from "react";
import { MonitorPage } from "./pages/MonitorPage";
import { ProbePage } from "./pages/ProbePage";
import { SettingsPage } from "./pages/SettingsPage";
import { ThemeToggle } from "./components/ThemeToggle";
import { useProbeRun } from "./hooks/useProbeRun";
import { DEFAULT_RUN_PARAMS } from "./services/probe";

type Tab = "monitor" | "probe" | "settings";

const tabs: { key: Tab; label: string }[] = [
  { key: "monitor", label: "监测" },
  { key: "probe", label: "单次诊断" },
  { key: "settings", label: "设置" },
];

export function App() {
  const [tab, setTab] = useState<Tab>("monitor");
  // 单次诊断的 run 状态与事件订阅上提到 App：切 tab 卸载 ProbePage 时订阅不断、状态不重置。
  const probe = useProbeRun();
  // 「单次诊断」首次进入自动开跑（ui-spec §7.1，v0.21）：本次应用运行中只自动一次，
  // 之后来回切 tab 不再自动发包。用 ref 而非 state，置位同步生效、不触发重渲染。
  const probeAutoStarted = useRef(false);

  const onTabClick = (key: Tab) => {
    setTab(key);
    if (key === "probe" && !probeAutoStarted.current) {
      // 先置位再发起：同一渲染周期内的第二次点击（快速连点）会看到 true，不会再跑一轮。
      probeAutoStarted.current = true;
      void probe.start(DEFAULT_RUN_PARAMS);
    }
  };

  return (
    <div className="mx-auto flex h-full max-w-7xl flex-col bg-background px-5 py-3 text-foreground">
      <header className="mb-3 flex items-center gap-3 border-b border-border pb-2">
        <h1 className="text-[15px] font-semibold text-foreground">
          网络质量监测
        </h1>
        <nav className="flex gap-1">
          {tabs.map((item) => (
            <button
              key={item.key}
              onClick={() => onTabClick(item.key)}
              aria-pressed={tab === item.key}
              className={`rounded-md px-3 py-1 text-[13px] transition-colors ${
                tab === item.key
                  ? "border border-primary bg-primary font-semibold text-primary-foreground"
                  : "border border-transparent text-muted-foreground hover:text-foreground"
              }`}
            >
              {item.label}
            </button>
          ))}
        </nav>
        <div className="ml-auto">
          <ThemeToggle />
        </div>
      </header>
      <main className="min-h-0 flex-1">
        {tab === "monitor" ? (
          <MonitorPage />
        ) : tab === "probe" ? (
          <ProbePage probe={probe} />
        ) : (
          <SettingsPage />
        )}
      </main>
    </div>
  );
}
