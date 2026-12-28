import { describe, expect, it } from "vitest";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { readFileSync } from "node:fs";
// @ts-ignore 缺少 @types/node 时仍可在 vitest node 环境运行
import { join } from "node:path";

declare const process: { cwd: () => string };

describe("编辑主机密码不回显回归", () => {
  const dialog = readFileSync(
    join(process.cwd(), "src/components/NewConnectionDialog.tsx"),
    "utf-8"
  );
  const commands = readFileSync(
    join(process.cwd(), "src-tauri/src/commands.rs"),
    "utf-8"
  );

  it("打开编辑弹窗时密码与私钥密码始终为空，并重置明文显示开关", () => {
    expect(dialog).not.toContain("editing.password ??");
    expect(dialog).not.toContain("editing.privateKeyPassphrase ??");
    expect(dialog).toContain("password: \"\",");
    expect(dialog).toContain("privateKeyPassphrase: \"\",");
    expect(dialog).toContain("setShowPassword(false);");
    expect(dialog).toContain("setShowPassphrase(false);");
    expect(dialog).toContain("type={showPassword ? \"text\" : \"password\"}");
    expect(dialog).toContain('placeholder={secretPlaceholder ?? t("conn.passwordPh")}');
  });

  it("保存时密码留空传 undefined，不透传旧密文", () => {
    expect(dialog).not.toContain("isEnc(editing.password)");
    expect(dialog).toContain("form.password?.trim() || undefined");
    expect(dialog).toContain("form.privateKeyPassphrase?.trim() || undefined");
  });

  it("后端 session_list 统一脱敏，session_update 留空保留原密码", () => {
    expect(commands).toContain("Ok(sessions_for_ui(sessions))");
    const start = commands.indexOf("fn sessions_for_ui(");
    const body = commands.slice(start, start + 260);
    expect(body).toContain("s.password = None;");
    expect(body).toContain("s.private_key_passphrase = None;");
    expect(body).not.toContain("decrypt_session_secrets");
    expect(commands).toContain(
      "preserve_blank_update_secrets(&state.db, &id, &mut input)?;"
    );
  });
});
