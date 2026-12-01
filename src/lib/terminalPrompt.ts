const PROMPT_PATTERNS = [
  /(?:^|\r?\n)\s*(?:\([^)]*\)\s*)?\[[^\]\n@$]*@[^\]\n@$]*[^\]\n]*\]\s*[#$]\s?/,
  /(?:^|\r?\n)\s*(?:\([^)]*\)\s*)?(?:[^\r\n@$#\s]+@[^\r\n@$#\s]+|\$|%|#)\s*(?:[~\w/.:-]*)?\s*[#$]\s?/,
];

export function highlightPrompt(data: string): string {
  return data.replace(
    new RegExp(PROMPT_PATTERNS.map((p) => p.source).join("|"), "g"),
    (match) => `\u001b[38;2;48;209;88m${match}\u001b[0m`
  );
}
