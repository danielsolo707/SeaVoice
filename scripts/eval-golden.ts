#!/usr/bin/env bun
/**
 * SeaVoice P3 Golden Evaluation & Regression Suite.
 *
 * Usage:
 *   bun run scripts/eval-golden.ts [--bin target/debug/seavoice.exe] [--static-only] [--with-audio] [--clips <dir>]
 *
 * Measures deterministic pipeline/security/scale/search metrics against a real spawned daemon
 * in an isolated temp directory with a local mock OpenAI-compatible SSE endpoint.
 * Never fabricates speech WER: when --clips <dir> is absent, real audio WER is reported as skipped.
 */
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import * as http from "node:http";
import { spawn, spawnSync } from "node:child_process";

const ROOT = path.resolve(import.meta.dir, "..");
const args = process.argv.slice(2);
const flag = (name: string) => args.includes(name);
const opt = (name: string, fallback: string) => {
  const i = args.indexOf(name);
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback;
};

const STATIC_ONLY = flag("--static-only");
const WITH_AUDIO = flag("--with-audio");
const CLIPS_DIR = opt("--clips", "");
const BIN_PATH = path.resolve(ROOT, opt("--bin", "target/debug/seavoice.exe"));

type Result = { status: "PASS" | "WARN" | "FAIL"; suite: string; name: string; detail: string };
const results: Result[] = [];
const metrics: Record<string, number | string | boolean> = {};

function record(status: Result["status"], suite: string, name: string, detail = "") {
  results.push({ status, suite, name, detail });
  console.log(`[${status}] ${suite} :: ${name}${detail ? " -> " + detail : ""}`);
}

function checkObsHtmlJs() {
  const src = fs.readFileSync(path.join(ROOT, "crates/engine-daemon/src/handlers_core.rs"), "utf8");
  const m = src.match(/pub\(crate\)\s+const\s+OBS_HTML:\s*&str\s*=\s*r#"([\s\S]*?)"#;/);
  if (!m) {
    record("FAIL", "static", "OBS_HTML constant located", "regex did not match");
    return;
  }
  const html = m[1];
  const s = html.match(/<script>([\s\S]*?)<\/script>/);
  if (!s) {
    record("FAIL", "static", "OBS_HTML <script> extracted", "missing <script> tag");
    return;
  }
  const js = s[1];
  try {
    new Function(js);
  } catch (e) {
    record("FAIL", "static", "OBS_HTML JS parses cleanly", String(e));
    return;
  }
  const tmpJs = path.join(os.tmpdir(), `seavoice-obs-check-${process.pid}.js`);
  try {
    fs.writeFileSync(tmpJs, js, "utf8");
    const chk = spawnSync("node", ["--check", tmpJs], { encoding: "utf8" });
    if (chk.error) {
      record("PASS", "static", "OBS_HTML JS parses cleanly (Bun Function check; node unavailable)");
    } else if (chk.status === 0) {
      record("PASS", "static", "OBS_HTML JS parses cleanly (Function + node --check)");
    } else {
      record("FAIL", "static", "OBS_HTML node --check failed", chk.stderr.trim());
    }
  } finally {
    try { fs.rmSync(tmpJs, { force: true }); } catch {}
  }
  if (!html.includes("tokQ")) {
    record("FAIL", "static", "OBS_HTML forwards room token to state/events", "tokQ missing");
  } else {
    record("PASS", "static", "OBS_HTML forwards room token to state/events");
  }

  const serverJsonPath = path.join(ROOT, "server.json");
  if (fs.existsSync(serverJsonPath)) {
    try {
      const sj = JSON.parse(fs.readFileSync(serverJsonPath, "utf8")) as Record<string, unknown>;
      const valid =
        typeof sj.name === "string" &&
        typeof sj.version === "string" &&
        Array.isArray(sj.packages) &&
        sj.packages.length > 0;
      record(valid ? "PASS" : "FAIL", "static", "server.json MCP registry manifest valid");
    } catch (e) {
      record("FAIL", "static", "server.json parses cleanly", String(e));
    }
  } else {
    record("FAIL", "static", "server.json exists at repo root", "missing server.json");
  }
}

function tokenizeWords(s: string): string[] {
  return s
    .toLowerCase()
    .replace(/[\p{P}\p{S}]+/gu, " ")
    .trim()
    .split(/\s+/)
    .filter(Boolean);
}

function levenshtein<T>(a: T[], b: T[]): number {
  const dp = new Array<number>(b.length + 1);
  for (let j = 0; j <= b.length; j++) dp[j] = j;
  for (let i = 1; i <= a.length; i++) {
    let prev = dp[0];
    dp[0] = i;
    for (let j = 1; j <= b.length; j++) {
      const temp = dp[j];
      dp[j] = Math.min(dp[j] + 1, dp[j - 1] + 1, prev + (a[i - 1] === b[j - 1] ? 0 : 1));
      prev = temp;
    }
  }
  return dp[b.length];
}

function evalAudioClipsIfPresent() {
  if (!CLIPS_DIR) {
    record("PASS", "audio-eval", "golden WAV WER/CER hook", "skipped (no --clips <dir> supplied)");
    return;
  }
  if (!fs.existsSync(CLIPS_DIR)) {
    record("FAIL", "audio-eval", "golden clips dir exists", CLIPS_DIR);
    return;
  }
  const langs = ["en", "zh", "fa", "ja"];
  let found = 0;
  for (const lang of langs) {
    const wav = path.join(CLIPS_DIR, `${lang}.wav`);
    const ref = path.join(CLIPS_DIR, `${lang}.ref.txt`);
    const hyp = path.join(CLIPS_DIR, `${lang}.hyp.txt`);
    if (fs.existsSync(wav) && fs.existsSync(ref)) {
      found++;
      if (fs.existsSync(hyp)) {
        const refText = fs.readFileSync(ref, "utf8").trim();
        const hypText = fs.readFileSync(hyp, "utf8").trim();
        const isChar = lang === "zh" || lang === "ja";
        const a = isChar ? [...refText.replace(/\s+/g, "")] : tokenizeWords(refText);
        const b = isChar ? [...hypText.replace(/\s+/g, "")] : tokenizeWords(hypText);
        const rate = a.length ? levenshtein(a, b) / a.length : 0;
        metrics[`${lang}_${isChar ? "cer" : "wer"}`] = Number((rate * 100).toFixed(2));
        record("PASS", "audio-eval", `${lang.toUpperCase()} ${isChar ? "CER" : "WER"}`, `${(rate * 100).toFixed(2)}%`);
      } else {
        record("WARN", "audio-eval", `${lang}.wav found without ${lang}.hyp.txt`, "run ASR transcription to populate hyp");
      }
    }
  }
  if (found === 0) {
    record("WARN", "audio-eval", "no matching {en,zh,fa,ja}.wav + .ref.txt pairs in --clips", CLIPS_DIR);
  }
}

function rawGet(port: number, reqPath: string, headers: Record<string, string> = {}) {
  return new Promise<{ status: number; body: string }>((resolve, reject) => {
    const req = http.request({ host: "127.0.0.1", port, path: reqPath, method: "GET", headers }, (res) => {
      let body = "";
      res.on("data", (c) => (body += c));
      res.on("end", () => resolve({ status: res.statusCode ?? 0, body }));
    });
    req.on("error", reject);
    req.end();
  });
}

function sseFirstStatus(port: number, reqPath: string): Promise<number> {
  return new Promise((resolve, reject) => {
    const req = http.request({ host: "127.0.0.1", port, path: reqPath, method: "GET" }, (res) => {
      const code = res.statusCode ?? 0;
      res.destroy();
      resolve(code);
    });
    req.setTimeout(3000, () => {
      req.destroy();
      reject(new Error(`SSE timeout on ${reqPath}`));
    });
    req.on("error", reject);
    req.end();
  });
}

function parseSrtTimes(srt: string): Array<[number, number]> {
  const re = /(\d{2}):(\d{2}):(\d{2}),(\d{3}) --> (\d{2}):(\d{2}):(\d{2}),(\d{3})/g;
  const toMs = (h: string, m: string, s: string, ms: string) =>
    ((Number(h) * 60 + Number(m)) * 60 + Number(s)) * 1000 + Number(ms);
  const out: Array<[number, number]> = [];
  for (const m of srt.matchAll(re)) {
    out.push([toMs(m[1], m[2], m[3], m[4]), toMs(m[5], m[6], m[7], m[8])]);
  }
  return out;
}

function sampleWorkingSetMb(pid: number): number | null {
  if (process.platform === "win32") {
    const p = spawnSync(
      "powershell",
      ["-NoProfile", "-Command", `(Get-Process -Id ${pid}).WorkingSet64`],
      { encoding: "utf8" }
    );
    const bytes = Number(p.stdout.trim());
    return Number.isFinite(bytes) && bytes > 0 ? Number((bytes / 1048576).toFixed(2)) : null;
  }
  return null;
}

async function waitForHealth(base: string, deadlineMs = 8000): Promise<number> {
  const t0 = Date.now();
  while (Date.now() - t0 < deadlineMs) {
    try {
      const r = await fetch(`${base}/api/health`);
      if (r.ok) return Date.now() - t0;
    } catch {}
    await new Promise((r) => setTimeout(r, 25));
  }
  throw new Error("daemon did not become healthy in time");
}

function pickFreePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = http.createServer();
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      if (!addr || typeof addr === "string") {
        srv.close();
        return reject(new Error("failed to allocate free port"));
      }
      const port = addr.port;
      srv.close(() => resolve(port));
    });
    srv.on("error", reject);
  });
}

async function runLiveSuite() {
  if (!fs.existsSync(BIN_PATH)) {
    record("FAIL", "setup", "daemon binary exists", BIN_PATH);
    return;
  }
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "seavoice-eval-"));
  const port = await pickFreePort();
  const base = `http://127.0.0.1:${port}`;

  let mockCalls = 0;
  let lookupCalls = 0;
  let roomCalls = 0;
  let overrideHits = 0;
  let lastSystemPrompt = "";
  let nonJsonMode = false;
  let hugeErrorMode = false;
  let mockSrv: http.Server | null = null;
  let overrideSrv: http.Server | null = null;
  let proc: ReturnType<typeof spawn> | null = null;

  try {
    overrideSrv = http.createServer((_req, res) => {
      overrideHits++;
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ choices: [{ message: { content: "should never be called" } }] }));
    });
    await new Promise<void>((r) => overrideSrv!.listen(0, "127.0.0.1", r));
    const overridePort = (overrideSrv.address() as { port: number }).port;

    mockSrv = http.createServer((req, res) => {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", () => {
        mockCalls++;
        if (hugeErrorMode) {
          res.writeHead(500, { "Content-Type": "text/plain" });
          const leak = "ERR_sk-proj-SUPERSECRET1234567890 AIzaSyA98765432109876543210987654321 gsk_ABCDEF1234567890123456 ";
          res.end(leak + "Z".repeat(2_000_000));
          return;
        }
        const parsed = (() => {
          try { return JSON.parse(body); } catch { return {}; }
        })();
        const sys = String(parsed?.messages?.[0]?.content ?? "");
        const usr = String(parsed?.messages?.[1]?.content ?? "");
        lastSystemPrompt = sys;
        const combined = (sys + "\n" + usr).toLowerCase();
        let content = "translated";
        if (combined.includes("dictionary lookup") || combined.includes("glossary")) {
          lookupCalls++;
          content = nonJsonMode
            ? "پایدار"
            : JSON.stringify({
                word: "resilient",
                lemma: "resilient",
                pronunciation: "/rɪˈzɪljənt/",
                part_of_speech: "adjective",
                meaning: "مقاوم و پایدار",
                context_translation: "سیستم مقاوم است",
                example: "The resilient pipeline stayed online.",
              });
        } else {
          roomCalls++;
          content = `[mock-tr] ${usr.slice(0, 48)}`;
        }
        setTimeout(() => {
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ choices: [{ message: { content } }] }));
        }, 20);
      });
    });
    await new Promise<void>((r) => mockSrv!.listen(0, "127.0.0.1", r));
    const mockPort = (mockSrv.address() as { port: number }).port;

    proc = spawn(BIN_PATH, ["--data-dir", tmpDir, "serve", "--addr", `127.0.0.1:${port}`, "--allow-lan"], {
      stdio: ["ignore", "pipe", "pipe"],
    });
    let stderr = "";
    proc.stderr?.on("data", (d) => (stderr += d.toString()));
    proc.on("exit", (code, sig) => {
      if (code !== null && code !== 0 && !proc?.killed) {
        console.error(`[DAEMON EXIT] code=${code} sig=${sig} stderr=${stderr.trim()}`);
      }
    });

    const coldLaunchMs = await waitForHealth(base);
    metrics.cold_launch_ms = coldLaunchMs;
    record("PASS", "perf", "cold launch to /api/health", `${coldLaunchMs}ms`);

    const idleRssMb = proc.pid ? sampleWorkingSetMb(proc.pid) : null;
    if (idleRssMb !== null) {
      metrics.idle_rss_mb = idleRssMb;
      record(idleRssMb < 120 ? "PASS" : "WARN", "perf", "daemon idle working set", `${idleRssMb} MB`);
    }

    const daemonToken = fs.readFileSync(path.join(tmpDir, "daemon-token.txt"), "utf8").trim();
    const auth = { "X-SeaVoice-Token": daemonToken };
    const authJson = { ...auth, "Content-Type": "application/json" };

    // 1. Security & Auth (including P3 sensitive GET + LAN room-token enforcement)
    const noTokPost = await fetch(`${base}/api/publish`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ id: 1, speaker: "them", original: "x", translation: "y", lang: "en", partial: false }),
    });
    record(noTokPost.status === 401 ? "PASS" : "FAIL", "security", "POST without token -> 401", `status=${noTokPost.status}`);

    for (const p of [
      "/api/qr",
      "/api/sessions",
      "/api/search?q=hi",
      "/api/live/export?format=srt",
      "/api/vault/providers",
      "/api/diagnostics/logs",
      "/api/pipeline/config",
      "/api/state",
      "/api/room/translate?id=1&lang=fa",
      "/api/hardware",
    ]) {
      const r = await fetch(`${base}${p}`);
      record(r.status === 401 ? "PASS" : "FAIL", "security", `LAN unauth GET ${p} -> 401`, `status=${r.status}`);
    }

    const unauthEventsStatus = await sseFirstStatus(port, "/api/events");
    record(unauthEventsStatus === 401 ? "PASS" : "FAIL", "security", "LAN unauth SSE /api/events -> 401", `status=${unauthEventsStatus}`);

    const qrRes = await fetch(`${base}/api/qr`, { headers: auth });
    const qrJson = (await qrRes.json()) as { room_token?: string; url?: string };
    const roomToken = qrJson.room_token ?? "";
    const roomOk = roomToken.length === 24 && (qrJson.url ?? "").includes(`token=${roomToken}`);
    record(roomOk ? "PASS" : "FAIL", "security", "authenticated /api/qr returns 24-hex room token", `len=${roomToken.length}`);

    const stateWithRoom = await fetch(`${base}/api/state?token=${roomToken}`);
    record(stateWithRoom.status === 200 ? "PASS" : "FAIL", "security", "LAN /api/state with room token -> 200", `status=${stateWithRoom.status}`);

    const eventsWithRoom = await sseFirstStatus(port, `/api/events?token=${roomToken}`);
    record(eventsWithRoom === 200 ? "PASS" : "FAIL", "security", "LAN /api/events with room token -> 200", `status=${eventsWithRoom}`);

    const qrWithRoom = await fetch(`${base}/api/qr?token=${roomToken}`);
    record(qrWithRoom.status === 401 ? "PASS" : "FAIL", "security", "LAN /api/qr rejects room token -> 401", `status=${qrWithRoom.status}`);

    const evilOrigin = await fetch(`${base}/api/health`, { headers: { Origin: "https://evil.example" } });
    record(evilOrigin.status === 403 ? "PASS" : "FAIL", "security", "evil Origin -> 403", `status=${evilOrigin.status}`);

    const crossSite = await fetch(`${base}/api/health`, { headers: { "Sec-Fetch-Site": "cross-site" } });
    record(crossSite.status === 403 ? "PASS" : "FAIL", "security", "cross-site GET -> 403", `status=${crossSite.status}`);

    const rebind = await rawGet(port, "/api/health", { Host: "evil.attacker.com:8787" });
    record(rebind.status === 403 ? "PASS" : "FAIL", "security", "DNS rebinding Host -> 403", `status=${rebind.status}`);

    const ipv6Host = await rawGet(port, "/api/health", { Host: `[::1]:${port}` });
    record(ipv6Host.status === 200 ? "PASS" : "FAIL", "security", "IPv6 [::1]:port Host -> 200", `status=${ipv6Host.status}`);

    for (const badPath of ["C:\\Windows\\win.ini", path.join(tmpDir, "vault.json"), path.join(tmpDir, "daemon-token.txt"), path.join(tmpDir, "seavoice.db")]) {
      const r = await fetch(`${base}/api/media/file?path=${encodeURIComponent(badPath)}`, { headers: auth });
      const ok = r.status === 403 || r.status === 404;
      record(ok ? "PASS" : "FAIL", "security", `media traversal ${path.basename(badPath)}`, `status=${r.status}`);
    }

    // Configure mock vault provider + verify vault key override protection & 2MB error redaction
    await fetch(`${base}/api/vault/connect`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({ provider_id: "openai", api_key: "sk-proj-VAULTKEY99999999999" }),
    });
    const leakTest = await fetch(`${base}/api/translate`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({
        provider_id: "openai",
        base_url: `http://127.0.0.1:${overridePort}/v1`,
        text: "hello",
        target_lang: "fa",
        publish: false,
      }),
    });
    record(
      leakTest.status === 502 && overrideHits === 0 ? "PASS" : "FAIL",
      "security",
      "vault key blocked from override base_url",
      `status=${leakTest.status} overrideHits=${overrideHits}`
    );

    const vcRes = await fetch(`${base}/api/vault/connect`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({
        provider_id: "openai-compatible",
        api_key: "sk-mock-12345",
        base_url: `http://127.0.0.1:${mockPort}/v1`,
        default_model: "mock-llm",
      }),
    });
    if (!vcRes.ok) record("FAIL", "setup", "mock vault connect", `status=${vcRes.status}`);
    const curCfg = (await (await fetch(`${base}/api/pipeline/config`, { headers: auth })).json()) as Record<string, unknown>;
    const cfgRes = await fetch(`${base}/api/pipeline/config`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({
        ...curCfg,
        translation_provider_id: "openai-compatible",
        translation_model: "mock-llm",
        target_language: "fa",
        streaming: false,
      }),
    });
    if (!cfgRes.ok) record("FAIL", "setup", "mock pipeline config", `status=${cfgRes.status}`);

    hugeErrorMode = true;
    const errRes = await fetch(`${base}/api/translate`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({ provider_id: "openai-compatible", text: "boom", target_lang: "fa", publish: false }),
    });
    hugeErrorMode = false;
    const errText = await errRes.text();
    const anyLeak =
      errText.includes("SUPERSECRET1234567890") ||
      errText.includes("AIzaSyA9876543210") ||
      errText.includes("gsk_ABCDEF123456");
    record(!anyLeak && errText.length <= 4400 ? "PASS" : "FAIL", "security", "2MB multi-secret error redacted & capped", `len=${errText.length} anyLeak=${anyLeak}`);

    // 2. Limits & CSS Injection Sanitization
    const bigPub = await fetch(`${base}/api/publish`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({ id: 9, speaker: "them", original: "A".repeat(200_000), translation: "B", lang: "en", partial: false }),
    });
    record(bigPub.status === 400 ? "PASS" : "FAIL", "limits", "200KB publish -> 400", `status=${bigPub.status}`);

    const badTier = await fetch(`${base}/api/pipeline/config`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({
        asr_tier: "bogus",
        asr_provider_id: "local",
        asr_model: "m",
        asr_language: "auto",
        translation_tier: "custom",
        translation_provider_id: "openai-compatible",
        translation_model: "mock-llm",
        target_language: "fa",
        vocabulary: "",
        worker_url: "",
        dictate_paste_on_you: false,
      }),
    });
    record(badTier.status === 400 ? "PASS" : "FAIL", "limits", "bogus pipeline tier -> 400", `status=${badTier.status}`);

    const prefsRes = await fetch(`${base}/api/overlay/prefs`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({
        layout_mode: "bogus",
        font_size: 999,
        opacity: 0.96,
        theme: "sea",
        mode: "dusk",
        overlay_style: "cinema",
        display_lines: "both",
        text_outline: true,
        auto_hide_sec: 9999,
        click_through: false,
        glass_tint: 5.0,
        original_color: "#fff;background:url(http://evil.invalid)",
        translation_bg: "expression(alert(1))",
        original_opacity: -5.0,
      }),
    });
    const prefsJson = (await prefsRes.json()) as { prefs?: Record<string, unknown> };
    const p = prefsJson.prefs ?? {};
    const sanitizedOk =
      p.layout_mode === "rollup" &&
      p.font_size === 56 &&
      p.original_color === "" &&
      p.translation_bg === "" &&
      Math.abs(Number(p.original_opacity) - 0.15) < 1e-4;
    record(sanitizedOk ? "PASS" : "FAIL", "limits", "overlay CSS injection & bounds sanitized");

    // 3. Multilingual Golden Fixtures (EN / ZH / FA / JA) + 2,500-line scale & 5 export formats
    const goldenLines = [
      { id: 1, speaker: "them", original: "The resilient pipeline stayed online under heavy load.", translation: "خط لوله مقاوم زیر بار سنگین آنلاین ماند.", lang: "en", partial: false },
      { id: 2, speaker: "them", original: "我们正在测试中文字幕实时搜索功能。", translation: "ما در حال تست جستجوی زنده زیرنویس چینی هستیم.", lang: "zh", partial: false },
      { id: 3, speaker: "them", original: "من نمی‌خواهم كیفیت صدا خراب شود و يادگيرى متوقف گردد.", translation: "I do not want audio quality to degrade.", lang: "fa", partial: false },
      { id: 4, speaker: "them", original: "リアルタイム翻訳の遅延を計測しています。", translation: "در حال اندازه‌گیری تأخیر ترجمه زنده هستیم.", lang: "ja", partial: false },
    ];
    const tPub = Date.now();
    for (const ln of goldenLines) {
      await fetch(`${base}/api/publish`, { method: "POST", headers: authJson, body: JSON.stringify(ln) });
    }
    const BATCH = 20;
    for (let i = 5; i <= 2500; i += BATCH) {
      const slice: Promise<Response>[] = [];
      for (let j = i; j < Math.min(i + BATCH, 2501); j++) {
        slice.push(
          fetch(`${base}/api/publish`, {
            method: "POST",
            headers: authJson,
            body: JSON.stringify({
              id: j,
              speaker: j % 2 === 0 ? "them" : "you",
              original: `Dialogue line ${j} verifying full session export durability`,
              translation: `خط دیالوگ ${j} برای راستی‌آزمایی خروجی کامل جلسه`,
              lang: "en",
              partial: false,
            }),
          })
        );
      }
      await Promise.all(slice);
    }
    const pubMs = Date.now() - tPub;
    metrics.publish_2500_ms = pubMs;

    const counts: Record<string, number> = {};
    let assOk = false;
    let srtNoOverlap = true;
    for (const fmt of ["ass", "srt", "vtt", "jsonl", "txt"]) {
      const r = await fetch(`${base}/api/live/export?format=${fmt}`, { headers: auth });
      const d = (await r.json()) as { count?: number; content?: string };
      counts[fmt] = d.count ?? -1;
      if (fmt === "ass") {
        assOk = Boolean(d.content?.includes("[V4+ Styles]") && d.content?.includes("\u202B"));
      }
      if (fmt === "srt" && d.content) {
        const times = parseSrtTimes(d.content);
        for (let k = 1; k < times.length; k++) {
          if (times[k][0] < times[k - 1][0]) srtNoOverlap = false;
          // For cues separated by >350ms, render_srt must clamp end strictly before next start.
          if (times[k][0] - times[k - 1][0] > 350 && times[k][0] < times[k - 1][1]) {
            srtNoOverlap = false;
          }
        }
      }
    }
    const all2500 = Object.values(counts).every((v) => v === 2500);
    record(
      all2500 && assOk && srtNoOverlap ? "PASS" : "FAIL",
      "scale",
      `2,500-line publish (${pubMs}ms) + 5 export formats`,
      `counts=${Object.values(counts).join("/")} assRtl=${assOk} srtNoOverlap=${srtNoOverlap}`
    );

    // 4. Multilingual FTS5 Recall & Latency
    const tSearch = Date.now();
    const queries = {
      en: "resilient",
      cjk2: "测试",
      cjk4: "中文字幕",
      zwnj: "نمیخواهم",
      ar: "کیفیت",
      ja: "リアルタイム",
    };
    const hits: Record<string, number> = {};
    for (const [k, q] of Object.entries(queries)) {
      const r = await fetch(`${base}/api/search?q=${encodeURIComponent(q)}`, { headers: auth });
      const d = (await r.json()) as { hits?: unknown[] };
      hits[k] = d.hits?.length ?? 0;
    }
    const searchMs = Date.now() - tSearch;
    metrics.search_6queries_ms = searchMs;
    const recallOk = Object.values(hits).every((c) => c >= 1);
    record(
      recallOk ? "PASS" : "FAIL",
      "search",
      `2,500-row FTS5 EN/CJK/ZWNJ/Arabic/JA (${searchMs}ms)`,
      Object.entries(hits).map(([k, v]) => `${k}=${v}`).join(" ")
    );

    // 5. Lookup 60x Cache Storm + Non-JSON Dict Recovery
    lookupCalls = 0;
    await fetch(`${base}/api/lookup`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({ word: "resilient", context: "The resilient pipeline stayed online.", source_lang: "en", target_lang: "fa" }),
    });
    const tLookup = Date.now();
    const stormLookup = await Promise.all(
      Array.from({ length: 60 }, () =>
        fetch(`${base}/api/lookup`, {
          method: "POST",
          headers: authJson,
          body: JSON.stringify({ word: "resilient", context: "The resilient pipeline stayed online.", source_lang: "en", target_lang: "fa" }),
        }).then((r) => r.json() as Promise<{ ok?: boolean; cached?: boolean }>)
      )
    );
    metrics.lookup_60x_ms = Date.now() - tLookup;
    const all60Cached = stormLookup.every((x) => x.ok && x.cached);
    record(lookupCalls === 1 && all60Cached ? "PASS" : "FAIL", "lookup", "60x concurrent lookup cache storm", `llmCalls=${lookupCalls} all60Cached=${all60Cached}`);

    nonJsonMode = true;
    const njRes = await fetch(`${base}/api/lookup`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({ word: "steady", context: "Keep it steady.", source_lang: "en", target_lang: "fa" }),
    });
    nonJsonMode = false;
    const njJson = (await njRes.json()) as { ok?: boolean; entry?: { meaning?: string } };
    record(njJson.ok && njJson.entry?.meaning === "پایدار" ? "PASS" : "FAIL", "lookup", "non-JSON dict recovery", `meaning=${njJson.entry?.meaning}`);

    // Verify live translation observability metrics exist on /api/pipeline/diagnostics
    const diagRes = await fetch(`${base}/api/pipeline/diagnostics`, { headers: auth });
    const diagJson = (await diagRes.json()) as Record<string, unknown>;
    const diagFieldsOk =
      typeof diagJson.last_asr_elapsed_ms === "number" &&
      typeof diagJson.last_translate_ms === "number" &&
      typeof diagJson.last_translate_ttft_ms === "number" &&
      typeof diagJson.translate_cache_hits === "number" &&
      typeof diagJson.translate_cache_misses === "number";
    record(diagRes.status === 200 && diagFieldsOk ? "PASS" : "FAIL", "live-metrics", "pipeline diagnostics exposes latency/TTFT/cache counters");

    // End-to-end re-translate check: bypasses cache, updates feed + SQLite FTS5 index!
    const callsBeforeRetr = mockCalls;
    const retrRes = await fetch(`${base}/api/live/retranslate`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({ id: 1, preset: "technical" }),
    });
    const retrJson = (await retrRes.json()) as { ok?: boolean; translation?: string; elapsed_ms?: number };
    const retrOk =
      retrRes.status === 200 &&
      Boolean(retrJson.ok) &&
      mockCalls === callsBeforeRetr + 1 &&
      Boolean(retrJson.translation?.includes("[mock-tr]")) &&
      lastSystemPrompt.toLowerCase().includes("technical meetings");
    record(
      retrOk ? "PASS" : "FAIL",
      "retranslate",
      "POST /api/live/retranslate applies true preset override & bypasses cache",
      `status=${retrRes.status} callsDelta=${mockCalls - callsBeforeRetr} ms=${retrJson.elapsed_ms ?? -1}`
    );
    const ftsAfterRetr = await fetch(`${base}/api/search?q=${encodeURIComponent("mock-tr")}`, { headers: auth });
    const ftsRetrJson = (await ftsAfterRetr.json()) as { hits?: unknown[] };
    record(
      (ftsRetrJson.hits?.length ?? 0) >= 1 ? "PASS" : "FAIL",
      "retranslate",
      "FTS5 index stays synced after cue re-translation",
      `hits=${ftsRetrJson.hits?.length ?? 0}`
    );

    // 6. Room Lang Allowlist + 100-viewer Cold Stampede Single-Flight Coalescing
    const badLang = await fetch(`${base}/api/room/translate?id=1&lang=xx-evil&token=${roomToken}`);
    record(badLang.status === 400 ? "PASS" : "FAIL", "room", "invalid lang -> 400", `status=${badLang.status}`);

    roomCalls = 0;
    const langs = ["de", "fr", "es", "ar", "ru"];
    const stampede = await Promise.all(
      Array.from({ length: 100 }, (_, i) =>
        fetch(`${base}/api/room/translate?id=1&lang=${langs[i % langs.length]}&token=${roomToken}`).then((r) => r.status)
      )
    );
    const ok100 = stampede.filter((s) => s === 200).length;
    metrics.room_stampede_llm_calls = roomCalls;
    record(ok100 === 100 && roomCalls <= 5 ? "PASS" : "FAIL", "room", "100-viewer cold stampede single-flight", `llmCalls=${roomCalls}/100 ok=${ok100}/100`);

    // 7. Optional real WASAPI fallback check (outside restricted sandboxes)
    if (WITH_AUDIO) {
      const stRes = await fetch(`${base}/api/live/start`, {
        method: "POST",
        headers: authJson,
        body: JSON.stringify({ target_app: "nonexistent-app-xyz-999.exe" }),
      });
      const stJson = (await stRes.json()) as { running?: boolean; capture_mode?: string };
      await fetch(`${base}/api/live/stop`, { method: "POST", headers: authJson, body: "{}" });
      record(stRes.status === 200 && stJson.running ? "PASS" : "FAIL", "audio", "process-loopback fallback on missing PID", JSON.stringify(stJson));
    } else {
      record("PASS", "audio", "WASAPI live start check", "skipped (pass --with-audio on desktop host)");
    }

    // 8. 250 Mixed Concurrent HTTP Storm (64-wide worker pool stays below Windows SOMAXCONN while hammering the daemon)
    const tStorm = Date.now();
    const stormErrs: Record<string, number> = {};
    const statuses: number[] = new Array(250).fill(0);
    let nextIdx = 0;
    const workers = Array.from({ length: 64 }, async () => {
      while (true) {
        const i = nextIdx++;
        if (i >= 250) break;
        const mod = i % 5;
        const p =
          mod === 0
            ? fetch(`${base}/api/health`)
            : mod === 1
              ? fetch(`${base}/api/state?token=${roomToken}`)
              : mod === 2
                ? fetch(`${base}/api/search?q=resilient`, { headers: auth })
                : mod === 3
                  ? fetch(`${base}/api/room/translate?id=1&lang=de&token=${roomToken}`)
                  : fetch(`${base}/api/overlay/prefs`, { headers: auth });
        statuses[i] = await p
          .then((r) => r.status)
          .catch((e: { code?: string }) => {
            const k = e?.code || String(e);
            stormErrs[k] = (stormErrs[k] ?? 0) + 1;
            return -1;
          });
      }
    });
    await Promise.all(workers);
    const stormMs = Date.now() - tStorm;
    const failed = statuses.filter((s) => s !== 200).length;
    metrics.storm_250_ms = stormMs;
    const aliveAfter = await fetch(`${base}/api/health`).then((r) => r.status).catch(() => -1);
    const errDetail = Object.keys(stormErrs).length ? ` errs=${JSON.stringify(stormErrs)}` : "";
    record(
      failed === 0 && aliveAfter === 200 ? "PASS" : "FAIL",
      "storm",
      "250 mixed concurrent HTTP requests",
      `failed=${failed}/250 aliveAfter=${aliveAfter} ms=${stormMs}${errDetail}`
    );

    // 9. Real Spawned Stdio MCP (`seavoice mcp --self-check` + JSON-RPC stdio + Streamable HTTP /mcp security)
    const selfChk = spawnSync(BIN_PATH, ["--data-dir", tmpDir, "mcp", "--self-check"], {
      encoding: "utf8",
      timeout: 10_000,
    });
    let selfChkOk = false;
    try {
      const parsed = JSON.parse(selfChk.stdout || "{}") as { ok?: boolean; tool_count?: number; read_only?: boolean };
      selfChkOk = selfChk.status === 0 && parsed.ok === true && parsed.tool_count === 10 && parsed.read_only === true;
    } catch {}
    record(
      selfChkOk ? "PASS" : "FAIL",
      "mcp",
      "CLI `seavoice mcp --self-check` passes with 10 annotated read-only tools",
      `exit=${selfChk.status}`
    );

    const stdioInput = [
      JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-11-25" } }),
      JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }),
      JSON.stringify({ jsonrpc: "2.0", id: 2, method: "ping" }),
      JSON.stringify({ jsonrpc: "2.0", id: 3, method: "tools/list" }),
      JSON.stringify({ jsonrpc: "2.0", id: 4, method: "tools/call", params: { name: "search_transcripts", arguments: { query: "resilient", limit: 5 } } }),
      JSON.stringify({ jsonrpc: "2.0", id: 5, method: "resources/read", params: { uri: "seavoice://sessions" } }),
      JSON.stringify({ jsonrpc: "2.0", id: 6, method: "prompts/list" }),
    ].join("\n") + "\n";
    const mcpRun = spawnSync(BIN_PATH, ["--data-dir", tmpDir, "mcp"], {
      input: stdioInput,
      encoding: "utf8",
      timeout: 10_000,
    });
    let stdioOk = false;
    let stdioDetail = `exit=${mcpRun.status}`;
    try {
      const outLines = (mcpRun.stdout || "")
        .split(/\r?\n/)
        .map((l) => l.trim())
        .filter(Boolean)
        .map((l) => JSON.parse(l) as Record<string, unknown>);
      // 6 responses (notification produces no line)
      const toolsArr = (outLines[2]?.result as { tools?: Array<{ annotations?: Record<string, unknown> }> })?.tools ?? [];
      const allHints =
        toolsArr.length === 10 &&
        toolsArr.every(
          (t) =>
            t.annotations?.readOnlyHint === true &&
            t.annotations?.destructiveHint === false &&
            t.annotations?.idempotentHint === true &&
            t.annotations?.openWorldHint === false
        );
      const searchHits = (outLines[3]?.result as { structuredContent?: { returned?: number } })?.structuredContent?.returned ?? 0;
      const promptsArr = (outLines[5]?.result as { prompts?: unknown[] })?.prompts ?? [];
      stdioOk = mcpRun.status === 0 && outLines.length === 6 && allHints && searchHits >= 1 && promptsArr.length === 5;
      stdioDetail = `lines=${outLines.length} tools=${toolsArr.length} allHints=${allHints} hits=${searchHits} prompts=${promptsArr.length}`;
    } catch (e) {
      stdioDetail = String(e);
    }
    record(stdioOk ? "PASS" : "FAIL", "mcp", "real spawned `seavoice mcp` stdio E2E (zero stdout noise)", stdioDetail);

    // Streamable HTTP /mcp: disabled by default -> 403, then toggle on -> works with Bearer auth
    const mcpOff = await fetch(`${base}/mcp`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "ping" }),
    });
    record(mcpOff.status === 403 ? "PASS" : "FAIL", "mcp", "HTTP /mcp disabled by default -> 403", `status=${mcpOff.status}`);

    const mcpNoAuth = await fetch(`${base}/mcp`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "ping" }),
    });
    record(mcpNoAuth.status === 401 ? "PASS" : "FAIL", "mcp", "HTTP /mcp without token -> 401", `status=${mcpNoAuth.status}`);

    await fetch(`${base}/api/mcp/http-toggle`, {
      method: "POST",
      headers: authJson,
      body: JSON.stringify({ enabled: true }),
    });
    const mcpLive = await fetch(`${base}/mcp`, {
      method: "POST",
      headers: { Authorization: `Bearer ${daemonToken}`, "Content-Type": "application/json", "MCP-Protocol-Version": "2025-11-25" },
      body: JSON.stringify({ jsonrpc: "2.0", id: 9, method: "tools/call", params: { name: "get_live_status", arguments: { limit: 3 } } }),
    });
    const mcpLiveJson = (await mcpLive.json()) as { result?: { structuredContent?: { live_connected?: boolean } } };
    record(
      mcpLive.status === 200 && mcpLiveJson.result?.structuredContent?.live_connected === true ? "PASS" : "FAIL",
      "mcp",
      "HTTP /mcp opt-in live daemon query with Bearer token",
      `status=${mcpLive.status}`
    );

    metrics.mock_total_calls = mockCalls;
    void stderr;
  } finally {
    if (proc && !proc.killed) {
      proc.kill("SIGTERM");
      await new Promise((r) => setTimeout(r, 350));
    }
    mockSrv?.close();
    overrideSrv?.close();
    try { fs.rmSync(tmpDir, { recursive: true, force: true }); } catch {}
  }
}

async function main() {
  checkObsHtmlJs();
  evalAudioClipsIfPresent();
  if (!STATIC_ONLY) {
    await runLiveSuite();
  }
  const counts = {
    PASS: results.filter((r) => r.status === "PASS").length,
    WARN: results.filter((r) => r.status === "WARN").length,
    FAIL: results.filter((r) => r.status === "FAIL").length,
  };
  console.log("\n=== SEAVOICE GOLDEN EVAL SUMMARY ===");
  console.log(JSON.stringify({ counts, metrics }, null, 2));
  if (counts.FAIL > 0) process.exit(1);
}

main().catch((err) => {
  console.error("Fatal eval error:", err);
  process.exit(1);
});
