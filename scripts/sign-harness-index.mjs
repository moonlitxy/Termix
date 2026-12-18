#!/usr/bin/env node
import {
  createPrivateKey,
  createPublicKey,
  generateKeyPairSync,
  sign,
  verify,
} from "node:crypto";
import { chmodSync, readFileSync, writeFileSync } from "node:fs";

const ED25519_SPKI_PREFIX = Buffer.from(
  "302a300506032b6570032100",
  "hex"
);

function fail(message) {
  console.error(message);
  process.exit(1);
}

function publicKeyHex(privateKey) {
  const der = createPublicKey(privateKey).export({
    type: "spki",
    format: "der",
  });
  return Buffer.from(der).subarray(-32).toString("hex");
}

function parseArgs(argv) {
  const args = { positional: [], key: null, out: null, generate: null };
  for (let index = 0; index < argv.length; index += 1) {
    const value = argv[index];
    if (value === "--key") args.key = argv[++index];
    else if (value === "--out") args.out = argv[++index];
    else if (value === "--generate") args.generate = argv[++index];
    else if (value === "--verify") args.verify = true;
    else args.positional.push(value);
  }
  return args;
}

function main() {
  const args = parseArgs(process.argv.slice(2));

  if (args.generate) {
    const { privateKey } = generateKeyPairSync("ed25519");
    const pem = privateKey.export({ type: "pkcs8", format: "pem" });
    writeFileSync(args.generate, pem, { mode: 0o600 });
    chmodSync(args.generate, 0o600);
    console.log(`private key: ${args.generate}`);
    console.log(`public key: ${publicKeyHex(privateKey)}`);
    console.log("set TERMIX_HARNESS_PUBLIC_KEY to the public key hex");
    return;
  }

  if (args.verify) {
    const [indexPath, signaturePath, pubkeyHex] = args.positional;
    if (!indexPath || !signaturePath || !pubkeyHex) {
      fail(
        "usage: sign-harness-index.mjs --verify <index.json> <index.sig> <public-key-hex>"
      );
    }
    const rawKey = Buffer.from(pubkeyHex.trim(), "hex");
    if (rawKey.length !== 32) fail("public key must be 32 bytes hex");
    const key = createPublicKey({
      key: Buffer.concat([ED25519_SPKI_PREFIX, rawKey]),
      format: "der",
      type: "spki",
    });
    const data = readFileSync(indexPath);
    const signature = Buffer.from(readFileSync(signaturePath, "utf8").trim(), "hex");
    if (signature.length !== 64) fail("signature must be 64 bytes hex");
    if (!verify(null, data, key, signature)) {
      fail("signature verification failed");
    }
    console.log("signature verified");
    return;
  }

  const indexPath = args.positional[0];
  const keyPath = args.key ?? process.env.TERMIX_HARNESS_SIGNING_KEY;
  if (!indexPath || !keyPath) {
    fail(
      "usage: sign-harness-index.mjs <versions.json> --key <private-key.pem> [--out <versions.json.sig>]"
    );
  }
  const privateKey = createPrivateKey(readFileSync(keyPath, "utf8"));
  const data = readFileSync(indexPath);
  const signature = sign(null, data, privateKey).toString("hex");
  const outPath = args.out ?? `${indexPath}.sig`;
  writeFileSync(outPath, `${signature}\n`, "utf8");
  console.log(`signature: ${outPath}`);
  console.log(`public key: ${publicKeyHex(privateKey)}`);
}

main();
