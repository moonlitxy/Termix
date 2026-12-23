import { describe, expect, it } from "vitest";
import {
  parseAgentInline,
  parseAgentMarkdown,
  parseInlineCode,
} from "../agentMarkdown";

describe("agentMarkdown", () => {
  it("将段落、列表与围栏代码块解析为结构化块", () => {
    const blocks = parseAgentMarkdown(
      "第一段\n第二行\n\n- 项目一\n- 项目二\n\n1. 步骤一\n2. 步骤二\n\n```bash\necho hi\nuname -a\n```"
    );
    expect(blocks).toEqual([
      { type: "paragraph", text: "第一段\n第二行" },
      { type: "list", ordered: false, items: ["项目一", "项目二"] },
      { type: "list", ordered: true, items: ["步骤一", "步骤二"] },
      { type: "code", language: "bash", code: "echo hi\nuname -a" },
    ]);
  });

  it("未闭合的代码围栏按代码块保留剩余内容", () => {
    expect(parseAgentMarkdown("```\nline1\nline2")).toEqual([
      { type: "code", language: "", code: "line1\nline2" },
    ]);
  });

  it("解析行内代码并保留未闭合反引号原文", () => {
    expect(parseInlineCode("运行 `uname -a` 和 ``a ` b`` 以及 `open")).toEqual([
      { text: "运行 ", code: false },
      { text: "uname -a", code: true },
      { text: " 和 ", code: false },
      { text: "a ` b", code: true },
      { text: " 以及 `open", code: false },
    ]);
  });

  it("普通文本不产生 HTML 结构", () => {
    const blocks = parseAgentMarkdown("<script>alert(1)</script>");
    expect(blocks).toEqual([
      { type: "paragraph", text: "<script>alert(1)</script>" },
    ]);
  });

  it("解析标题、引用、表格、分割线与波浪线代码块", () => {
    const blocks = parseAgentMarkdown(
      "## 巡检结果\n\n> 注意：磁盘使用率偏高\n\n| 主机 | 状态 |\n| :--- | ---: |\n| prod-01 | 正常 |\n| prod-02 | 告警 |\n\n---\n\n~~~bash\necho ok\n~~~"
    );
    expect(blocks).toEqual([
      { type: "heading", level: 2, text: "巡检结果" },
      { type: "quote", text: "注意：磁盘使用率偏高" },
      {
        type: "table",
        headers: ["主机", "状态"],
        alignments: ["left", "right"],
        rows: [
          ["prod-01", "正常"],
          ["prod-02", "告警"],
        ],
      },
      { type: "hr" },
      { type: "code", language: "bash", code: "echo ok" },
    ]);
  });

  it("解析行内加粗、斜体、删除线、链接与代码组合", () => {
    expect(
      parseAgentInline("**完成** *检查* ~~旧值~~ [文档](https://example.com) `uptime`")
    ).toEqual([
      { text: "完成", bold: true },
      { text: " " },
      { text: "检查", italic: true },
      { text: " " },
      { text: "旧值", strike: true },
      { text: " " },
      { text: "文档", link: "https://example.com" },
      { text: " " },
      { text: "uptime", code: true },
    ]);
  });
});
