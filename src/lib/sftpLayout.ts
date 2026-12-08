/**
 * SFTP 列表布局稳定性 helper。
 *
 * 背景：选中文件后顶部曾出现批量操作条，导致文件行整体下移，
 * 单击后再双击容易点错进入错误目录。现在不再展示选择提示条。
 */

/** 同一目录二次刷新（后台补充目录大小）时不再重算列宽，避免列抖动 */
export function shouldAutoFit(
  lastKey: string | null,
  key: string,
  customized: boolean,
  hasItems: boolean
): boolean {
  if (customized || !hasItems) return false;
  return lastKey !== key;
}
