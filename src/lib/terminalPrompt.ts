// 提示符可能出现在行首、\n 之后，也可能出现在 \r 之后：
// readline 在窗口尺寸变化（SIGWINCH）时用 \r + 清行序列重绘当前行，
// 只认 \n 会导致重绘出来的提示符无法高亮。
// 边界（换行 / 回车）单独捕获，避免把颜色写到换行符前面。
const BOUNDARY = "(^|[\\r\\n])";
// 提示符前常夹着转义序列：bash 5 的 bracketed paste（\x1b[?2004h）、
// 发行版 PROMPT_COMMAND 设置的窗口标题（OSC）等，都要允许跳过，
// 否则整段提示符匹配不上，颜色会回落到默认前景色。
const ANSI = [
  "\\u001b\\[[0-?]*[ -/]*[@-~]", // CSI，含 ?2004h 这类私有模式
  "\\u001b\\][\\s\\S]*?(?:\\u0007|\\u001b\\\\)", // OSC，如窗口标题
  "\\u001b[@-Z\\\\-_]", // 其他双字节转义
].join("|");
const IGNORABLE = `(?:${ANSI}|[\\x00-\\x08\\x0b\\x0c\\x0e-\\x1f])*`;

const PROMPT_PATTERNS = [
  // [root@master01 ~]# / (base) [root@host ~]$
  `(?:\\([^)]*\\)\\s*)?\\[[^\\]\\n@$]*@[^\\]\\n@$]*[^\\]\\n]*\\]\\s*[#$]\\s?`,
  // user@host:~$ / ➜ ~ # 等
  `(?:[^\\r\\n@$#\\s]+@[^\\r\\n@$#\\s]+|\\$|%|#)\\s*(?:[~\\w/.:-]*)?\\s*[#$]\\s?`,
];

const RESET = "\u001b[0m";

// 提示符主体用亮浅绿（#8ce99a），末尾 #/$ 用亮蓝（#79c0ff），
// 与命令输出拉开颜色层次，同时保持提示符与命令的可见宽度不变。
const PROMPT_COLOR = "\u001b[38;2;140;233;154m";
const PROMPT_SYMBOL_COLOR = "\u001b[38;2;121;192;255m";
const PROMPT_SYMBOL = /([#$])(\s?)$/;

const PROMPT_RE = new RegExp(
  `${BOUNDARY}(${IGNORABLE})([ \\t]*(?:${PROMPT_PATTERNS.join("|")}))`
);

/** 是否包含常见 shell 提示符；用于判断终端命令是否已经结束。 */
export function containsShellPrompt(data: string): boolean {
  return PROMPT_RE.test(data);
}

export function highlightPrompt(data: string): string {
  return data.replace(
    new RegExp(
      `${BOUNDARY}(${IGNORABLE})([ \\t]*(?:${PROMPT_PATTERNS.join("|")}))`,
      "g"
    ),
    (_match, boundary: string, noise: string, prompt: string) => {
      const symbol = PROMPT_SYMBOL.exec(prompt);
      if (!symbol || symbol.index === 0) {
        return `${boundary}${noise}${PROMPT_COLOR}${prompt}${RESET}`;
      }
      const body = prompt.slice(0, symbol.index);
      return (
        `${boundary}${noise}${PROMPT_COLOR}${body}` +
        `${PROMPT_SYMBOL_COLOR}${symbol[1]}${RESET}${symbol[2]}`
      );
    }
  );
}
