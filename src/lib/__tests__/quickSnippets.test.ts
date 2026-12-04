import { describe, expect, it } from "vitest";
import { filterQuickSnippets } from "../quickSnippets";
import type { Snippet } from "../../types";

function snippet(
  id: string,
  groupId: string | undefined,
  command = id
): Snippet {
  return {
    id,
    title: id,
    command,
    variables: "[]",
    groupId,
    createdAt: 0,
  };
}

describe("filterQuickSnippets", () => {
  const snippets = [
    snippet("current", "g1"),
    snippet("other", "g2"),
    snippet("none", undefined),
  ];

  it("shows the current group and ungrouped snippets", () => {
    expect(filterQuickSnippets(snippets, "g1").map((item) => item.id)).toEqual([
      "current",
      "none",
    ]);
  });

  it("shows only ungrouped snippets when the connection has no group", () => {
    expect(
      filterQuickSnippets(snippets, undefined).map((item) => item.id)
    ).toEqual(["none"]);
  });

  it("searches within the visible group scope", () => {
    expect(filterQuickSnippets(snippets, "g1", "OTHER")).toHaveLength(0);
    expect(
      filterQuickSnippets(snippets, "g1", "NONE").map((item) => item.id)
    ).toEqual(["none"]);
  });
});
