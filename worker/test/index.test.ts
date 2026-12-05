import { expect, test } from "vitest";
import { compareVersions, esc, handleAdmin, hardwareHtml, humanSize, mobileCard, mobileLive, worldMap } from "../src/admin";
import worker, { insert, isWeeklySlot, parseEvent } from "../src/index";
import { handleLicense, hubSignatureOk, inCidr, mayActivate, plxSignatureOk, refundLast, newKey, periodEnd, planOf, verifySignature } from "../src/license";
import { handleMail, keyMail, weekNumbers, weeklyText } from "../src/mail";
import { buyPage, js, pickLang } from "../src/pages";
import { LANGS, USD, money, word } from "../src/i18n";
import { base58, payUrl, received, USDC_MINT } from "../src/plx";
import { adsScript, downloadLabel, platformOf, sourceOf } from "../src/site";

test("validates events the way server/ does", () => {
  const good = `{"install_id":"abc-123","version":"0.1.0","os":"linux","client":"tui","kind":"scan","files":10,"bytes":2048,"junk_bytes":2048}`;
  expect(parseEvent(good).sizes).toEqual([2048, 0, 2048, 0, 0]);
  expect(() => parseEvent(good.replace("abc-123", "<script>"))).toThrow();
  expect(() => parseEvent(good.replace('"scan"', '"drop"'))).toThrow();
  expect(() => parseEvent(good.replace("10", "-1"))).toThrow();
  expect(() => parseEvent(good.replace('"files":10', '"specs":[]'))).toThrow();

  const open = `{"install_id":"abc-123","version":"0.2.0","os":"macos","client":"gui","kind":"open",
    "specs":[{"kind":"İşlemci","brand":"Apple","name":"Apple M5 Pro <b>","detail":"15 çekirdek"}]}`;
  const ev = parseEvent(open);
  expect(() => parseEvent(open.replace("15 çekirdek", "a\\u0007"))).toThrow();
  const html = hardwareHtml("2026-10-29 10:00:00", ev.specs!);
  expect(html).toContain("[APPLE]");
  expect(html).toContain("Apple M5 Pro &lt;b&gt;");
  expect(html).not.toContain("Pro <b>");
});

test("events from 0.4: features, plan and store", () => {
  const vault = `{"install_id":"abc-123","version":"0.4.0","os":"macos","client":"gui","kind":"vault","detail":"encrypt","plan":"free","channel":"appstore"}`;
  expect(parseEvent(vault)).toMatchObject({ kind: "vault", detail: "encrypt", plan: "free", channel: "appstore" });
  expect(parseEvent(vault.replace(',"plan":"free","channel":"appstore"', "")).plan).toBeNull();
  expect(() => parseEvent(vault.replace('"free"', '"gold"'))).toThrow();
  expect(() => parseEvent(vault.replace('"appstore"', '"steam"'))).toThrow();
  expect(() => parseEvent(vault.replace('"encrypt"', '"<b>"'))).toThrow();
  expect(parseEvent(vault.replace('"vault"', '"ping"')).kind).toBe("ping");
  expect(parseEvent(vault.replace('"vault"', '"applock"').replace('"encrypt"', '"lock"')).kind).toBe("applock");
  expect(parseEvent(vault.replace('"appstore"', '"playstore"').replace('"macos"', '"android"'))).toMatchObject({ os: "android", channel: "playstore" });
});

const DAY_S = 86400;

test("mobile live: counts, status of each phone, and what a phone reports is escaped", () => {
  const t = 1_800_000_000;
  const html = mobileLive(
    {
      counts: [{ os: "ios", live: 2, hour: 3, today: 4, week: 5, month: 6 }, { os: "android", live: 1, hour: 1, today: 1, week: 1, month: 1 }],
      devices: [{ os: "ios", type: "Tablet", live: 7, hour: 8, today: 9, week: 10, month: 11 }, { os: "android", type: null, live: 12 }],
      recent: [
        { id: "aaaaaaaa-1", os: "ios", country: "TR", version: "1.0.0", plan: "pro", last_seen: t - 60, action: "clean", phone: "<b>iPhone</b>", type: "Phone" },
        { id: "bbbbbbbb-2", os: "android", country: null, version: "1.0.0", plan: "free", last_seen: t - 10 * DAY_S, action: null, phone: null },
      ],
    },
    t,
  );
  expect(html).toContain('<div class="v">3</div>'); // live now, both platforms
  expect(html).toContain("&lt;b&gt;iPhone");
  expect(html).not.toContain("<b>iPhone");
  expect(html).toMatch(/dot live"><\/span>Live<\/td><td><a href="\/admin\/user\/aaaaaaaa-1"/);
  expect(html).toMatch(/dot dormant"><\/span>Dormant/);
  expect(html).toContain("Cleaned");
  // All four devices are always listed, and installs that didn't say which they are stay visible.
  expect(html).toMatch(/iPhone[\s\S]*iPad<\/td><td class="num">7<\/td><td class="num">8<\/td><td class="num">9<\/td><td class="num">10<\/td><td class="num">11<\/td>[\s\S]*Android phone[\s\S]*Android tablet[\s\S]*Android, type not reported<\/td><td class="num">12</);
  expect(mobileLive({ counts: [], recent: [], devices: [] }, t)).toContain("No phone or tablet has reported yet");
});

test("mobile card: platforms add up, and no desktop numbers", () => {
  const t = 1_800_000_000;
  const html = mobileCard(
    {
      lifecycle: [{ os: "ios", type: "Phone", total: 7, new_today: 2, new_yesterday: 1, today: 2, month: 4, day_base: 4, day_back: 3, week_base: 2, week_back: 1, month_base: 0, month_back: 0, dormant: 1, gone: 2 },
        { os: "android", type: "Phone", total: 3, new_today: 1, new_yesterday: 0, today: 1, month: 2, day_base: 2, day_back: 1, week_base: 0, week_back: 0, month_base: 0, month_back: 0, dormant: 0, gone: 1 }],
      usage: [{ os: "ios", type: "Phone", active: 4, allowed: 4, scanned: 3, cleaned: 2, saw_pro: 2, bought: 1, pro: 1 }, { os: "android", type: "Phone", active: 2, allowed: 1, scanned: 1, cleaned: 1, saw_pro: 0, bought: 0, pro: 0 }],
      features: [{ os: "ios", kind: "clean", detail: "", n: 5, users: 2, bytes: 2048 }, { os: "ios", kind: "pro", detail: "topbar", n: 2, users: 2, bytes: 0 }, { os: "android", kind: "pro", detail: "clean_limit", n: 9, users: 1, bytes: 0 }],
      active: [], fresh: [], phones: [{ name: "Pixel <9>", n: 2 }], countries: [{ country: "TR", n: 3 }],
      devices: [{ os: "android", type: "Tablet", total: 21, new_today: 22, active: 23, pro: 24, scanned: 25, cleaned: 26, vaulted: 27, focused: 28, bought: 29 }, { os: "ios", type: "Phone", total: 4 }],
    },
    [{ version: "1.1.0", os: "ios", type: "Tablet", n: 5 }, { version: "1.0.0", os: "android", n: 2 }, { version: "0.3.0", os: "macos", n: 800 }],
    t,
  );
  expect(html).toContain("2.0 KB");
  expect(html).toContain("Pixel &lt;9&gt;");
  expect(html).toMatch(/Android tablet<\/td>(<td class="num">2\d<\/td>){9}/);
  expect(html).toContain("iPad");
  expect(html).not.toContain("0.3.0");
  expect(html.indexOf("1.1.0")).toBeLessThan(html.indexOf("1.0.0"));
  // Stickiness: 3 active today of 6 this month, across both platforms.
  expect(html).toContain('<div class="v">50%</div>');
  // The funnel's total adds both platforms; each step is measured against the one before.
  expect(html).toMatch(/Scanned<\/td><td class="num">3<\/td><td class="num">0<\/td><td class="num">1<\/td><td class="num">0<\/td><td class="num">4<\/td><td>80%/);
  // Versions split by device too, and an install that didn't say which it is keeps its own column.
  expect(html).toMatch(/1\.1\.0[\s\S]*?<td class="num"><span class="muted">0<\/span><\/td><td class="num">5<\/td>/);
  expect(html).toContain("Android, type not reported");
  // Most-used source first.
  expect(html.indexOf("Daily clean limit")).toBeLessThan(html.indexOf("Top bar button"));
});

test("only deskMonk's Paddle prices make a license", () => {
  const env = { DB: null as any, PADDLE_PRICE_MONTHLY: "pri_m", PADDLE_PRICE_YEARLY: "pri_y" };
  expect(planOf({ items: [{ price: { id: "pri_y" } }] }, env)).toBe("yearly");
  expect(planOf({ items: [{ price: { id: "pri_m" } }] }, env)).toBe("monthly");
  // Another product sold from the same Paddle account.
  expect(planOf({ items: [{ price: { id: "pri_other" } }] }, env)).toBeNull();
  expect(planOf({}, { DB: null as any })).toBeNull();
});

test("versions sort newest first", () => {
  expect(["0.3.0", "0.10.0", "0.9.1"].sort(compareVersions)).toEqual(["0.10.0", "0.9.1", "0.3.0"]);
});

test("formats", () => {
  expect(humanSize(2048)).toBe("2.0 KB");
  expect(humanSize(5)).toBe("5 B");
  expect(esc("<x>")).toBe("&lt;x&gt;");
});

test("Paddle webhook signatures", async () => {
  const body = '{"event_type":"subscription.created"}';
  const sign = async (ts: number, secret: string) => {
    const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    const mac = new Uint8Array(await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(`${ts}:${body}`)));
    return [...mac].map((b) => b.toString(16).padStart(2, "0")).join("");
  };
  const now = 1_800_000_000;
  const good = `ts=${now};h1=${await sign(now, "whsec")}`;
  expect(await verifySignature(good, body, "whsec", now + 10)).toBe(true);
  expect(await verifySignature(`ts=${now};h1=00;h1=${await sign(now, "whsec")}`, body, "whsec", now)).toBe(true);
  expect(await verifySignature(good, body + " ", "whsec", now)).toBe(false);
  expect(await verifySignature(good, body, "other", now)).toBe(false);
  expect(await verifySignature(good, body, "whsec", now + 1000)).toBe(false);
  expect(await verifySignature(`ts=${now}`, body, "whsec", now)).toBe(false);
});

test("license rules", () => {
  const ends_at = "2026-12-01T00:00:00Z";
  expect(periodEnd({ status: "active", current_billing_period: { ends_at } })).toBe(Date.parse(ends_at) / 1000);
  expect(periodEnd({ status: "past_due", current_billing_period: { ends_at } })).toBe(Date.parse(ends_at) / 1000);
  expect(periodEnd({ status: "canceled", current_billing_period: null })).toBe(0);
  expect(periodEnd({ status: "paused", current_billing_period: { ends_at } })).toBe(0);
  expect(newKey()).toMatch(/^DM(-[A-HJ-NP-Z2-9]{4}){3}$/);
  expect(mayActivate(["a", "b"], "c")).toBe(true);
  expect(mayActivate(["a", "b", "c"], "d")).toBe(false);
  expect(mayActivate(["a", "b", "c"], "b")).toBe(true);
});

test("buyer pages: language, unconfigured checkout, escaping", async () => {
  const req = (url: string, headers: Record<string, string> = {}) => new Request(url, { headers });
  expect(pickLang(req("https://deskmonk.app/buy?lang=es", { Cookie: "lang=tr" }))).toBe("es");
  expect(pickLang(req("https://deskmonk.app/buy", { Cookie: "a=1; lang=tr" }))).toBe("tr");
  expect(pickLang(req("https://deskmonk.app/buy", { "Accept-Language": "sw-KE,tr;q=0.8" }))).toBe("tr");
  expect(pickLang(req("https://deskmonk.app/buy?lang=xx"))).toBe("en");

  const opts = { configured: false, plan: "yearly" as const, install: "", token: "", sandbox: true, prices: { monthly: "", yearly: "" }, country: null };
  const soon = buyPage(req("https://deskmonk.app/buy"), "tr", opts);
  expect(soon.status).toBe(503);
  expect(await soon.text()).toContain("Ödeme yakında açılıyor");

  const live = await buyPage(req("https://deskmonk.app/buy"), "en", { ...opts, configured: true, token: "</script><b>", prices: { monthly: "pri_m", yearly: "pri_y" } }).text();
  expect(live).not.toContain("</script><b>");
  expect(live).toContain('value="yearly" checked');
  expect(js("</script>")).toBe('"\\u003c/script>"');
});

test("Google Tag Manager waits for Allow where it needs consent, and when the country is unknown", async () => {
  const ads = (country: string | null) =>
    adsScript(Object.assign(new Request("https://deskmonk.app/ads.js"), country ? { cf: { country } } : {})).text();
  const us = await ads("US");
  expect(us).toContain("gtm.js?id=GTM-KK2TWW72");
  expect(us).not.toContain("consent");
  for (const c of ["DE", "NO", "GB", "CH", "TR", null]) {
    const js = await ads(c);
    expect(js).toContain('gtag("consent", "default"');
    // The tag is only inside load(), which runs after Allow or a kept "ads=1".
    expect(js.indexOf("gtm.js?id=")).toBeGreaterThan(js.indexOf("function load()"));
    expect(js.indexOf("gtm.js?id=")).toBeLessThan(js.indexOf("function keep("));
    expect(() => new Function(js)).not.toThrow();
  }
  expect(await ads("TR")).toContain('"İzin ver"');
  expect(await ads("DE")).toContain('"Ablehnen"');
});

test("language: chosen, then country, then browser; prices filled in", () => {
  const at = (url: string, country: string | null, headers: Record<string, string> = {}) =>
    Object.assign(new Request(url, { headers }), country ? { cf: { country } } : {});
  expect(pickLang(at("https://deskmonk.app/", "DE", { "Accept-Language": "en-US" }))).toBe("de");
  expect(pickLang(at("https://deskmonk.app/", "BR"))).toBe("pt");
  expect(pickLang(at("https://deskmonk.app/", "HK"))).toBe("zh-TW");
  expect(pickLang(at("https://deskmonk.app/", "DE", { Cookie: "lang=ja" }))).toBe("ja");
  expect(pickLang(at("https://deskmonk.app/?lang=ar", "DE", { Cookie: "lang=ja" }))).toBe("ar");
  expect(pickLang(at("https://deskmonk.app/", "US", { "Accept-Language": "nn-NO,en;q=0.5" }))).toBe("nb");
  expect(pickLang(at("https://deskmonk.app/", "XX", { "Accept-Language": "zh-Hant-TW" }))).toBe("zh-TW");
  expect(pickLang(at("https://deskmonk.app/", null))).toBe("en");


  expect(word("en", "meta.pdesc")).toContain("$2.50 a month or $25 a year");
  expect(money("de", USD.monthly)).toMatch(/2,50\s\$/);
  // Every language has every key, so no page shows English by accident.
  for (const lang of LANGS) expect(word(lang, "hero.title"), lang).not.toBe("");
});

test("world map puts a dot on each known country, none for unknown", () => {
  const svg = worldMap([{ country: "TR", today: 3 }, { country: "?", today: 1 }]);
  expect(svg.match(/class="spot"/g)).toHaveLength(1);
  expect(svg).toContain("Türkiye: 3");
  expect(svg).toContain('class="land" d="M');
});

test("webhook sender check: IPv4 inside Paddle's CIDR blocks only", () => {
  expect(inCidr("34.237.3.244", "34.237.3.244/32")).toBe(true);
  expect(inCidr("34.237.3.245", "34.237.3.244/32")).toBe(false);
  expect(inCidr("10.1.2.3", "10.0.0.0/8")).toBe(true);
  expect(inCidr("11.0.0.1", "10.0.0.0/8")).toBe(false);
  expect(inCidr("", "34.237.3.244/32")).toBe(false);
  expect(inCidr("2001:db8::1", "34.237.3.244/32")).toBe(false);
  expect(inCidr("34.237.3.244", "34.237.3.244/33")).toBe(false);
});

// ---------- mail ----------

/** schema.sql in Node's SQLite, behind the few D1 calls mail.ts uses. */
function memoryDb(): any {
  const { DatabaseSync } = require("node:sqlite");
  const db = new DatabaseSync(":memory:");
  db.exec(require("node:fs").readFileSync(`${__dirname}/../schema.sql`, "utf8"));
  const prepare = (sql: string) => {
    const run = (args: unknown[]) => ({
      first: async () => db.prepare(sql).get(...args) ?? null,
      now: () => ({ results: db.prepare(sql).all(...args) }),
      all: async () => ({ results: db.prepare(sql).all(...args) }),
      run: async () => ({ meta: { changes: Number(db.prepare(sql).run(...args).changes) } }),
      raw: async () => db.prepare(sql).all(...args).map((r: object) => Object.values(r)),
    });
    return { bind: (...args: unknown[]) => run(args), ...run([]) };
  };
  // Like D1: a batch is one transaction, all or nothing (run without a pause, so batches never interleave).
  const batch = async (stmts: any[]) => {
    db.exec("BEGIN");
    try {
      const out = stmts.map((st) => st.now());
      db.exec("COMMIT");
      return out;
    } catch (e) {
      db.exec("ROLLBACK");
      throw e;
    }
  };
  return { prepare, exec: (sql: string) => db.exec(sql), batch };
}

test("events: a sender over the limit is refused before anything is written", async () => {
  const env = { DB: memoryDb(), EVENTS_LIMIT: { limit: async ({ key }: { key: string }) => ({ success: key !== "6.6.6.6" }) } } as any;
  const body = `{"install_id":"abc-123","version":"0.5.0","os":"linux","client":"tui","kind":"scan","files":1}`;
  const post = async (ip: string) =>
    (await worker.fetch(new Request("https://deskmonk.app/api/events", { method: "POST", body, headers: { "CF-Connecting-IP": ip } }), env, { waitUntil() {} } as any)).status;
  expect(await post("6.6.6.6")).toBe(429);
  expect(await post("1.2.3.4")).toBe(204);
  expect((await env.DB.prepare("SELECT COUNT(*) AS n FROM events").first()).n).toBe(1);
});

test("the device limit holds when two new computers ask at once", async () => {
  const env = { DB: memoryDb() } as any;
  env.DB.exec(`INSERT INTO subscriptions(id, customer_id, status, period_end, license_key, install_id, event_at, plan)
               VALUES ('s1', 'c1', 'active', 2000000000, 'DM-ABCD-EFGH-JKLM', NULL, '', 'monthly')`);
  env.DB.exec(`INSERT INTO activations VALUES ('DM-ABCD-EFGH-JKLM', 'pc1', 0), ('DM-ABCD-EFGH-JKLM', 'pc2', 0)`);
  const ask = async (install: string) =>
    (await handleLicense(new Request("https://deskmonk.app/api/license/validate", { method: "POST", body: JSON.stringify({ key: "DM-ABCD-EFGH-JKLM", install_id: install }) }), env, "/api/license/validate"))!.status;
  expect((await Promise.all([ask("pc3"), ask("pc4")])).sort()).toEqual([200, 403]);
  expect((await env.DB.prepare("SELECT COUNT(*) AS n FROM activations").first()).n).toBe(3);
  expect(await ask("pc1")).toBe(200); // a computer already on the key keeps working
});

test("Paddle webhook: the newest state wins, the key is made once, the key mail is retried until it goes out", async () => {
  const secret = "whsec_test";
  let mailUp = false;
  const mails: string[] = [];
  const real = globalThis.fetch;
  globalThis.fetch = (async (url: string, init: RequestInit = {}) => {
    if (url.endsWith("/ips")) return Response.json({ data: { ipv4_cidrs: ["34.232.58.13/32"] } });
    if (url.endsWith("/customers/ctm_1")) return Response.json({ data: { email: "buyer@example.com" } });
    if (url.startsWith("https://api.resend.com/")) {
      mails.push(JSON.parse(String(init.body)).text);
      return new Response("", { status: mailUp ? 200 : 500 });
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  const env = {
    DB: memoryDb(), PADDLE_ENV: "production", PADDLE_API_KEY: "k", PADDLE_WEBHOOK_SECRET: secret, PADDLE_PRICE_MONTHLY: "pri_m",
    RESEND_API_KEY: "r", MAIL_FROM: "deskMonk <support@deskmonk.app>",
  } as any;
  const send = async (status: string, occurred: string) => {
    const body = JSON.stringify({
      event_type: `subscription.${status}`, occurred_at: occurred,
      data: { id: "sub_1", customer_id: "ctm_1", status, items: [{ price: { id: "pri_m" } }], created_at: "2026-11-01T00:00:00Z",
        current_billing_period: { ends_at: "2026-12-01T00:00:00Z" }, custom_data: { install_id: "mac-1" } },
    });
    const ts = Math.floor(Date.now() / 1000);
    const k = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    const h1 = [...new Uint8Array(await crypto.subtle.sign("HMAC", k, new TextEncoder().encode(`${ts}:${body}`)))].map((b) => b.toString(16).padStart(2, "0")).join("");
    const headers = { "Paddle-Signature": `ts=${ts};h1=${h1}`, "CF-Connecting-IP": "34.232.58.13" };
    return (await handleLicense(new Request("https://deskmonk.app/api/paddle", { method: "POST", body, headers }), env, "/api/paddle"))!.status;
  };
  const row = () => env.DB.prepare("SELECT status, period_end, license_key, email FROM subscriptions WHERE id = 'sub_1'").first();
  try {
    // Resend is down: Paddle is asked to deliver again, and the email isn't kept, so that delivery mails the key.
    expect(await send("active", "2026-11-01T00:00:01.000000Z")).toBe(503);
    const first = await row();
    expect(first).toMatchObject({ status: "active", period_end: Date.parse("2026-12-01T00:00:00Z") / 1000, email: null });
    mailUp = true;
    expect(await send("active", "2026-11-01T00:00:01.000000Z")).toBe(200);
    expect(await row()).toMatchObject({ license_key: first.license_key, email: "buyer@example.com" });
    expect(mails).toHaveLength(2);
    expect(mails[1]).toContain(first.license_key);
    // Canceled, then an older event arriving late: the newer state stays, the key never changes, no second mail.
    expect(await send("canceled", "2026-11-05T00:00:00.000000Z")).toBe(200);
    expect(await send("active", "2026-11-02T00:00:00.000000Z")).toBe(200);
    expect(await row()).toMatchObject({ status: "canceled", period_end: 0, license_key: first.license_key });
    expect(mails).toHaveLength(2);
    // The computer it was bought on holds a place on the key.
    expect((await env.DB.prepare("SELECT install_id FROM activations WHERE license_key = ?1").bind(first.license_key).all()).results).toEqual([{ install_id: "mac-1" }]);
  } finally {
    globalThis.fetch = real;
  }
});

test("the key mail carries the key and how to use it", () => {
  const m = keyMail("DM-ABCD-EFGH-JKLM", "yearly");
  expect(m.text).toContain("DM-ABCD-EFGH-JKLM");
  expect(m.text).toContain("Have a license key?");
  expect(m.text).toContain("https://deskmonk.app/account");
});

test("contact form: checks input, keeps the message, limits how many", async () => {
  const env = { DB: memoryDb(), OWNER_EMAIL: "owner@example.com" }; // no RESEND_API_KEY: nothing is sent
  const post = (body: unknown) =>
    handleMail(new Request("https://deskmonk.app/api/contact", { method: "POST", body: JSON.stringify(body) }), env, "/api/contact");
  expect((await handleMail(new Request("https://deskmonk.app/x"), env, "/x"))).toBeNull();
  expect((await post({ message: "", install_id: "a" }))!.status).toBe(400);
  expect((await post({ message: "hi" }))!.status).toBe(400);
  expect((await post({ message: "hi", install_id: "a", email: "not an email" }))!.status).toBe(400);
  for (let i = 0; i < 3; i++) expect((await post({ message: `hi ${i}`, install_id: "a", email: "me@example.com", version: "0.5.0", os: "macos" }))!.status).toBe(200);
  expect((await post({ message: "4th", install_id: "a" }))!.status).toBe(429);
  expect((await post({ message: "other user", install_id: "b" }))!.status).toBe(200);
  const rows = (await env.DB.prepare("SELECT install_id, email, message FROM messages ORDER BY id").all()).results;
  expect(rows.map((r: any) => r.message)).toEqual(["hi 0", "hi 1", "hi 2", "other user"]);
  expect(rows[0].email).toBe("me@example.com");
});

test("weekly numbers leave out the operator's own installs", async () => {
  const db = memoryDb();
  const now = 2_000_000_000, day = 86400;
  const ev = (id: string, ts: number, kind = "open") =>
    db.exec(`INSERT INTO events(ts, install_id, version, os, client, kind, files, bytes, duplicate_bytes, junk_bytes, old_download_bytes, large_bytes)
             VALUES (${ts}, '${id}', '0.5.0', '${id === "win" ? "windows" : "macos"}', 'gui', '${kind}', 0, 0, 0, 0, 0, 0)`);
  ev("old", now - 30 * day); // installed long ago, still used
  ev("old", now - day);
  ev("new", now - 2 * day);
  ev("new", now - 2 * day, "scan");
  ev("win", now - 3 * day);
  ev("gone", now - 20 * day); // not used this week
  ev("mine", now - day);
  db.exec(`INSERT INTO ignored_installs VALUES ('mine', 0)`);
  db.exec(`INSERT INTO subscriptions(id, customer_id, status, period_end, license_key, event_at, plan, created_at) VALUES
    ('s1', 'c1', 'active', ${now + 20 * day}, 'K1', '', 'monthly', ${now - day}),
    ('s2', 'c2', 'active', ${now + 300 * day}, 'K2', '', 'yearly', ${now - 40 * day}),
    ('s3', 'c3', 'canceled', ${now - 2 * day}, 'K3', '', 'monthly', ${now - 60 * day}),
    ('s4', 'manual', 'active', ${now + 9 * day}, 'K4', '', 'yearly', ${now - day})`);
  const n = await weekNumbers(db, now);
  expect(n).toMatchObject({ newInstalls: 2, activeInstalls: 3, opens: 3, newSubs: 1, monthly: 1, yearly: 1, canceled: 1, messages: 0 });
  expect(n.os).toEqual([{ os: "macos", n: 2 }, { os: "windows", n: 1 }]);
  expect(weeklyText(n)).toContain("New: 2");
});

test("Pro now counts only paying customers, not your own computers or manual grants", async () => {
  (crypto.subtle as any).timingSafeEqual ??= (a: Uint8Array, b: Uint8Array) => a.every((x, i) => x === b[i]); // Workers-only API
  const env = { DB: memoryDb(), ADMIN_TOKEN: "test" } as any;
  const far = 2_000_000_000;
  env.DB.exec(`INSERT INTO ignored_installs VALUES ('my-mac', 0)`);
  env.DB.exec(`INSERT INTO subscriptions(id, customer_id, email, status, period_end, license_key, event_at, plan) VALUES
    ('real', 'c1', 'buyer@x.com', 'active', ${far}, 'K1', '', 'monthly'),
    ('grant', 'manual', 'me@x.com', 'active', ${far}, 'K2', '', 'yearly'),
    ('test-buy', 'c2', 'me@x.com', 'active', ${far}, 'K3', '', 'monthly')`);
  env.DB.exec(`INSERT INTO activations VALUES ('K2', 'my-mac', 0), ('K3', 'unseen-copy', 0)`);
  const res = await handleAdmin(new Request("https://deskmonk.app/admin", { headers: { Authorization: `Basic ${btoa("admin:test")}` } }), env, "/admin");
  const page = await res!.text();
  expect(page).toMatch(/Pro now<small>[^<]*<\/small><\/p><\/div>\s*<div class="v">1<\/div>/);
});

test("the Today row counts website visits", async () => {
  (crypto.subtle as any).timingSafeEqual ??= (a: Uint8Array, b: Uint8Array) => a.every((x, i) => x === b[i]); // Workers-only API
  const env = { DB: memoryDb(), ADMIN_TOKEN: "test" } as any;
  const now = Math.floor(Date.now() / 1000);
  env.DB.exec(`INSERT INTO visits(ts, kind, source) VALUES (${now}, 'visit', 'google'), (${now}, 'visit', 'direct'),
    (${now}, 'download', 'google'), (${now - 100 * 86400}, 'visit', 'direct')`);
  const res = await handleAdmin(new Request("https://deskmonk.app/admin", { headers: { Authorization: `Basic ${btoa("admin:test")}` } }), env, "/admin");
  const page = await res!.text();
  expect(page).toMatch(/Website visits<small>[^<]*<\/small><\/p><\/div>\s*<div class="v">2<\/div>/);
  expect(page).toContain("1 downloads today · 2 visits in 7 days · 2 in 30 · 3 ever");
});

test("removing a computer frees its place, also on the computer it was bought on", async () => {
  const env = { DB: memoryDb() };
  env.DB.exec(`INSERT INTO subscriptions(id, customer_id, status, period_end, license_key, install_id, event_at, plan)
               VALUES ('s1', 'c1', 'active', 2000000000, 'DM-ABCD-EFGH-JKLM', 'buyer', '', 'monthly')`);
  env.DB.exec(`INSERT INTO activations VALUES ('DM-ABCD-EFGH-JKLM', 'buyer', 0), ('DM-ABCD-EFGH-JKLM', 'laptop', 0)`);
  const post = (path: string, body: unknown) =>
    handleLicense(new Request(`https://deskmonk.app${path}`, { method: "POST", body: JSON.stringify(body) }), env as any, path);
  expect((await post("/api/license/deactivate", { key: "dm-abcd-efgh-jklm", install_id: "buyer" }))!.status).toBe(200);
  const left = (await env.DB.prepare("SELECT install_id FROM activations").all()).results.map((r: any) => r.install_id);
  expect(left).toEqual(["laptop"]);
  // The buying computer's next start (no key, only its id) must not take the place back.
  expect(await (await post("/api/license/validate", { key: "", install_id: "buyer" }))!.json()).toEqual({ key: "", pro_until: 0 });
  expect((await post("/api/license/deactivate", { key: "", install_id: "buyer" }))!.status).toBe(404);
});

test("pelamx day pass: signed callback issues one day key, old apps read it as free", async () => {
  const env = { DB: memoryDb(), PARTNER_DM_SECRET: "s3cret" } as any;
  const order = "0123456789abcdef0123456789abcdef";
  const body = JSON.stringify({ order, user: "a@b.co", app_id: "deskmonk", plan: "day_pass", charge_ref: "daypass:deskmonk:a@b.co" });
  const sig = async (b: string) => {
    const k = await crypto.subtle.importKey("raw", new TextEncoder().encode("s3cret"), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    return [...new Uint8Array(await crypto.subtle.sign("HMAC", k, new TextEncoder().encode(b)))].map((x) => x.toString(16).padStart(2, "0")).join("");
  };
  const call = async (b: string, s: string) =>
    handleLicense(new Request("https://deskmonk.app/api/plx-balance/callback", { method: "POST", body: b, headers: { "x-plx-signature": s } }), env, "/api/plx-balance/callback");
  expect(await plxSignatureOk(body, await sig(body), "s3cret")).toBe(true);
  expect((await call(body, "00" + (await sig(body)).slice(2)))!.status).toBe(401);
  expect((await call(body.replace("day_pass", "gold"), await sig(body.replace("day_pass", "gold"))))!.status).toBe(400);
  const first: any = await (await call(body, await sig(body)))!.json();
  expect(first.licence_key).toMatch(/^DM(-[A-HJ-NP-Z2-9]{4}){3}$/);
  expect(first.expires_at - Math.floor(Date.now() / 1000)).toBeGreaterThan(86000);
  // A retry of the same order returns the same key, never a second one.
  expect(((await (await call(body, await sig(body)))!.json()) as any).licence_key).toBe(first.licence_key);
  const v: any = await (await handleLicense(new Request("https://deskmonk.app/api/license/validate", { method: "POST", body: JSON.stringify({ key: first.licence_key, install_id: "pc1" }) }), env, "/api/license/validate"))!.json();
  expect(v).toEqual({ key: first.licence_key, pro_until: 0, day_until: first.expires_at });
  // The claim link goes to pelamx with a fresh order.
  const r = (await handleLicense(new Request("https://deskmonk.app/day-pass"), env, "/day-pass"))!;
  expect(r.headers.get("location")).toMatch(/^https:\/\/pelamx\.com\/claim\?app=deskmonk&order=[0-9a-f]{32}&return=/);
});

test("pelamx Pro paid with PLX: one key per account, renewals extend it, retries do not", async () => {
  const env = { DB: memoryDb(), PARTNER_DM_SECRET: "s3cret" } as any;
  const sig = async (b: string) => {
    const k = await crypto.subtle.importKey("raw", new TextEncoder().encode("s3cret"), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    return [...new Uint8Array(await crypto.subtle.sign("HMAC", k, new TextEncoder().encode(b)))].map((x) => x.toString(16).padStart(2, "0")).join("");
  };
  const pay = async (order: string, plan: string, user = "A@b.co") => {
    const b = JSON.stringify({ order, user, app_id: "deskmonk", plan, charge_ref: `partner:bundle:${order}` });
    const r = await handleLicense(new Request("https://deskmonk.app/api/plx-balance/callback", { method: "POST", body: b, headers: { "x-plx-signature": await sig(b) } }), env, "/api/plx-balance/callback");
    return (await r!.json()) as any;
  };
  const now = Math.floor(Date.now() / 1000);
  const o1 = "1".repeat(32), o2 = "2".repeat(32);
  const first = await pay(o1, "pro_monthly");
  expect(first.licence_key).toMatch(/^DM(-[A-HJ-NP-Z2-9]{4}){3}$/);
  expect(first.expires_at - now).toBeGreaterThanOrEqual(30 * 86400 - 5);
  // Retrying the same order neither extends nor issues a second key.
  const again = await pay(o1, "pro_monthly");
  expect([again.licence_key, again.expires_at]).toEqual([first.licence_key, first.expires_at]);
  // Paying again (yearly, same account in another case) extends the same key from its end.
  const renew = await pay(o2, "pro_yearly", "a@B.co");
  expect(renew.licence_key).toBe(first.licence_key);
  expect(renew.expires_at).toBe(first.expires_at + 365 * 86400);
  // The app reads it as Pro, not as a day pass.
  const v: any = await (await handleLicense(new Request("https://deskmonk.app/api/license/validate", { method: "POST", body: JSON.stringify({ key: first.licence_key, install_id: "pc1" }) }), env, "/api/license/validate"))!.json();
  expect(v).toEqual({ key: first.licence_key, pro_until: renew.expires_at });
  // Another account gets its own key.
  expect((await pay("3".repeat(32), "pro_monthly", "c@d.co")).licence_key).not.toBe(first.licence_key);
});

test("Pelamx All Access from hub.pelamx.com: one key per Hub customer, its end set exactly as the Hub says", async () => {
  const env = { DB: memoryDb(), HUB_SECRET: "hub-s3cret" } as any;
  const now = Math.floor(Date.now() / 1000);
  const sign = async (b: string, t = now, secret = "hub-s3cret") => {
    const k = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    const mac = [...new Uint8Array(await crypto.subtle.sign("HMAC", k, new TextEncoder().encode(`${t}.${b}`)))].map((x) => x.toString(16).padStart(2, "0")).join("");
    return `t=${t},v1=${mac}`;
  };
  const user = "a0ef0389-1111-4222-8333-944445555666";
  const body = (until: number, u = user) => JSON.stringify({ hub_user: u, email: "Ali@Example.com", product: "deskmonk", entitlements: ["pro"], until, ref: "sub-1" });
  const call = async (b: string, sig: string) =>
    handleLicense(new Request("https://deskmonk.app/api/hub/entitlement", { method: "POST", body: b, headers: { "x-hub-signature": sig } }), env, "/api/hub/entitlement");
  const validate = async (key: string) =>
    (await (await handleLicense(new Request("https://deskmonk.app/api/license/validate", { method: "POST", body: JSON.stringify({ key, install_id: "pc1" }) }), env, "/api/license/validate"))!.json()) as any;

  const b1 = body(now + 32 * 86400);
  expect(await hubSignatureOk(await sign(b1), b1, "hub-s3cret", now)).toBe(true);
  expect((await call(b1, await sign(b1, now, "wrong")))!.status).toBe(401);
  expect((await call(b1, await sign(b1, now - 301)))!.status).toBe(401); // a replay
  expect((await call(b1, ""))!.status).toBe(401);
  const noPro = JSON.stringify({ hub_user: user, entitlements: ["day"], until: now });
  expect((await call(noPro, await sign(noPro)))!.status).toBe(400);
  expect((await handleLicense(new Request("https://deskmonk.app/api/hub/entitlement", { method: "POST", body: b1, headers: { "x-hub-signature": await sign(b1) } }), { DB: env.DB } as any, "/api/hub/entitlement"))!.status).toBe(401); // no secret set

  const first: any = await (await call(b1, await sign(b1)))!.json();
  expect(first.licence_key).toMatch(/^DM(-[A-HJ-NP-Z2-9]{4}){3}$/);
  expect(first.expires_at).toBe(now + 32 * 86400);
  expect(await validate(first.licence_key)).toEqual({ key: first.licence_key, pro_until: now + 32 * 86400 });
  // A repeat changes nothing; a renewal moves the end of the same key.
  expect(await (await call(b1, await sign(b1)))!.json()).toEqual(first);
  const b2 = body(now + 400 * 86400);
  expect(await (await call(b2, await sign(b2)))!.json()).toEqual({ licence_key: first.licence_key, expires_at: now + 400 * 86400 });
  // A refund ends it now: the app goes back to free.
  const b3 = body(now);
  await call(b3, await sign(b3));
  expect((await validate(first.licence_key)).pro_until).toBe(now);
  // Another Hub customer gets their own key.
  const b4 = body(now + 86400, "b0ef0389-1111-4222-8333-944445555666");
  expect(((await (await call(b4, await sign(b4)))!.json()) as any).licence_key).not.toBe(first.licence_key);
});

test("the Hub can list what was bought here with a verified address, never the keys and never its own sales", async () => {
  const env = { DB: memoryDb(), HUB_SECRET: "hub-s3cret" } as any;
  const now = Math.floor(Date.now() / 1000);
  const sign = async (b: string, secret = "hub-s3cret") => {
    const k = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    return `t=${now},v1=${[...new Uint8Array(await crypto.subtle.sign("HMAC", k, new TextEncoder().encode(`${now}.${b}`)))].map((x) => x.toString(16).padStart(2, "0")).join("")}`;
  };
  const add = (id: string, customer: string, plan: string, status: string, end: number, email: string) =>
    env.DB.prepare(`INSERT INTO subscriptions(id, customer_id, status, period_end, license_key, event_at, plan, created_at, email) VALUES (?1, ?2, ?3, ?4, ?5, '', ?6, ?7, ?8)`)
      .bind(id, customer, status, end, newKey(), plan, now, email).run();
  await add("sub_1", "ctm_1", "monthly", "active", now + 86400, "Ali@Example.com");
  await add("plx_1", "plx", "yearly", "canceled", now - 86400, "ali@example.com");
  await add("hub_x", "hub", "hub", "active", now + 86400, "ali@example.com");
  await add("sub_2", "ctm_2", "monthly", "active", now + 86400, "someone@else.com");
  const list = async (b: string, sig?: string) =>
    handleLicense(new Request("https://deskmonk.app/api/hub/licences", { method: "POST", body: b, headers: { "x-hub-signature": sig ?? (await sign(b)) } }), env, "/api/hub/licences");
  const b = JSON.stringify({ email: "ALI@example.com" });
  expect((await list(b, await sign(b, "wrong")))!.status).toBe(401);
  const got: any = await (await list(b))!.json();
  expect(got.licences.map((l: any) => [l.id, l.paid_with, l.cycle, l.status]).sort()).toEqual([
    ["plx_1", "usdc", "yearly", "cancelled"],
    ["sub_1", "paddle", "monthly", "active"],
  ]);
  expect(JSON.stringify(got)).not.toMatch(/DM-/);
});

test("refund: the last completed payment in full, then cancel at once", async () => {
  const calls: { method: string; url: string; body: any }[] = [];
  const real = globalThis.fetch;
  globalThis.fetch = (async (url: string, init: RequestInit = {}) => {
    calls.push({ method: init.method ?? "GET", url, body: init.body ? JSON.parse(String(init.body)) : undefined });
    if (url.includes("/transactions?")) {
      return Response.json({ data: [{ id: "txn_2", currency_code: "USD", details: { totals: { grand_total: "250" } } }] });
    }
    if (url.endsWith("/adjustments")) return Response.json({ data: { status: "pending_approval" } }, { status: 201 });
    return Response.json({ data: {} });
  }) as typeof fetch;
  try {
    const env = { DB: memoryDb(), PADDLE_ENV: "production", PADDLE_API_KEY: "test" } as any;
    const r = await refundLast(env, "sub_1", "asked by email");
    expect(r).toEqual({ ok: "Refund of txn_2 (2.50 USD) sent to Paddle (status: pending_approval). Subscription canceled; no more charges." });
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      "GET https://api.paddle.com/transactions?subscription_id=sub_1&status=completed&order_by=billed_at[DESC]&per_page=1",
      "POST https://api.paddle.com/adjustments",
      "POST https://api.paddle.com/subscriptions/sub_1/cancel",
    ]);
    expect(calls[1].body).toEqual({ action: "refund", type: "full", transaction_id: "txn_2", reason: "asked by email" });
    expect(calls[2].body).toEqual({ effective_from: "immediately" });
    expect(await refundLast({ ...env, PADDLE_API_KEY: undefined }, "sub_1", "x")).toEqual({ error: "PADDLE_API_KEY is not set." });
  } finally {
    globalThis.fetch = real;
  }
});

test("buy and account pages answer HEAD like GET, for uptime monitors", async () => {
  const env = { DB: {}, PADDLE_CLIENT_TOKEN: "t", PADDLE_PRICE_MONTHLY: "m", PADDLE_PRICE_YEARLY: "y" } as any;
  for (const path of ["/buy", "/account"]) {
    const res = await handleLicense(new Request(`https://deskmonk.app${path}`, { method: "HEAD" }), env, path);
    expect(res?.status).toBe(200);
  }
});

test("the key mail points at the field in the app, not at the checkout", () => {
  const { text } = keyMail("DM-AAAA-BBBB-CCCC", "monthly");
  expect(text).toContain("DM-AAAA-BBBB-CCCC");
  expect(text).toContain("Have a license key?");
  expect(text).not.toContain("Get Pro");
});

test("each platform's download comes from its own release file", () => {
  expect(platformOf("/downloads/deskMonk-0.5.3-macos.dmg")).toBe("macos");
  expect(platformOf("/downloads/deskmonk-windows-x86_64.zip")).toBe("windows-x86_64");
  expect(platformOf("/downloads/deskMonk-0.5.4-linux-x86_64.AppImage")).toBe("linux-x86_64");
  expect(platformOf("/downloads/update/deskmonk-0.5.3-linux-aarch64.tar.gz")).toBeNull();
  const mac = { version: "0.5.7", download: "/downloads/deskMonk-0.5.7-macos.dmg", size: 17628988 };
  expect(downloadLabel(mac, "macos")).toBe("v0.5.7 · DMG · 17 MB");
  expect(downloadLabel({ version: "0.5.6", download: "/downloads/x.AppImage", size: 11258360 }, "linux-x86_64")).toBe("v0.5.6 · AppImage · x86_64 · 11 MB");
  // withDownloads uses HTMLRewriter, which only the Workers runtime has: checked on the live page after a deploy.
});

test("where a visitor came from", () => {
  const home = new URL("https://deskmonk.app/");
  expect(sourceOf(home, null)).toBe("direct");
  expect(sourceOf(home, "https://deskmonk.app/pricing")).toBe("direct");
  expect(sourceOf(home, "https://www.google.com.tr/")).toBe("google");
  expect(sourceOf(home, "https://www.reddit.com/r/macapps/")).toBe("reddit.com");
  expect(sourceOf(home, "not a url")).toBe("direct");
  expect(sourceOf(new URL("https://deskmonk.app/?gclid=abc"), "https://www.google.com/")).toBe("google ads");
  expect(sourceOf(new URL("https://deskmonk.app/?utm_source=Newsletter<b>"), null)).toBe("newsletterb");
  expect(sourceOf(new URL("https://deskmonk.app/download/macos?from=reddit.com"), "https://deskmonk.app/")).toBe("reddit.com");
  expect(sourceOf(new URL(`https://deskmonk.app/?utm_source=${"x".repeat(100)}`), null)).toHaveLength(60);
});

test("one computer counts once: copies that send its machine id share it, with their earlier history and mine mark", async () => {
  const db = memoryDb();
  const m = "0123456789abcdef0123456789abcdef";
  const ev = (install_id: string, machine?: string, specs?: unknown[]) =>
    insert(db, parseEvent(JSON.stringify({ install_id, machine, version: "0.5.10", os: "macos", client: "gui", kind: "open", specs })), "TR");
  await ev("old-copy"); // before the update: no machine id
  db.exec(`INSERT INTO ignored_installs VALUES ('old-copy', 0)`);
  await ev("old-copy", undefined, [{ kind: "Bilgisayar", brand: "Apple", name: "MacBook Pro", detail: "" }]);
  await ev("old-copy", m); // updated
  await ev("second-copy", m); // terminal version, another user, a reinstall
  const ids = (await db.prepare("SELECT DISTINCT install_id AS id FROM events").all()).results.map((r: any) => r.id);
  expect(ids).toEqual([m]);
  expect((await db.prepare("SELECT install_id FROM ignored_installs WHERE install_id = ?1").bind(m).first())?.install_id).toBe(m);
  expect((await db.prepare("SELECT install_id FROM hardware").all()).results.map((r: any) => r.install_id)).toEqual([m]);
  await ev("phone"); // apps that send no machine id keep their own
  expect((await db.prepare("SELECT COUNT(DISTINCT install_id) AS n FROM events").first()).n).toBe(2);
  expect(() => parseEvent(`{"install_id":"a","machine":"NOT-HEX","version":"1","os":"macos","client":"gui","kind":"open"}`)).toThrow("invalid machine");
});

test("plx: base58, the Solana Pay link, and what a transaction paid", () => {
  expect(base58(new Uint8Array(32))).toBe("11111111111111111111111111111111");
  expect(base58(new Uint8Array([0, 0, 1]))).toBe("112");
  expect(payUrl("W1", 2_500_000, "R1", "monthly")).toBe(`solana:W1?amount=2.5&spl-token=${USDC_MINT}&reference=R1&label=deskMonk&message=deskMonk%20Pro%20monthly`);
  const bal = (i: number, owner: string, amount: string, mint = USDC_MINT) => ({ accountIndex: i, mint, owner, uiTokenAmount: { amount } });
  const tx = (err: unknown, pre: unknown[], post: unknown[]) => ({ meta: { err, preTokenBalances: pre, postTokenBalances: post } });
  expect(received(tx(null, [bal(1, "W", "1000000"), bal(2, "payer", "9000000")], [bal(1, "W", "3500000"), bal(2, "payer", "6500000")]), "W")).toBe(2_500_000n);
  expect(received(tx(null, [], [bal(1, "W", "2500000")]), "W")).toBe(2_500_000n); // the wallet's USDC account was made by this payment
  expect(received(tx(null, [], [bal(1, "W", "2500000", "FakeMint")]), "W")).toBe(0n);
  expect(received(tx({ InstructionError: [0, "x"] }, [], [bal(1, "W", "2500000")]), "W")).toBe(0n);
  expect(received(null, "W")).toBe(0n);
});

test("plx: an invoice turns Pro once paid on the chain, a second payment extends the same key, a transaction pays once", async () => {
  const wallet = "So11111111111111111111111111111111111111112";
  const env = { DB: memoryDb(), PLX_WALLET: wallet, PLX_RPC: "https://rpc.test" } as any;
  const payments: Record<string, { sig: string; units: string }> = {}; // reference → its transaction
  const real = globalThis.fetch;
  globalThis.fetch = (async (_url: string, init: RequestInit) => {
    const { method, params } = JSON.parse(String(init.body));
    if (method === "getSignaturesForAddress") {
      const p = payments[params[0]];
      return Response.json({ result: p ? [{ signature: p.sig, err: null }] : [] });
    }
    expect(params[1].maxSupportedTransactionVersion).toBe(1); // mainnet has version 1 transactions
    const p = Object.values(payments).find((x) => x.sig === params[0])!;
    return Response.json({ result: { meta: { err: null, preTokenBalances: [], postTokenBalances: [{ accountIndex: 1, mint: USDC_MINT, owner: wallet, uiTokenAmount: { amount: p.units } }] } } });
  }) as typeof fetch;
  const invoice = async (fields: Record<string, string>) => {
    const res = await handleLicense(new Request("https://deskmonk.app/plx", { method: "POST", body: new URLSearchParams(fields) }), env, "/plx");
    expect(res!.status).toBe(303);
    const ref = new URL(res!.headers.get("Location")!).searchParams.get("ref")!;
    const inv = await env.DB.prepare("SELECT * FROM plx_invoices WHERE ref = ?1").bind(ref).first();
    return { ref, reference: inv.reference as string };
  };
  const order = async (ref: string) => (await handleLicense(new Request(`https://deskmonk.app/api/order/${ref}`), env, `/api/order/${ref}`))!.json() as Promise<any>;
  try {
    expect((await handleLicense(new Request("https://deskmonk.app/plx", { method: "POST", body: new URLSearchParams({ install: "bad id!" }) }), env, "/plx"))!.status).toBe(400);
    const a = await invoice({ cycle: "monthly", install: "mac-1" });
    expect(await order(a.ref)).toEqual({ status: "pending" });
    payments[a.reference] = { sig: "sigA", units: "2499999" }; // one unit short
    env.DB.exec(`UPDATE plx_invoices SET checked_at = 0`);
    expect(await order(a.ref)).toEqual({ status: "pending" });
    payments[a.reference] = { sig: "sigA", units: "2500000" };
    env.DB.exec(`UPDATE plx_invoices SET checked_at = 0`);
    const paid = await order(a.ref);
    expect(paid).toMatchObject({ status: "paid", plan: "monthly" });
    const sub = await env.DB.prepare("SELECT * FROM subscriptions WHERE license_key = ?1").bind(paid.key).first();
    expect(sub).toMatchObject({ customer_id: "plx", install_id: "mac-1", txn: "sigA", status: "active" });
    const firstEnd = sub.period_end as number;
    expect(await order(a.ref)).toEqual(paid); // asking again neither extends nor makes a second key
    expect((await env.DB.prepare("SELECT period_end FROM subscriptions WHERE license_key = ?1").bind(paid.key).first()).period_end).toBe(firstEnd);
    expect(firstEnd - Date.now() / 1000).toBeGreaterThan(29 * 86400);
    // The app on that computer: Pro, by its install id alone.
    const v = await handleLicense(new Request("https://deskmonk.app/api/license/validate", { method: "POST", body: JSON.stringify({ key: "", install_id: "mac-1" }) }), env, "/api/license/validate");
    expect(await v!.json()).toEqual({ key: paid.key, pro_until: firstEnd });

    // Renewing from /account with the key: a year on top of the month, same key.
    const b = await invoice({ cycle: "yearly", key: paid.key });
    payments[b.reference] = { sig: "sigB", units: "25000000" };
    expect(await order(b.ref)).toMatchObject({ status: "paid", key: paid.key, plan: "yearly" });
    const renewed = await env.DB.prepare("SELECT period_end, plan FROM subscriptions WHERE license_key = ?1").bind(paid.key).first();
    expect(renewed).toEqual({ period_end: firstEnd + 365 * 86400, plan: "yearly" });

    // One transaction carrying a second invoice's reference too pays only the first.
    const c = await invoice({ cycle: "monthly" });
    payments[c.reference] = { sig: "sigB", units: "25000000" };
    expect(await order(c.ref)).toEqual({ status: "pending" });
    expect((await env.DB.prepare("SELECT COUNT(*) AS n FROM subscriptions").first()).n).toBe(1);

    // A write failing halfway leaves the invoice unpaid (no payment without a key), and the next check pays it.
    const d = await invoice({ cycle: "monthly", install: "pc-9" });
    payments[d.reference] = { sig: "sigD", units: "2500000" };
    env.DB.exec("ALTER TABLE activations RENAME TO activations_off");
    expect(await order(d.ref)).toEqual({ status: "pending" });
    expect(await env.DB.prepare("SELECT signature, license_key FROM plx_invoices WHERE ref = ?1").bind(d.ref).first()).toEqual({ signature: null, license_key: null });
    expect((await env.DB.prepare("SELECT COUNT(*) AS n FROM subscriptions").first()).n).toBe(1);
    env.DB.exec("ALTER TABLE activations_off RENAME TO activations");
    env.DB.exec(`UPDATE plx_invoices SET checked_at = 0`);
    expect(await order(d.ref)).toMatchObject({ status: "paid", plan: "monthly" });
    expect((await env.DB.prepare("SELECT COUNT(*) AS n FROM activations WHERE install_id = 'pc-9'").first()).n).toBe(1);

    // The pages: the plx button on /buy (only with a wallet set), the QR page, Renew on /account instead of Paddle's portal.
    Object.assign(env, { PADDLE_CLIENT_TOKEN: "t", PADDLE_PRICE_MONTHLY: "m", PADDLE_PRICE_YEARLY: "y" });
    const get = async (path: string) => (await handleLicense(new Request(`https://deskmonk.app${path}`), env, path.split("?")[0]))!;
    expect(await (await get("/buy?install=mac-1")).text()).toContain('id="plx"');
    expect(await (await get(`/plx?ref=${c.ref}`)).text()).toContain(`reference=${c.reference}`);
    expect((await get(`/plx?ref=${a.ref}`)).headers.get("Location")).toContain(`/welcome?lang=en&ref=${a.ref}`);
    const acct = await handleLicense(new Request("https://deskmonk.app/account", { method: "POST", body: new URLSearchParams({ key: paid.key }) }), env, "/account");
    const html = await acct!.text();
    expect(html).toContain(`key=${paid.key}`);
    expect(html).not.toContain("/account/portal");
    env.PLX_WALLET = "";
    expect(await (await get("/buy")).text()).not.toContain('id="plx"');
  } finally {
    globalThis.fetch = real;
  }
});

test("the every-minute cron sends the weekly mail only at Monday 08:00 UTC", () => {
  expect(isWeeklySlot(Date.UTC(2026, 10, 9, 8, 0, 30))).toBe(true); // Mon 9 Nov 2026 08:00:30
  expect(isWeeklySlot(Date.UTC(2026, 10, 9, 8, 1))).toBe(false);
  expect(isWeeklySlot(Date.UTC(2026, 10, 9, 7, 0))).toBe(false);
  expect(isWeeklySlot(Date.UTC(2026, 10, 10, 8, 0))).toBe(false); // Tuesday
});
