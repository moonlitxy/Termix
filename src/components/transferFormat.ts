const UNITS = [
  { suffix: "GB", divisor: 1024 ** 3 },
  { suffix: "MB", divisor: 1024 ** 2 },
  { suffix: "KB", divisor: 1024 },
  { suffix: "B", divisor: 1 },
];

/** 传输容量按总量单位统一显示，例如 `2.4 / 3.9 GB`。 */
export function formatTransferSize(
  transferred: number,
  total: number
): string {
  if (!Number.isFinite(total) || total <= 0) return "";
  const unit = UNITS.find((item) => total >= item.divisor) ?? UNITS[UNITS.length - 1];
  const format = (value: number) => {
    const amount = value / unit.divisor;
    if (unit.suffix === "B") return String(Math.round(amount));
    return String(Number(amount.toFixed(1)));
  };
  return `${format(Math.max(0, transferred))} / ${format(total)} ${unit.suffix}`;
}
