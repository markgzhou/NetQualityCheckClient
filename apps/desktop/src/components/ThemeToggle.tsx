import { useState } from "react";
import { Moon, Sun } from "lucide-react";
import { getStoredTheme, setStoredTheme, type Theme } from "../lib/theme";

/** 顶栏右侧的亮/暗切换按钮：一个圆形 icon button。 */
export function ThemeToggle() {
  const [theme, setTheme] = useState<Theme>(getStoredTheme);

  const nextTheme: Theme = theme === "dark" ? "light" : "dark";
  const label = theme === "dark" ? "切换到亮色模式" : "切换到暗色模式";

  function handleToggle() {
    setTheme(nextTheme);
    setStoredTheme(nextTheme);
  }

  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      onClick={handleToggle}
      className="inline-flex h-8 w-8 items-center justify-center rounded-md border border-border text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
    >
      {theme === "dark" ? (
        <Sun size={16} strokeWidth={2} aria-hidden="true" />
      ) : (
        <Moon size={16} strokeWidth={2} aria-hidden="true" />
      )}
    </button>
  );
}
