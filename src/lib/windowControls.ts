import { getCurrentWindow } from "@tauri-apps/api/window";

export function isWindowsPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  const ua = navigator.userAgent || "";
  const platform =
    (navigator as Navigator & { userAgentData?: { platform?: string } })
      .userAgentData?.platform ||
    navigator.platform ||
    "";
  return /Windows|Win32|Win64|WOW64/i.test(ua) || /^Win/i.test(platform);
}

export const windowControls = {
  minimize: () => getCurrentWindow().minimize(),
  toggleMaximize: () => getCurrentWindow().toggleMaximize(),
  close: () => getCurrentWindow().close(),
  startDragging: () => getCurrentWindow().startDragging(),
  isMaximized: () => getCurrentWindow().isMaximized(),
};

/** 订阅窗口最大化状态：尺寸变化时回调，并在订阅时先同步一次。返回取消订阅函数。 */
export async function watchMaximized(
  onChange: (maximized: boolean) => void
): Promise<() => void> {
  const win = getCurrentWindow();
  let lastSync = 0;
  const sync = async () => {
    try {
      onChange(await win.isMaximized());
    } catch {
      /* ignore: 窗口销毁或平台不支持时保持现状 */
    }
  };
  // 拖拽改变窗口大小时 resize 事件很密集，节流后再查询最大化状态。
  const onResize = () => {
    const now = Date.now();
    if (now - lastSync < 120) return;
    lastSync = now;
    void sync();
  };
  const unlisten = await win.onResized(onResize);
  await sync();
  return () => unlisten();
}
