import crypto from 'node:crypto';
import path from 'node:path';
import type { MiddlewareHandler } from 'hono';
import { CONFIG_DIR, readEnvFile } from './env.js';
import { loadMcpHttpConfig } from './mcp.js';

interface AccessConfig {
  enabled: boolean;
  enforceAll: boolean;
  teamDomain: string;
  aud: string;
  allowedEmails: string[];
}

interface JwkEntry {
  kid: string;
  kty: string;
  n: string;
  e: string;
  alg?: string;
}

const ACCESS_ENV_FILE = process.env.CF_ACCESS_ENV_FILE || path.join(CONFIG_DIR, 'access.env');

export function loadAccessConfig(): AccessConfig {
  const fileEnv = readEnvFile(ACCESS_ENV_FILE);
  const rawDomain = (process.env.CF_ACCESS_TEAM_DOMAIN || fileEnv.CF_ACCESS_TEAM_DOMAIN || '').trim();
  const teamDomain = rawDomain
    .replace(/^https?:\/\//i, '')
    .replace(/\/+$/, '');
  const aud = (process.env.CF_ACCESS_AUD || fileEnv.CF_ACCESS_AUD || '').trim();
  const allowedRaw = (process.env.CF_ACCESS_ALLOWED_EMAILS || fileEnv.CF_ACCESS_ALLOWED_EMAILS || '').trim();
  const allowedEmails = allowedRaw
    ? allowedRaw
        .split(',')
        .map((s) => s.trim().toLowerCase())
        .filter(Boolean)
    : [];
  const enforceAll =
    (process.env.CF_ACCESS_ENFORCE || fileEnv.CF_ACCESS_ENFORCE || 'true').trim().toLowerCase() !== 'false';

  return {
    enabled: Boolean(teamDomain && aud),
    enforceAll,
    teamDomain,
    aud,
    allowedEmails,
  };
}

let cachedKeys: JwkEntry[] = [];
let cachedKeysAt = 0;
let cachedTeamDomain = '';

async function fetchJwks(teamDomain: string, force = false): Promise<JwkEntry[]> {
  const now = Date.now();
  if (!force && cachedTeamDomain === teamDomain && cachedKeys.length > 0 && now - cachedKeysAt < 3600_000) {
    return cachedKeys;
  }
  const url = `https://${teamDomain}/cdn-cgi/access/certs`;
  const res = await fetch(url, { signal: AbortSignal.timeout(6000) });
  if (!res.ok) throw new Error(`JWKS fetch failed (${res.status})`);
  const data = (await res.json()) as { keys?: JwkEntry[] };
  cachedKeys = Array.isArray(data.keys) ? data.keys : [];
  cachedKeysAt = now;
  cachedTeamDomain = teamDomain;
  return cachedKeys;
}

function base64UrlToBuffer(input: string): Buffer {
  const normalized = input.replace(/-/g, '+').replace(/_/g, '/');
  const pad = normalized.length % 4 === 0 ? '' : '='.repeat(4 - (normalized.length % 4));
  return Buffer.from(normalized + pad, 'base64');
}

function extractCookieToken(cookieHeader: string | undefined): string {
  if (!cookieHeader) return '';
  for (const part of cookieHeader.split(';')) {
    const idx = part.indexOf('=');
    if (idx === -1) continue;
    const k = part.slice(0, idx).trim();
    if (k === 'CF_Authorization') {
      return part.slice(idx + 1).trim();
    }
  }
  return '';
}

async function verifyCfAccessJwt(
  token: string,
  cfg: AccessConfig,
): Promise<{ ok: boolean; email?: string; reason?: string }> {
  const parts = token.split('.');
  if (parts.length !== 3) return { ok: false, reason: 'malformed_jwt' };
  const [headerB64, payloadB64, sigB64] = parts;

  let header: { kid?: string; alg?: string };
  let payload: { aud?: string | string[]; iss?: string; exp?: number; nbf?: number; email?: string; sub?: string };
  try {
    header = JSON.parse(base64UrlToBuffer(headerB64).toString('utf-8'));
    payload = JSON.parse(base64UrlToBuffer(payloadB64).toString('utf-8'));
  } catch {
    return { ok: false, reason: 'invalid_json' };
  }

  if (header.alg !== 'RS256' || !header.kid) {
    return { ok: false, reason: 'unsupported_alg' };
  }

  const nowSec = Math.floor(Date.now() / 1000);
  if (typeof payload.exp !== 'number' || payload.exp <= nowSec - 30) {
    return { ok: false, reason: 'token_expired' };
  }
  if (typeof payload.nbf === 'number' && payload.nbf > nowSec + 30) {
    return { ok: false, reason: 'token_not_yet_valid' };
  }

  const expectedIss = `https://${cfg.teamDomain}`;
  if (payload.iss !== expectedIss) {
    return { ok: false, reason: 'issuer_mismatch' };
  }

  const audList = Array.isArray(payload.aud) ? payload.aud : payload.aud ? [payload.aud] : [];
  if (!audList.includes(cfg.aud)) {
    return { ok: false, reason: 'audience_mismatch' };
  }

  let keys = await fetchJwks(cfg.teamDomain, false);
  let jwk = keys.find((k) => k.kid === header.kid);
  if (!jwk) {
    keys = await fetchJwks(cfg.teamDomain, true);
    jwk = keys.find((k) => k.kid === header.kid);
  }
  if (!jwk) return { ok: false, reason: 'unknown_kid' };

  const pubKey = crypto.createPublicKey({ key: jwk as unknown as crypto.JsonWebKey, format: 'jwk' });
  const signingInput = Buffer.from(`${headerB64}.${payloadB64}`, 'utf-8');
  const signature = base64UrlToBuffer(sigB64);
  const sigValid = crypto.verify('RSA-SHA256', signingInput, pubKey, signature);
  if (!sigValid) return { ok: false, reason: 'invalid_signature' };

  const email = (payload.email || '').toLowerCase();
  if (cfg.allowedEmails.length > 0 && (!email || !cfg.allowedEmails.includes(email))) {
    return { ok: false, reason: 'email_not_allowed' };
  }

  return { ok: true, email };
}

export function cfAccessMiddleware(): MiddlewareHandler {
  return async (c, next) => {
    const cfg = loadAccessConfig();
    if (!cfg.enabled) {
      return next();
    }

    const reqPath = new URL(c.req.url).pathname;
    const viaCloudflare = Boolean(c.req.header('cf-ray') || c.req.header('cf-connecting-ip'));

    // Allow local watchdog health probe on loopback without Cloudflare headers
    if (reqPath === '/api/health' && !viaCloudflare) {
      return next();
    }

    // Loopback-only internal IPC for local CLI / stdio MCP (verified via 0600 .hub-local-token)
    if (reqPath.startsWith('/api/internal/')) {
      if (viaCloudflare) {
        return c.json({ error: 'Forbidden: internal loopback endpoint' }, 403);
      }
      return next();
    }

    // Sub-node pairing & telemetry/RPC protocol routes authenticate via pairing code or Bearer SHA-256 node token
    if (reqPath === '/api/nodes/pair/complete' || reqPath.startsWith('/api/node/')) {
      return next();
    }

    // Optional Streamable HTTP MCP endpoint (/mcp) uses its own timing-safe Bearer Token auth
    // unless MCP_REQUIRE_CF_ACCESS=true is explicitly set for dual-layer enforcement.
    if (reqPath === '/mcp') {
      const mcpCfg = loadMcpHttpConfig();
      if (mcpCfg.enabled && !mcpCfg.requireCfAccess) {
        return next();
      }
    }

    // If enforceAll is false, only enforce on traffic coming through Cloudflare
    if (!cfg.enforceAll && !viaCloudflare) {
      return next();
    }

    const token =
      c.req.header('cf-access-jwt-assertion') || extractCookieToken(c.req.header('cookie'));

    if (!token) {
      return c.json({ error: 'Unauthorized: Cloudflare Access authentication required' }, 401);
    }

    try {
      const verified = await verifyCfAccessJwt(token, cfg);
      if (!verified.ok) {
        return c.json({ error: `Forbidden: ${verified.reason || 'invalid_access_token'}` }, 403);
      }
      if (verified.email) {
        c.header('X-Authenticated-User', verified.email);
      }
      return next();
    } catch {
      return c.json({ error: 'Authentication verification temporarily unavailable' }, 503);
    }
  };
}
