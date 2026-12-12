#!/usr/bin/env node
'use strict';

// Signs VelumCode 2.0 release metadata with an Ed25519 PKCS#8 DER private key
// stored in the VELUM_RELEASE_SIGNING_KEY environment variable (base64).
//
// Usage:
//   node app/installer/sign-ed25519.cjs verify-key
//   node app/installer/sign-ed25519.cjs sign <version> <sha256> [out-sig-path]

const crypto = require('crypto');
const fs = require('fs');
const path = require('path');

const REPO_ROOT = path.resolve(__dirname, '..', '..');
const UPDATES_RS = path.join(REPO_ROOT, 'backend', 'src', 'updates.rs');

function readPinnedPublicKeyHex() {
  const src = fs.readFileSync(UPDATES_RS, 'utf8');
  const m = src.match(/RELEASE_ED25519_PUBLIC_KEY_HEX:\s*&str\s*=\s*"([0-9a-fA-F]{64})"/);
  if (!m) {
    throw new Error(`Could not find RELEASE_ED25519_PUBLIC_KEY_HEX in ${UPDATES_RS}`);
  }
  return m[1].toLowerCase();
}

function loadSigningKey() {
  const raw = (process.env.VELUM_RELEASE_SIGNING_KEY || '').trim();
  if (!raw) {
    throw new Error('VELUM_RELEASE_SIGNING_KEY environment variable is empty.');
  }
  const priv = crypto.createPrivateKey({
    key: Buffer.from(raw, 'base64'),
    format: 'der',
    type: 'pkcs8',
  });
  if (priv.asymmetricKeyType !== 'ed25519') {
    throw new Error(`Expected Ed25519 private key, got ${priv.asymmetricKeyType}`);
  }
  const pub = crypto.createPublicKey(priv);
  const pubDer = pub.export({ type: 'spki', format: 'der' });
  const pubHex = pubDer.subarray(pubDer.length - 32).toString('hex');
  if (pubHex.length !== 64) {
    throw new Error('Failed to extract 32-byte raw Ed25519 public key.');
  }
  const pinnedHex = readPinnedPublicKeyHex();
  if (pubHex !== pinnedHex) {
    throw new Error(
      `VELUM_RELEASE_SIGNING_KEY public key (${pubHex}) does not match pinned RELEASE_ED25519_PUBLIC_KEY_HEX (${pinnedHex}) in backend/src/updates.rs.`
    );
  }
  return { priv, pub, pubHex };
}

function buildMessage(version, sha256) {
  const cleanVer = String(version).trim().replace(/^[vV]/, '');
  const cleanSha = String(sha256).trim().toLowerCase();
  if (!cleanVer) {
    throw new Error('Version must not be empty.');
  }
  if (!/^[0-9a-f]{64}$/.test(cleanSha)) {
    throw new Error(`Invalid 64-hex SHA-256 digest: ${sha256}`);
  }
  return Buffer.from(
    `velum-code-2-installer-v1\nversion=${cleanVer}\nsha256=${cleanSha}\n`,
    'utf8'
  );
}

const [cmd, arg1, arg2, arg3] = process.argv.slice(2);

if (cmd === 'verify-key') {
  const { pubHex } = loadSigningKey();
  process.stdout.write(pubHex);
} else if (cmd === 'sign') {
  if (!arg1 || !arg2) {
    throw new Error('Usage: sign-ed25519.cjs sign <version> <sha256> [out-sig-path]');
  }
  const { priv, pub } = loadSigningKey();
  const msg = buildMessage(arg1, arg2);
  const sig = crypto.sign(null, msg, priv);
  if (sig.length !== 64 || !crypto.verify(null, msg, pub, sig)) {
    throw new Error('Ed25519 self-verification failed.');
  }
  const sigHex = sig.toString('hex');
  if (arg3) {
    fs.writeFileSync(arg3, `${sigHex}  VelumCodeGPUI-Setup.exe\n`, 'ascii');
  }
  process.stdout.write(sigHex);
} else {
  console.error('Usage: sign-ed25519.cjs <verify-key|sign> ...');
  process.exit(2);
}
