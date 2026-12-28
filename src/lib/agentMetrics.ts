export function formatDuration(durationMs: number): string {
  if (!Number.isFinite(durationMs) || durationMs <= 0) return "0ms";
  const roundedMs = Math.round(durationMs);
  if (roundedMs < 1000) return `${roundedMs}ms`;

  const totalSeconds = durationMs / 1000;
  const roundedSeconds = Math.round(totalSeconds);
  if (roundedSeconds < 60) {
    const seconds = totalSeconds < 10 ? totalSeconds.toFixed(1) : Math.round(totalSeconds).toString();
    return `${seconds.replace(/\.0$/, "")}s`;
  }

  const totalMinutes = Math.floor(roundedSeconds / 60);
  const seconds = roundedSeconds % 60;
  if (totalMinutes < 60) {
    return seconds > 0 ? `${totalMinutes}m ${seconds}s` : `${totalMinutes}m`;
  }

  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  return minutes > 0 ? `${hours}h ${minutes}m` : `${hours}h`;
}

export function formatTokenCount(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return "0";
  if (value < 1000) return Math.round(value).toString();
  if (value < 1_000_000) {
    const thousands = value / 1000;
    const digits = thousands >= 100 ? 0 : 1;
    return `${thousands.toFixed(digits).replace(/\.0$/, "")}K`;
  }
  const millions = value / 1_000_000;
  return `${millions.toFixed(millions >= 100 ? 0 : 1).replace(/\.0$/, "")}M`;
}

export function contextUsagePercent(
  usedTokens: number,
  contextWindow?: number | null
): number | null {
  if (
    !Number.isFinite(usedTokens) ||
    usedTokens < 0 ||
    !contextWindow ||
    !Number.isFinite(contextWindow) ||
    contextWindow <= 0
  ) {
    return null;
  }
  return Math.min(100, Math.max(0, Math.round((usedTokens / contextWindow) * 100)));
}
