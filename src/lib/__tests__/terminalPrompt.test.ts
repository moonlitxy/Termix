import { describe, expect, it } from "vitest";
import { containsShellPrompt, highlightPrompt } from "../terminalPrompt";

const GREEN = "\u001b[38;2;140;233;154m";
const SYMBOL = "\u001b[38;2;121;192;255m";
const R = "\u001b[0m";

const ROOT_PROMPT = `${GREEN}(base) [root@master01 ~]${SYMBOL}#${R} `;

describe("highlightPrompt", () => {
  it("提示符主体与末尾符号分别着色", () => {
    expect(highlightPrompt("(base) [root@master01 ~]# ")).toBe(ROOT_PROMPT);
  });

  it("换行后的提示符同样分段着色", () => {
    const out = highlightPrompt(
      "Last login: Tue Dec  1 12:50:09 2026\r\n(base) [root@master01 ~]# "
    );
    expect(out).toBe(
      "Last login: Tue Dec  1 12:50:09 2026\r\n" + ROOT_PROMPT
    );
  });

  it("readline 用 \\r 加清行序列重绘提示符时仍能着色", () => {
    expect(highlightPrompt("\r\u001b[K(base) [root@master01 ~]# ")).toBe(
      "\r\u001b[K" + ROOT_PROMPT
    );
  });

  it("提示符前的窗口标题(OSC)与括号粘贴模式(CSI)不影响着色", () => {
    const noise = "\u001b]0;root@master01: ~\u0007\u001b[?2004h";
    expect(highlightPrompt(`\r\n${noise}(base) [root@master01 ~]# `)).toBe(
      "\r\n" + noise + ROOT_PROMPT
    );
  });

  it("普通用户提示符末尾符号同样高亮", () => {
    expect(highlightPrompt("[dev@web /srv/app]$ ")).toBe(
      `${GREEN}[dev@web /srv/app]${SYMBOL}$${R} `
    );
  });

  it("无方括号的 user@host:~$ 也能着色", () => {
    expect(highlightPrompt("user@host:~$ ")).toBe(
      `${GREEN}user@host:~${SYMBOL}$${R} `
    );
  });

  it("着色不改变提示符的可见文本", () => {
    const input = "(base) [root@master01 ~]# ";
    expect(
      highlightPrompt(input).replace(/\u001b\[[0-9;]*m/g, "")
    ).toBe(input);
  });

  it("普通输出不会被着色", () => {
    expect(highlightPrompt("total 12\r\ndrwxr-xr-x  3 root root\r\n")).toBe(
      "total 12\r\ndrwxr-xr-x  3 root root\r\n"
    );
  });
});

describe("containsShellPrompt", () => {
  it("识别命令结束后的常见提示符", () => {
    expect(containsShellPrompt("total 12\r\n[root@host ~]# ")).toBe(true);
    expect(containsShellPrompt("\r\u001b[K[dev@web /srv/app]$ ")).toBe(true);
    expect(containsShellPrompt("user@host:~$ ")).toBe(true);
  });

  it("普通命令输出不误判为提示符", () => {
    expect(containsShellPrompt("uploaded app.tar.gz\r\n100% 2.4MB/s")).toBe(
      false
    );
    expect(containsShellPrompt("total 12\r\ndrwxr-xr-x  3 root root\r\n")).toBe(
      false
    );
  });
});
