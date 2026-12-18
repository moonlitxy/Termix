export interface AgentInlineSegment {
  text: string;
  code: boolean;
}

export type AgentMarkdownBlock =
  | { type: "paragraph"; text: string }
  | { type: "list"; ordered: boolean; items: string[] }
  | { type: "code"; language: string; code: string };

/**
 * 轻量 Markdown 解析：只处理段落、列表、围栏代码块与行内代码，
 * 不产生 HTML，渲染层全部使用 React 文本节点，避免注入。
 */
export function parseAgentMarkdown(content: string): AgentMarkdownBlock[] {
  const lines = content.replace(/\r\n?/g, "\n").split("\n");
  const blocks: AgentMarkdownBlock[] = [];
  let paragraph: string[] = [];
  let list: { ordered: boolean; items: string[] } | null = null;

  const flushParagraph = () => {
    if (paragraph.length > 0) {
      blocks.push({ type: "paragraph", text: paragraph.join("\n") });
      paragraph = [];
    }
  };
  const flushList = () => {
    if (list && list.items.length > 0) {
      blocks.push({ type: "list", ordered: list.ordered, items: list.items });
    }
    list = null;
  };

  let index = 0;
  while (index < lines.length) {
    const line = lines[index];
    const fence = line.match(/^\s*```\s*([\w+-]*)\s*$/);
    if (fence) {
      flushParagraph();
      flushList();
      const language = fence[1] ?? "";
      const codeLines: string[] = [];
      index += 1;
      while (index < lines.length && !/^\s*```\s*$/.test(lines[index])) {
        codeLines.push(lines[index]);
        index += 1;
      }
      if (index < lines.length) index += 1;
      blocks.push({ type: "code", language, code: codeLines.join("\n") });
      continue;
    }

    const listMatch = line.match(/^\s*(?:([-*+])|(\d+)[.)])\s+(.*)$/);
    if (listMatch) {
      flushParagraph();
      const ordered = Boolean(listMatch[2]);
      if (!list || list.ordered !== ordered) {
        flushList();
        list = { ordered, items: [] };
      }
      list.items.push(listMatch[3]);
      index += 1;
      continue;
    }

    if (line.trim() === "") {
      flushParagraph();
      flushList();
      index += 1;
      continue;
    }

    flushList();
    paragraph.push(line);
    index += 1;
  }
  flushParagraph();
  flushList();
  return blocks;
}

/** 拆分行内代码片段；未闭合的反引号按普通文本保留。 */
export function parseInlineCode(text: string): AgentInlineSegment[] {
  const segments: AgentInlineSegment[] = [];
  let buffer = "";
  let index = 0;
  while (index < text.length) {
    if (text[index] !== "`") {
      buffer += text[index];
      index += 1;
      continue;
    }
    let ticks = 0;
    while (text[index + ticks] === "`") ticks += 1;
    const marker = "`".repeat(ticks);
    const close = text.indexOf(marker, index + ticks);
    if (close < 0) {
      buffer += marker;
      index += ticks;
      continue;
    }
    if (buffer) {
      segments.push({ text: buffer, code: false });
      buffer = "";
    }
    let inner = text.slice(index + ticks, close);
    if (inner.startsWith(" ") && inner.endsWith(" ") && inner.trim().length > 0) {
      inner = inner.slice(1, -1);
    }
    segments.push({ text: inner, code: true });
    index = close + ticks;
  }
  if (buffer) {
    segments.push({ text: buffer, code: false });
  }
  return segments;
}
