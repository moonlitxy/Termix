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

/**
 * 按拖拽前的真实像素高度计算 SFTP 面板占比。
 * deltaY 为指针向下位移，向下拖拽应缩小下方文件面板。
 * 使用 CSS min-height 作为边界，避免比例换算跟手漂移与最小高度死区。
 */
export function sftpRatioFromDrag(
  startSftpHeight: number,
  startMainHeight: number,
  deltaY: number,
  minSftpHeight: number,
  minMainHeight: number
): number {
  const available = startSftpHeight + startMainHeight;
  if (available <= 0) return 0.4;
  const maxSftp = Math.max(0, available - Math.max(0, minMainHeight));
  const minSftp = Math.min(Math.max(0, minSftpHeight), maxSftp);
  const nextSftp = Math.min(
    maxSftp,
    Math.max(minSftp, startSftpHeight - deltaY)
  );
  const minRatio = Math.min(0.8, Math.max(0.15, minSftp / available));
  return Math.min(0.8, Math.max(minRatio, nextSftp / available));
}

/**
 * 左右停靠时按真实像素宽度计算 SFTP 面板占比。
 * 左侧停靠向右拖拽放大面板，右侧停靠则向左拖拽放大面板。
 */
export function sftpSideRatioFromDrag(
  startSftpWidth: number,
  startMainWidth: number,
  deltaX: number,
  minSftpWidth: number,
  minMainWidth: number,
  side: "left" | "right"
): number {
  const available = startSftpWidth + startMainWidth;
  if (available <= 0) return 0.28;
  const maxSftp = Math.max(0, available - Math.max(0, minMainWidth));
  const minSftp = Math.min(Math.max(0, minSftpWidth), maxSftp);
  const delta = side === "left" ? deltaX : -deltaX;
  const nextSftp = Math.min(
    maxSftp,
    Math.max(minSftp, startSftpWidth + delta)
  );
  const minRatio = Math.min(0.65, Math.max(0.15, minSftp / available));
  return Math.min(0.65, Math.max(minRatio, nextSftp / available));
}
