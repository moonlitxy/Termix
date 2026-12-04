import type { Snippet } from "../types";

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
  return snippets.filter((snippet) => {
    const inCurrentGroup =
      !snippet.groupId || (!!groupId && snippet.groupId === groupId);
    if (!inCurrentGroup) return false;
    if (!normalized) return true;
    return (
      snippet.title.toLowerCase().includes(normalized) ||
      snippet.command.toLowerCase().includes(normalized)
    );
  });
}
