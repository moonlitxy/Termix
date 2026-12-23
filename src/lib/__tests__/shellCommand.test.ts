import { describe, expect, it } from "vitest";
import { mayMutateRemoteDirectory } from "../shellCommand";

describe("终端文件变更命令识别", () => {
  it("识别删除、移动、创建和上传类命令", () => {
    expect(mayMutateRemoteDirectory("rm -rf build")).toBe(true);
    expect(mayMutateRemoteDirectory("sudo mv old.txt new.txt")).toBe(true);
    expect(mayMutateRemoteDirectory("mkdir -p release")).toBe(true);
    expect(mayMutateRemoteDirectory("scp app.tar.gz root@host:/srv/")).toBe(true);
    expect(mayMutateRemoteDirectory("rsync -a dist/ /srv/dist/")).toBe(true);
    expect(mayMutateRemoteDirectory("wget https://example.com/app.tar.gz")).toBe(true);
    expect(mayMutateRemoteDirectory("npm install")).toBe(true);
    expect(mayMutateRemoteDirectory("git checkout main")).toBe(true);
    expect(mayMutateRemoteDirectory("find . -name '*.tmp' -delete")).toBe(true);
    expect(mayMutateRemoteDirectory("sed -i 's/old/new/' config.yml")).toBe(true);
    expect(mayMutateRemoteDirectory("curl -o app.tar.gz https://example.com/a")).toBe(true);
    expect(mayMutateRemoteDirectory("echo ok > result.txt")).toBe(true);
    expect(mayMutateRemoteDirectory("cd /srv/app && rm -rf cache")).toBe(true);
    expect(mayMutateRemoteDirectory("./deploy.sh")).toBe(true);
  });

  it("只读命令不会触发刷新", () => {
    expect(mayMutateRemoteDirectory("ls -la")).toBe(false);
    expect(mayMutateRemoteDirectory("cat config.yml | grep port")).toBe(false);
    expect(mayMutateRemoteDirectory("git status")).toBe(false);
    expect(mayMutateRemoteDirectory("git log --oneline -5")).toBe(false);
    expect(mayMutateRemoteDirectory("docker compose ps")).toBe(false);
    expect(mayMutateRemoteDirectory("systemctl status termix")).toBe(false);
    expect(mayMutateRemoteDirectory("npm ls")).toBe(false);
    expect(mayMutateRemoteDirectory("curl https://example.com")).toBe(false);
    expect(mayMutateRemoteDirectory("sed -n '1,20p' config.yml")).toBe(false);
    expect(mayMutateRemoteDirectory("find . -name '*.log'")).toBe(false);
  });
});
