import type { Snippet } from "../types";

export function findSnippetByCommand(
  snippets: Snippet[],
  command: string
): Snippet | undefined {
  const normalized = command.trim();
  return snippets.find((snippet) => snippet.command.trim() === normalized);
}

/**
 * 快捷命令默认只展示当前连接分组和未分组片段。
 * 当前连接没有分组时，仅展示未分组片段。
 */
export function filterQuickSnippets(
  snippets: Snippet[],
  groupId: string | undefined,
  query = ""
): Snippet[] {
  const normalized = query.trim().toLowerCase();
  return snippets
    .filter((snippet) => {
    const inCurrentGroup =
      snippet.groupIds.length === 0 ||
      (!!groupId && snippet.groupIds.includes(groupId));
    if (!inCurrentGroup) return false;
    if (!normalized) return true;
    return (
      snippet.title.toLowerCase().includes(normalized) ||
      snippet.command.toLowerCase().includes(normalized)
    );
    })
    .filter(
      (snippet, index, list) =>
        list.findIndex((item) => item.command.trim() === snippet.command.trim()) ===
        index
    );
}
