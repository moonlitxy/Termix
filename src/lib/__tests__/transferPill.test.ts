import { afterEach, describe, expect, it, vi } from "vitest";
import {
  clampTransferPillPosition,
  loadTransferPillPosition,
  saveTransferPillPosition,
  TRANSFER_PILL_POSITION_KEY,
} from "../transferPill";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("clampTransferPillPosition", () => {
  it("keeps a dragged pill inside the workspace", () => {
    expect(clampTransferPillPosition({ x: 900, y: 700 }, 800, 600, 90, 32)).toEqual(
      { x: 702, y: 560 }
    );
    expect(clampTransferPillPosition({ x: -20, y: -10 }, 800, 600, 90, 32)).toEqual(
      { x: 8, y: 8 }
    );
  });

  it("keeps the edge usable when the workspace is smaller than the pill", () => {
    expect(clampTransferPillPosition({ x: 50, y: 50 }, 60, 20, 90, 32)).toEqual(
      { x: 8, y: 8 }
    );
  });
});

describe("transfer pill position storage", () => {
  it("persists and clears the dragged position", () => {
    const data = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => data.get(key) ?? null,
      setItem: (key: string, value: string) => data.set(key, value),
      removeItem: (key: string) => data.delete(key),
    });

    saveTransferPillPosition({ x: 120, y: 80 });
    expect(data.get(TRANSFER_PILL_POSITION_KEY)).toBe('{"x":120,"y":80}');
    expect(loadTransferPillPosition()).toEqual({ x: 120, y: 80 });

    saveTransferPillPosition(null);
    expect(loadTransferPillPosition()).toBeNull();
  });

  it("ignores malformed stored positions", () => {
    const data = new Map<string, string>([
      [TRANSFER_PILL_POSITION_KEY, '{"x":"bad","y":80}'],
    ]);
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => data.get(key) ?? null,
      setItem: (key: string, value: string) => data.set(key, value),
      removeItem: (key: string) => data.delete(key),
    });
    expect(loadTransferPillPosition()).toBeNull();
  });
});
