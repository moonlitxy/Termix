export interface TransferPillPosition {
  x: number;
  y: number;
}

export const TRANSFER_PILL_POSITION_KEY = "termix.transferPillPosition";
const PILL_EDGE = 8;

export function clampTransferPillPosition(
  position: TransferPillPosition,
  parentWidth: number,
  parentHeight: number,
  pillWidth: number,
  pillHeight: number
): TransferPillPosition {
  const maxX = Math.max(PILL_EDGE, parentWidth - pillWidth - PILL_EDGE);
  const maxY = Math.max(PILL_EDGE, parentHeight - pillHeight - PILL_EDGE);
  return {
    x: Math.min(Math.max(position.x, PILL_EDGE), maxX),
    y: Math.min(Math.max(position.y, PILL_EDGE), maxY),
  };
}

export function loadTransferPillPosition(): TransferPillPosition | null {
  try {
    const raw = localStorage.getItem(TRANSFER_PILL_POSITION_KEY);
    if (!raw) return null;
    const value = JSON.parse(raw) as Partial<TransferPillPosition>;
    if (
      typeof value.x !== "number" ||
      !Number.isFinite(value.x) ||
      typeof value.y !== "number" ||
      !Number.isFinite(value.y)
    ) {
      return null;
    }
    return { x: value.x, y: value.y };
  } catch {
    return null;
  }
}

export function saveTransferPillPosition(
  position: TransferPillPosition | null
): void {
  try {
    if (!position) {
      localStorage.removeItem(TRANSFER_PILL_POSITION_KEY);
      return;
    }
    localStorage.setItem(TRANSFER_PILL_POSITION_KEY, JSON.stringify(position));
  } catch {
    /* ignore quota/private mode */
  }
}
