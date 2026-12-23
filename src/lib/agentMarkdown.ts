export interface AgentInlineSegment {
  text: string;
  code: boolean;
}

export interface AgentInlineToken {
  text: string;
  code?: boolean;
  bold?: boolean;
  italic?: boolean;
  strike?: boolean;
  link?: string;
}

export type AgentTableAlign = "left" | "center" | "right";

export type AgentMarkdownBlock =
  | { type: "paragraph"; text: string }
  | { type: "list"; ordered: boolean; items: string[] }
  | { type: "code"; language: string; code: string }
  | { type: "heading"; level: number; text: string }
  | { type: "quote"; text: string }
  | {
      type: "table";
      headers: string[];
      alignments: AgentTableAlign[];
      rows: string[][];
    }
  | { type: "hr" };

function splitTableRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  return trimmed.split("|").map((cell) => cell.trim());
}

function isTableSeparator(line: string): boolean {
  if (!line.includes("-")) return false;
  const cells = splitTableRow(line);
  return (
    cells.length > 0 &&
    cells.every((cell) => /^:?-{3,}:?$/.test(cell.replace(/\s+/g, "")))
  );
}

function parseTableAlignments(line: string): AgentTableAlign[] {
  return splitTableRow(line).map((cell) => {
    const value = cell.replace(/\s+/g, "");
    if (value.startsWith(":") && value.endsWith(":")) return "center";
    if (value.endsWith(":")) return "right";
    return "left";
  });
}

/**
 * 轻量 Markdown 解析：支持段落、列表、围栏代码块、标题、引用、表格与分割线。
 * 返回纯数据结构，渲染层全部使用 React 文本节点，不产生 HTML，避免注入。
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

    if (line.trim() === "") {
      flushParagraph();
      flushList();
      index += 1;
      continue;
    }

    const fence = line.match(/^\s{0,3}(`{3,}|~{3,})\s*([\w+#.-]*)\s*$/);
    if (fence) {
      flushParagraph();
      flushList();
      const marker = fence[1];
      const fenceChar = marker[0] === "~" ? "~" : "`";
      const closePattern = new RegExp(
        `^\\s{0,3}${fenceChar}{${marker.length},}\\s*$`
      );
      const language = fence[2] ?? "";
      const codeLines: string[] = [];
      index += 1;
      while (index < lines.length && !closePattern.test(lines[index])) {
        codeLines.push(lines[index]);
        index += 1;
      }
      if (index < lines.length) index += 1;
      blocks.push({ type: "code", language, code: codeLines.join("\n") });
      continue;
    }

    const heading = line.match(/^\s{0,3}(#{1,6})\s+(.*?)\s*#*\s*$/);
    if (heading) {
      flushParagraph();
      flushList();
      blocks.push({
        type: "heading",
        level: heading[1].length,
        text: heading[2],
      });
      index += 1;
      continue;
    }

    if (/^\s{0,3}([-*_])(?:\s*\1){2,}\s*$/.test(line)) {
      flushParagraph();
      flushList();
      blocks.push({ type: "hr" });
      index += 1;
      continue;
    }

    if (/^\s{0,3}>\s?/.test(line)) {
      flushParagraph();
      flushList();
      const quoteLines: string[] = [];
      while (index < lines.length && /^\s{0,3}>\s?/.test(lines[index])) {
        quoteLines.push(lines[index].replace(/^\s{0,3}>\s?/, ""));
        index += 1;
      }
      blocks.push({ type: "quote", text: quoteLines.join("\n") });
      continue;
    }

    if (line.includes("|") && index + 1 < lines.length && isTableSeparator(lines[index + 1])) {
      const headers = splitTableRow(line);
      const alignments = parseTableAlignments(lines[index + 1]);
      if (headers.length > 0 && headers.length === alignments.length) {
        flushParagraph();
        flushList();
        index += 2;
        const rows: string[][] = [];
        while (
          index < lines.length &&
          lines[index].trim() !== "" &&
          lines[index].includes("|")
        ) {
          rows.push(splitTableRow(lines[index]));
          index += 1;
        }
        blocks.push({ type: "table", headers, alignments, rows });
        continue;
      }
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

/**
 * 解析行内 Markdown：代码、加粗、斜体、删除线、链接与自动链接。
 * 未闭合标记按普通文本保留，避免流式输出时吞字。
 */
export function parseAgentInline(text: string): AgentInlineToken[] {
  const tokens: AgentInlineToken[] = [];
  let buffer = "";
  let bold = false;
  let italic = false;
  let strike = false;

  const push = () => {
    if (!buffer) return;
    tokens.push({
      text: buffer,
      ...(bold ? { bold: true } : {}),
      ...(italic ? { italic: true } : {}),
      ...(strike ? { strike: true } : {}),
    });
    buffer = "";
  };

  let index = 0;
  while (index < text.length) {
    const rest = text.slice(index);

    if (text[index] === "\\" && index + 1 < text.length && /[\\`*_{}\[\]()#+\-.!~>|]/.test(text[index + 1])) {
      buffer += text[index + 1];
      index += 2;
      continue;
    }

    if (text[index] === "`") {
      let ticks = 0;
      while (text[index + ticks] === "`") ticks += 1;
      const marker = "`".repeat(ticks);
      const close = text.indexOf(marker, index + ticks);
      if (close >= 0) {
        push();
        let inner = text.slice(index + ticks, close);
        if (inner.startsWith(" ") && inner.endsWith(" ") && inner.trim().length > 0) {
          inner = inner.slice(1, -1);
        }
        tokens.push({ text: inner, code: true });
        index = close + ticks;
        continue;
      }
    }

    const autoLink = rest.match(/^<((?:https?:\/\/|mailto:)[^>\s]+)>/i);
    if (autoLink) {
      push();
      tokens.push({
        text: autoLink[1],
        link: autoLink[1],
        ...(bold ? { bold: true } : {}),
        ...(italic ? { italic: true } : {}),
        ...(strike ? { strike: true } : {}),
      });
      index += autoLink[0].length;
      continue;
    }

    if (text[index] === "[" || (text[index] === "!" && text[index + 1] === "[")) {
      const labelStart = text[index] === "!" ? index + 2 : index + 1;
      const closeBracket = text.indexOf("]", labelStart);
      if (closeBracket > labelStart && text[closeBracket + 1] === "(") {
        const closeParen = text.indexOf(")", closeBracket + 2);
        if (closeParen > closeBracket + 2) {
          const label = text.slice(labelStart, closeBracket);
          const url = text.slice(closeBracket + 2, closeParen).trim();
          if (/^(https?:\/\/|mailto:)/i.test(url)) {
            push();
            const labelTokens = parseAgentInline(label);
            for (const labelToken of labelTokens) {
              tokens.push({
                ...labelToken,
                link: url,
                bold: labelToken.bold || bold || undefined,
                italic: labelToken.italic || italic || undefined,
                strike: labelToken.strike || strike || undefined,
              });
            }
            index = closeParen + 1;
            continue;
          }
        }
      }
    }

    if (text.startsWith("***", index) || text.startsWith("___", index)) {
      const marker = text.slice(index, index + 3);
      if (
        (bold && italic) ||
        text.indexOf(marker, index + 3) > index + 3
      ) {
        push();
        bold = !bold;
        italic = !italic;
        index += 3;
        continue;
      }
    }

    if (text.startsWith("**", index) || text.startsWith("__", index)) {
      const marker = text.slice(index, index + 2);
      if (bold || text.indexOf(marker, index + 2) > index + 2) {
        push();
        bold = !bold;
        index += 2;
        continue;
      }
    }

    if (
      text.startsWith("~~", index) &&
      (strike || text.indexOf("~~", index + 2) > index + 2)
    ) {
      push();
      strike = !strike;
      index += 2;
      continue;
    }

    const char = text[index];
    if (
      (char === "*" || char === "_") &&
      text[index + 1] !== char &&
      !(
        char === "_" &&
        index > 0 &&
        /\w/.test(text[index - 1]) &&
        index + 1 < text.length &&
        /\w/.test(text[index + 1])
      ) &&
      (italic || text.indexOf(char, index + 1) > index + 1)
    ) {
      push();
      italic = !italic;
      index += 1;
      continue;
    }

    buffer += char;
    index += 1;
  }
  push();
  return tokens;
}
