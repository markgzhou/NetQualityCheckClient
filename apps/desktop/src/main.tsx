import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles.css";

const container = document.getElementById("root");
if (!container) {
  throw new Error("未找到 #root 挂载节点");
}

createRoot(container).render(
  <StrictMode>
    <App />
  </StrictMode>,
);

// 启动占位页移除（ui-spec v0.27 §8.3）：
// render() 返回不代表首帧已经画上，同步删会让用户看到空窗；
// 故用双层 rAF 等到首帧过去，再淡出（150ms）并在过渡结束后移除，另有 200ms 兜底。
const splash = document.getElementById("boot-splash");
if (splash) {
  const removeSplash = () => splash.remove();
  requestAnimationFrame(() => {
    requestAnimationFrame(() => {
      splash.addEventListener("transitionend", removeSplash, { once: true });
      splash.classList.add("is-hidden");
      setTimeout(removeSplash, 200);
    });
  });
}
