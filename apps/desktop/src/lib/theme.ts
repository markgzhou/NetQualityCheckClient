/** R9 主题状态：唯一可信来源是 <html class="dark">，localStorage 只做持久化。 */

export type Theme = "light" | "dark";

export const THEME_STORAGE_KEY = "nqc.theme";

/** 读本地存储的主题；没存过、值非法、localStorage 不可用一律按亮色处理。 */
export function getStoredTheme(): Theme {
  try {
    return localStorage.getItem(THEME_STORAGE_KEY) === "dark" ? "dark" : "light";
  } catch {
    return "light";
  }
}

/** 把主题打到 DOM：dark class 驱动 styles.css 里 .dark 的令牌覆盖。 */
export function applyTheme(theme: Theme): void {
  const root = document.documentElement;
  root.classList.toggle("dark", theme === "dark");
  root.dataset.theme = theme;
}

/** 持久化并立即生效。localStorage 写失败（隐私模式 / 配额）不阻断视觉切换。 */
export function setStoredTheme(theme: Theme): void {
  try {
    localStorage.setItem(THEME_STORAGE_KEY, theme);
  } catch {
    // 忽略：本次会话内仍然生效，只是下次启动回到默认亮色。
  }
  applyTheme(theme);
}
