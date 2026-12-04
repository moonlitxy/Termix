import type { Group, Snippet, SnippetInput } from "../types";

export interface SnippetSection {
  key: string;
  groupId?: string;
  title: string;
  snippets: Snippet[];
}

export function buildSnippetSections(
  snippets: Snippet[],
  groups: Group[]
): SnippetSection[] {
  const sections: SnippetSection[] = groups
    .map((group) => ({
      key: group.id,
      groupId: group.id,
      title: group.name,
      snippets: snippets.filter((snippet) =>
        snippet.groupIds.includes(group.id)
      ),
    }))
    .filter((section) => section.snippets.length > 0);

  const ungrouped = snippets.filter((snippet) => snippet.groupIds.length === 0);
  if (ungrouped.length > 0) {
    sections.push({
      key: "ungrouped",
      title: "",
      snippets: ungrouped,
    });
  }
  return sections;
}

export function snippetInputWithGroups(
  snippet: Snippet,
  groupIds: string[]
): SnippetInput {
  return {
    title: snippet.title,
    command: snippet.command,
    variables: snippet.variables,
    groupIds,
  };
}

export function snippetInputWithoutGroup(
  snippet: Snippet,
  groupId: string
): SnippetInput {
  return snippetInputWithGroups(
    snippet,
    snippet.groupIds.filter((id) => id !== groupId)
  );
}
