import { describe, expect, it } from "vitest";
import { filterQuickSnippets, findSnippetByCommand } from "../quickSnippets";
import type { Snippet } from "../../types";

function snippet(
  id: string,
  groupIds: string[],
  command = id
): Snippet {
  return {
    id,
    title: id,
    command,
    variables: "[]",
    groupIds,
    createdAt: 0,
  };
}

describe("filterQuickSnippets", () => {
  const snippets = [
    snippet("current", ["g1"]),
    snippet("other", ["g2"]),
    snippet("none", []),
    snippet("shared", ["g1", "g2"]),
  ];

  it("shows the current group and ungrouped snippets", () => {
    expect(filterQuickSnippets(snippets, "g1").map((item) => item.id)).toEqual(
      ["current", "none", "shared"]
    );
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

  it("deduplicates snippets with the same command", () => {
    const duplicated = [
      snippet("same-a", ["g1"]),
      snippet("same-b", ["g2"]),
      snippet("unique", []),
    ];
    expect(filterQuickSnippets(duplicated, "g1").map((item) => item.id)).toEqual([
      "same-a",
      "unique",
    ]);
    expect(filterQuickSnippets(duplicated, undefined).map((item) => item.id)).toEqual(
      ["unique"]
    );
  });
});

describe("findSnippetByCommand", () => {
  it("matches the same command after trimming whitespace", () => {
    const snippets = [snippet("one", ["g1"], "  systemctl status nginx  ")];
    expect(findSnippetByCommand(snippets, "systemctl status nginx")?.id).toBe(
      "one"
    );
    expect(findSnippetByCommand(snippets, "df -h")).toBeUndefined();
  });
});
