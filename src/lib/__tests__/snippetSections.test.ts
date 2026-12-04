import { describe, expect, it } from "vitest";
import {
  buildSnippetSections,
  snippetInputWithoutGroup,
} from "../snippetSections";
import type { Group, Snippet } from "../../types";

function group(id: string, name: string): Group {
  return { id, name, order: 0 };
}

function snippet(id: string, groupIds: string[]): Snippet {
  return {
    id,
    title: id,
    command: `echo ${id}`,
    variables: "[]",
    groupIds,
    createdAt: 0,
  };
}

describe("snippetSections", () => {
  it("同一个片段可以出现在多个分组，并保留未分组区域", () => {
    const sections = buildSnippetSections(
      [
        snippet("shared", ["g1", "g2"]),
        snippet("one", ["g1"]),
        snippet("none", []),
      ],
      [group("g1", "生产"), group("g2", "测试")]
    );
    expect(sections.map((section) => section.key)).toEqual([
      "g1",
      "g2",
      "ungrouped",
    ]);
    expect(sections[0].snippets.map((item) => item.id)).toEqual([
      "shared",
      "one",
    ]);
    expect(sections[1].snippets.map((item) => item.id)).toEqual(["shared"]);
    expect(sections[2].snippets.map((item) => item.id)).toEqual(["none"]);
  });

  it("从单个分组移除时保留其他分组成员关系", () => {
    const shared = snippet("shared", ["g1", "g2"]);
    expect(snippetInputWithoutGroup(shared, "g1").groupIds).toEqual(["g2"]);
  });
});
