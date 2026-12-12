// Run with pnpm -C muse-connector test:reliability (or node --test muse-connector/tests/reliability.test.mjs).
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { test, before, after } from "node:test";
import { fileURLToPath } from "node:url";
import { build } from "vite";
import { chromium, webkit } from "playwright-core";

const projectDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
let browser;
const assets = new Map();
const tokens = ["A", "B", "C"].map(id => ({
  id, note: id, display_name: id, enabled: true, effective_exec: true, token_hint: "test-" + id, grant_version: "v1-" + id,
}));
const grant = id => ({ token_id: id, token_label: id, grant_id: "grant-" + id, tier: "sandbox",
  expires_at_ms: Date.now() + 600000, running_jobs: 0, active_sessions: 0 });
const log = (seq, id = "A", code = 403, path = "needle") => ({ kind: "audit", seq, persisted: true,
  text: JSON.stringify({ ts: new Date().toISOString(), endpoint: "/agent/v1/read", path, code,
    token_id: id, token_name: "A" }) });

before(async () => {
  const { output } = await build({
    root: projectDir,
    logLevel: "error",
    build: { write: false, rollupOptions: { input: resolve(projectDir, "tests/reliability.jsx") } },
  });
  for (const asset of output) {
    assets.set("/" + asset.fileName, asset.type === "chunk" ? asset.code : asset.source);
  }
  const entry = output.find(a => a.isEntry).fileName;
  const css = output.find(a => a.fileName.endsWith(".css")).fileName;
  assets.set("/approval/icon.png", await readFile(resolve(projectDir, "src-tauri/icons/128x128.png")));
  assets.set("/", '<link rel="stylesheet" href="/' + css + '"><div id="root"></div><script type="module" src="/' + entry + '"></script>');
  for (const file of ["index.html", "app.js", "app.css"]) {
    assets.set("/approval/" + file, await readFile(resolve(projectDir, "src-tauri/src/core/remote_approval_assets/" + file)));
  }
  browser = process.env.WEBKIT ? await webkit.launch() : await chromium.launch(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: "chrome" });
});
after(async () => browser?.close());

async function setup(t, remote = false, patch = {}) {
  const page = await browser.newPage({ locale: "zh-CN", viewport: { width: 720, height: 680 } });
  // Remote approval assets run outside the desktop WebView.
  const legacy = !remote && (patch.legacy || process.env.LEGACY_WEBKIT === "1");
  if (legacy) await page.addInitScript(() => {
    delete Object.fromEntries;
    delete Promise.allSettled;
    delete Array.prototype.flatMap;
    delete window.IntersectionObserver;
    delete window.ResizeObserver;
    delete window.queueMicrotask;
  });
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  page.setDefaultTimeout(10000);
  t.after(async () => {
    await page.close();
    assert.deepEqual(errors, []);
  });
  await page.route("**/*", route => {
    const path = new URL(route.request().url()).pathname;
    let body = assets.get(path);
    if (legacy && path.endsWith(".css")) {
      body = String(body).replace("@supports not (color: oklch(0% 0 0))", "@media all")
        .replaceAll("@layer ", "@unsupported ").replaceAll("not (translate: 1px)", "(display: block)")
        .replaceAll("translate:var(", "unused:var(").replaceAll(/(:[^{};]*?)dvh/g, "$1unsupported");
    }
    if (!body) return route.abort();
    const contentType = path.endsWith(".png") ? "image/png" : path.endsWith(".css") ? "text/css" : path.endsWith(".js") ? "text/javascript" : "text/html";
    return route.fulfill({ contentType: contentType + "; charset=utf-8", body });
  });
  const state = { authenticated: true, csrf_token: "fake", seq: 10, exec_enabled: true,
    timed_grants: [], tokens, ...patch };
  if (remote) {
    await page.addInitScript(initial => {
      if (initial.language) localStorage.setItem("ml_approval_lang", initial.language);
      window.calls = [];
      window.fetch = async (path, options) => {
        if (path.includes("/poll?")) return new Promise(resolve => {
          window.poll = next => {
            delete window.poll;
            resolve(Response.json(next));
          };
        });
        if (options?.method === "POST") {
          calls.push({ command: path, args: JSON.parse(options.body) });
          return Response.json({ outcome: { revoked_grants: 1, skipped_grants: 0, aborted_jobs: 0, cleared_sessions: 0 } });
        }
        return Response.json(initial);
      };
    }, state);
  }
  await page.goto(remote ? "http://qa.invalid/approval/index.html" : "http://qa.invalid/");
  const update = async patch => {
    Object.assign(state, patch);
    if (remote) {
      await page.waitForFunction(() => !!window.poll);
      await page.evaluate(data => window.poll(data), state);
      await page.waitForFunction(() => !!window.poll);
    } else {
      await page.evaluate(data => window.renderQA(data), patch);
    }
  };
  if (!remote) await update(state);
  return { page, update, calls: () => page.evaluate(() => window.calls) };
}

for (const remote of [false, true]) {
  const surface = remote ? "remote" : "desktop";
  test(surface + " keeps empty selection through polls and token changes", async t => {
    const { page, update } = await setup(t, remote);
    const toggle = page.locator(remote ? "#timed-switch" : "#auto-exec-switch");
    await toggle.click();
    const selected = page.locator(remote ? '[name="tm-token-choice"]:checked' : '[name="timed-grant-token"]:checked');
    const ack = page.locator(remote ? "#tm-ack-checkbox" : '[role="dialog"] input[type=checkbox]:not([name])');
    await ack.check();
    await selected.click();
    for (const next of [tokens, tokens, tokens.slice(1, 2)]) {
      await update({ tokens: next });
      assert.equal(await selected.count(), 0);
      assert.equal(await ack.isChecked(), false);
    }
    await update({ tokens });
    const choices = page.locator(remote ? '[name="tm-token-choice"]' : '[name="timed-grant-token"]');
    for (const next of [[{ ...tokens[0], enabled: false }, ...tokens.slice(1)], tokens.slice(1)]) {
      await choices.first().click();
      await ack.check();
      await update({ tokens: next });
      assert.equal(await selected.count(), 0);
      assert.equal(await ack.isChecked(), false);
      await update({ tokens });
    }
    assert.equal(await selected.count(), 0);
  });

  test(surface + " requires one explicit choice when moving multiple grants to full", async t => {
    const { page, update } = await setup(t, remote);
    await page.locator(remote ? "#timed-switch" : "#auto-exec-switch").click();
    const choices = page.locator(remote ? '[name="tm-token-choice"]' : '[name="timed-grant-token"]');
    const selected = () => choices.evaluateAll(inputs => inputs.map(input => input.checked));
    const tier = full => remote ? page.locator(full ? "#tm-tier-full" : "#tm-tier-sandbox")
      : page.getByRole("button", { name: full ? "完全放行" : "沙箱内免审批", exact: true });
    assert.equal(await choices.first().evaluate(el => el.type), "checkbox");
    // Deselect A, then choose B before A. Neither click order nor list order should decide.
    for (const index of [0, 1, 0]) await choices.nth(index).click();
    assert.deepEqual(await selected(), [true, true, false]);
    await tier(true).click();
    assert.equal(await choices.first().evaluate(el => el.type), "radio");
    assert.deepEqual(await selected(), [false, false, false]);
    await update({ tokens: [...tokens].reverse() });
    assert.deepEqual(await selected(), [false, false, false]);
    await choices.first().click();
    await tier(false).click();
    await update({ tokens });
    await tier(true).click();
    assert.deepEqual(await selected(), [false, false, true]);
    await choices.first().click();
    assert.deepEqual(await selected(), [true, false, false]);
  });

  test(surface + " rejects invalid durations and resets long confirmations", async t => {
    const { page } = await setup(t, remote);
    await page.locator(remote ? "#timed-switch" : "#auto-exec-switch").click();
    const button = (id, name) => remote ? page.locator(id) : page.getByRole("button", { name, exact: true });
    const ack = page.locator(remote ? "#tm-ack-checkbox" : '[role="dialog"] input[type=checkbox]:not([name])');
    const confirm = remote ? page.locator("#tm-confirm-btn") : page.getByRole("dialog").getByRole("button", { name: /^确认/ });
    const long = page.locator(remote ? "#tm-long-confirm-input" : '[aria-labelledby="long-duration-label"]');
    for (const days of [false, true]) {
      await button(days ? "#tm-tier-sandbox" : "#tm-tier-full", days ? "沙箱内免审批" : "完全放行").click();
      await button(days ? "#tm-custom-days-btn" : "#tm-custom-btn", days ? "自定义天数" : "自定义小时").click();
      const input = page.getByRole("spinbutton", { name: /小时|天/ });
      for (const raw of ["", "0", "-1", "1.5", days ? "8" : "25"]) {
        await input.fill(raw);
        assert.equal(await input.inputValue(), raw);
        assert.equal(await input.getAttribute("aria-invalid"), "true");
        await ack.check();
        assert(await confirm.isDisabled());
      }
      for (const raw of days ? ["1", "2", "7"] : ["4", "5", "24"]) {
        await input.fill(raw);
        assert.equal(await input.getAttribute("aria-invalid"), "false");
        assert.equal(await ack.isChecked(), false);
        const required = Number(raw) > (days ? 1 : 4);
        assert.equal(await long.isVisible(), required);
        if (required) {
          assert.equal(await long.inputValue(), "");
          await long.fill(raw);
        }
        await ack.check();
      }
      await page.locator(remote ? '[name="tm-token-choice"]' : '[name="timed-grant-token"]').nth(1).click();
      assert.equal(await long.inputValue(), "");
      assert.equal(await ack.isChecked(), false);
    }
  });

  test(surface + " submits only confirmed valid inputs after refresh", async t => {
    const { page, update, calls } = await setup(t, remote, { run_id: "confirmed" });
    await page.locator(remote ? "#timed-switch" : "#auto-exec-switch").click();
    const ack = page.locator(remote ? "#tm-ack-checkbox" : '[role="dialog"] input[type=checkbox]:not([name])');
    const confirm = remote ? page.locator("#tm-confirm-btn") : page.getByRole("dialog").getByRole("button", { name: /^确认/ });
    await ack.check();
    await (remote ? page.locator("#tm-custom-btn") : page.getByText("自定义小时", { exact: true })).click();
    assert.equal(await ack.isChecked(), false);
    await page.getByRole("spinbutton", { name: /小时/ }).fill("1");
    await ack.check();
    await update({ tokens });
    assert(await ack.isChecked());
    await confirm.click();
    const [{ args }] = await calls();
    assert.deepEqual(remote ? args.token_ids : args.tokenIds, ["A"]);
    assert.deepEqual(args.expected, { run_id: "confirmed", targets: { A: { grant_version: "v1-A", grant_id: null } } });
    assert.equal(remote ? args.duration_sec : args.durationSec, 3600);
  });

  test(surface + " shows risk details without a toggle and keeps grant actions visible", async t => {
    const { page } = await setup(t, remote);
    await page.setViewportSize(remote ? { width: 390, height: 690 } : { width: 480, height: 400 });
    await page.locator(remote ? "#timed-switch" : "#auto-exec-switch").click();
    const confirm = remote ? page.locator("#tm-confirm-btn") : page.getByRole("dialog").getByRole("button", { name: "确认开启" });
    const body = page.locator(remote ? "#timed-modal-backdrop .modal-body" : '[data-slot="dialog-content"] > .overflow-y-auto');
    assert.equal(await body.locator("details").count(), 0);
    const subtitle = page.locator(remote ? "#tm-lead" : '[data-slot="dialog-description"]');
    const mutedColor = await subtitle.evaluate(el => getComputedStyle(el).color);
    await body.getByText("限定在写受限沙箱内").waitFor();
    await body.evaluate(el => { el.scrollTop = el.scrollHeight; });
    await page.getByText("网络请求与高危拦截").waitFor();
    const box = await confirm.boundingBox();
    const content = await body.boundingBox();
    assert(box.y >= content.y + content.height - 1);
    assert(box.y + box.height <= page.viewportSize().height);
    await (remote ? page.locator("#tm-tier-full") : page.getByRole("button", { name: "完全放行", exact: true })).click();
    await body.getByText("网络访问与本机数据读取").waitFor();
    assert.equal(await subtitle.evaluate(el => getComputedStyle(el).color), mutedColor);
    assert.equal(await body.locator("details").count(), 0);
  });

  for (const abortChoice of [true, false]) {
    test(surface + " revocation defaults to aborting running jobs and preserves choices across polls: " + abortChoice, async t => {
      const active = { ...grant("A"), running_jobs: 1, active_sessions: 1 };
      const { page, update, calls } = await setup(t, remote, { timed_grants: [active] });
      await page.locator(remote ? "#timed-switch" : "#auto-exec-switch").click();
      const modal = page.getByRole("dialog");
      const abort = modal.getByRole("checkbox", { name: /同时中止/ });
      const sessions = modal.getByRole("checkbox", { name: /同时清空/ });
      assert(await abort.isChecked());
      assert(!await sessions.isChecked());
      if (!abortChoice) {
        await abort.uncheck();
      }
      await sessions.check();
      // Live running_jobs changes must never silently reset user checkboxes.
      await update({ timed_grants: [{ ...active, running_jobs: 2 }] });
      assert.equal(await abort.isChecked(), abortChoice);
      assert(await sessions.isChecked());
      await (remote ? page.locator("#rm-confirm-btn") : modal.getByRole("button", { name: /^收回/ })).click();
      const [{ args }] = await calls();
      assert.equal(remote ? args.abort_running : args.abortRunning, abortChoice);
      assert.equal(remote ? args.clear_sessions : args.clearSessions, true);
      if (remote) await page.getByText("已收回 1 项授权", { exact: true }).waitFor();
    });
  }

  test(surface + " sends grant IDs for both single revoke and select all", async t => {
    const timed_grants = [grant("A"), grant("B")];
    const { page, calls } = await setup(t, remote, { timed_grants });
    const item = remote ? page.locator("#timed-list .btn-ghost").first()
      : page.getByRole("button", { name: "收回授权", exact: true }).first();
    await item.click();
    const first = (await calls())[0].args;
    assert.deepEqual(remote ? first.grant_ids : first.grantIds, ["grant-A"]);
    await page.locator(remote ? "#timed-switch" : "#auto-exec-switch").click();
    await (remote ? page.locator("#rm-confirm-btn") : page.getByRole("button", { name: "收回 2 项授权" })).click();
    const second = (await calls())[1].args;
    assert.deepEqual(remote ? second.grant_ids : second.grantIds, ["grant-A", "grant-B"]);
  });

  test(surface + " selection tracks grants across concurrent additions and renewals", async t => {
    const { page, update, calls } = await setup(t, remote, { timed_grants: [grant("A")] });
    await page.setViewportSize({ width: 480, height: 400 });
    await page.locator(remote ? "#timed-switch" : "#auto-exec-switch").click();
    const choices = page.locator(remote ? "#rm-grant-list input" : '[role="dialog"] input[type=checkbox]');
    await choices.first().waitFor();
    await update({ timed_grants: [grant("A"), grant("B")] });
    assert.equal(await choices.nth(1).isChecked(), false);
    await update({ timed_grants: [{ ...grant("A"), grant_id: "renewed" }] });
    assert.equal(await choices.first().isChecked(), false);
    await choices.first().click();
    await (remote ? page.locator("#rm-confirm-btn") : page.getByRole("button", { name: "收回 1 项授权" })).click();
    const [{ args }] = await calls();
    assert.deepEqual(remote ? args.grant_ids : args.grantIds, ["renewed"]);
  });
}

test("last folder, failed save, and replacement preserve the visible saved scope", async t => {
  const { page, calls, update } = await setup(t);
  const remove = name => page.getByRole("button", { name: "移除目录 " + name }).click();
  await update({ fail: true });
  await remove("two");
  await page.getByText("save failed").waitFor();
  assert.match(await page.getByRole("alert").first().innerText(), /one.*two/);
  await update({ fail: false });
  await remove("two");
  assert.deepEqual((await calls()).at(-1).args.policy.roots, { one: "/qa/one" });
  await remove("one");
  await page.getByText(/最后一个文件夹仍在共享/).waitFor();
  assert.equal((await calls()).length, 2);
  await page.locator("#add-directory").click(); // cancelled
  await page.getByText("/qa/one", { exact: true }).waitFor();
  await update({ path: "/qa/replacement" });
  await page.locator("#add-directory").click();
  await remove("one");
  assert.deepEqual((await calls()).at(-1).args.policy.roots, { replacement: "/qa/replacement" });
});

test("empty folder draft, cancelled picker and last disk do not narrow the displayed effective scope", async t => {
  const full = { mode: "full", roots: {}, disks: ["drive-c", "drive-d"],
    search: "all_local", read: "all_local", write: "all_local" };
  const { page, calls, update } = await setup(t, false, { file_access: full });
  await page.locator('input[value="folders"]').click();
  await page.locator("#add-directory").click();
  await page.getByText(/当前仍生效的范围.*C:.*D:/).waitFor();
  await page.getByText("恢复已保存设置").click();
  assert(await page.locator('input[value="full"]').isChecked());
  const disks = page.getByRole("button", { name: "选择磁盘" });
  const uncheck = async name => {
    await disks.click();
    await page.getByRole("menuitemcheckbox", { name }).click();
    await page.keyboard.press("Escape");
  };
  await uncheck("D:");
  assert.deepEqual((await calls()).at(-1).args.policy.disks, ["drive-c"]);
  await uncheck("C:");
  await page.getByText(/未更改磁盘授权/).waitFor();
  assert.equal((await calls()).length, 2);
  assert.equal((await disks.innerText()).trim(), "C:");
  await update({ fail: true, path: "/qa/project" });
  await page.locator('input[value="folders"]').click();
  await page.locator("#add-directory").click();
  await page.getByText(/当前仍生效的范围.*C:/).waitFor();
  await page.getByText("恢复已保存设置").click();
  assert.equal((await disks.innerText()).trim(), "C:");
});

test("failed sandbox probe disables effective controls and offers a recovery path", async t => {
  const { page, update, calls } = await setup(t, false, {
    exec_enabled: false, exec_available: false, sandbox_backend: "unsupported",
  });
  assert.equal(await page.locator("#exec-enabled-switch").getAttribute("aria-checked"), "true");
  assert(await page.locator("#exec-enabled-switch").isEnabled());
  await page.getByText("已暂停", { exact: true }).waitFor();
  await page.getByText("系统沙箱不可用，命令执行已暂停", { exact: true }).waitFor();
  await page.getByText(/Seatbelt/).waitFor();
  assert.equal(await page.locator("details").count(), 0);
  assert.equal(await page.getByText("取消自动恢复").count(), 0);
  await page.getByRole("button", { name: "重新检测" }).click();
  assert.deepEqual((await calls()).map(call => call.command), ["recheck_sandbox"]);
  await page.locator("#exec-enabled-switch").click();
  assert.deepEqual((await calls()).at(-1), { command: "set_exec_enabled", args: { enabled: false } });
  await update({ desktop: { exec_enabled: false } });
  assert.equal(await page.locator("#exec-enabled-switch").getAttribute("aria-checked"), "false");
  assert(await page.locator("#exec-enabled-switch").isDisabled());
  await page.getByText("沙箱不可用", { exact: true }).waitFor();
  await page.getByText("系统沙箱不可用", { exact: true }).waitFor();
  assert.equal(await page.locator("#auto-exec-switch").count(), 0);
  await update({ platform: "linux" });
  await page.getByText(/bubblewrap/).waitFor();
  await update({ sandbox_backend: "linux_landlock", exec_enabled: true, exec_available: true });
  assert(await page.locator("#auto-exec-switch").isEnabled());
});

async function choose(page, id, name) {
  await page.locator(id).click();
  await page.getByRole("option", { name, exact: true }).click();
}

async function exportFixture(t) {
  const fixture = await setup(t, false, { view: "export", open: false });
  const { page, update } = fixture;
  const show = async (audit, runtime = [], extra = {}) => {
    await update({ open: false });
    await page.evaluate(data => { window.batches = data; }, { audit, runtime });
    await update({ open: true, ...extra });
  };
  const notice = page.getByRole("dialog").getByRole("alert");
  const button = name => page.getByRole("button", { name, exact: true });
  return { ...fixture, notice, show, button };
}

test("read failure discards old results, retry reads disk and total failure cannot export", async t => {
  const { page, notice, show, button, calls } = await exportFixture(t);
  await show([log(1)]);
  await page.getByText(/匹配完成 · 共 1 条/).waitFor();
  await show("reject", "reject");
  await notice.getByText(/目前没有可导出的记录/).waitFor();
  assert.equal(await button("导出可用日志").count(), 0);
  await page.evaluate(rows => { window.batches = { audit: rows, runtime: [] }; }, [log(2)]);
  await notice.getByRole("button", { name: "重试", exact: true }).click();
  await page.getByText(/匹配完成 · 共 1 条/).waitFor();
  const reads = await page.evaluate(() => window.reads.slice(-2));
  assert(reads.every(r => r.command === "read_export_logs" && !r.args.history));
  assert.deepEqual(await calls(), []);
});

test("partial exports require consent and preserve source, query and memory-only entries", async t => {
  const { page, notice, show, button, calls } = await exportFixture(t);
  const unsaved = { ...log(1, "A", 403, "wanted"), persisted: false };
  await show({ error: "disk error", entries: [unsaved, log(2, "B")] }, "reject");
  await notice.getByText(/符合筛选条件的 2 条/).waitFor();
  assert(await button("导出 (2)").isDisabled());
  await choose(page, "#export-token", "A");
  await page.locator("#export-query").fill("wanted");
  await notice.getByText(/符合筛选条件的 1 条/).waitFor();
  assert(await button("导出 (1)").isDisabled());
  assert.deepEqual(await calls(), []);
  await button("导出可用日志").click();
  const [save] = await calls();
  assert.equal(save.command, "export_logs");
  assert.equal(save.args.redactPrivate, true);
  assert.equal(JSON.parse(save.args.content).path, "wanted");
  await show([unsaved], []);
  await notice.getByText("部分日志仅保存在内存中").waitFor();
});

test("unrelated category failure does not block export, and save failure supports retry", async t => {
  const { page, notice, show, button, calls } = await exportFixture(t);
  await show([log(1)], "reject");
  await notice.getByText(/未能读取/).waitFor();
  await choose(page, "#export-scope", "访问日志");
  await notice.waitFor({ state: "hidden" });
  await page.evaluate(() => { window.failSave = true; });
  await button("导出 (1)").click();
  await notice.getByText("日志未能保存").waitFor();
  await page.evaluate(() => { window.failSave = false; });
  await button("重新保存").click();
  await notice.waitFor({ state: "hidden" });
  assert.equal((await calls()).length, 2);
  await button("导出 (1)").waitFor();
});

test("late data is ignored and local history is opt-in, filterable and reversible", async t => {
  const { page, update, show, button, notice } = await exportFixture(t);
  await page.evaluate(() => {
    window.batches = { audit: new Promise(resolve => { window.late = resolve; }), runtime: [] };
  });
  await update({ open: true });
  await page.getByText("正在匹配日志…").waitFor();
  await show([]);
  await page.evaluate(old => window.late([old]), log(9));
  await page.getByText(/暂无符合条件的日志/).waitFor();
  assert(await button("导出 (0)").isDisabled());
  await show(Array.from({ length: 1001 }, (_, i) => log(i + 1, "A", 200, i ? "new" : "old")));
  await page.getByText(/匹配完成 · 共 1000 条日志/).waitFor();
  await button("导出 (1000)").waitFor();
  assert.equal(await notice.count(), 0);
  await page.locator("#export-history").click();
  await button("导出 (1001)").waitFor();
  await page.locator("#export-query").fill("old");
  await button("导出 (1)").waitFor();
  await page.locator("#export-history").click();
  await button("导出 (0)").waitFor();
  assert.equal(await page.locator("#export-query").inputValue(), "old");
  await show({ entries: [log(1)], truncated: true, error: null });
  await page.locator("#export-history").click();
  await notice.getByText(/部分可用/).waitFor();
  await page.getByText("部分历史记录缺失或已截断。").waitFor();
});

test("large history can be narrowed after the size notice without submitting oversized content", async t => {
  const { page, show, notice, button, calls } = await exportFixture(t);
  await show([], []);
  await page.evaluate(() => {
    window.batches.audit = Array.from({ length: 4200 }, (_, i) => ({
      kind: "audit", seq: i + 1, persisted: true,
      text: JSON.stringify({ code: 200, path: i ? "x".repeat(8192) : "only-this-entry" }),
    }));
  });
  await page.locator("#export-history").click();
  await button("导出 (4200)").click();
  await notice.getByText("导出文件过大").waitFor();
  assert.deepEqual(await calls(), []);
  await page.locator("#export-query").fill("only-this-entry");
  await notice.waitFor({ state: "hidden" });
  await page.getByRole("button", { name: /^CSV/ }).click();
  await button("导出 (1)").click();
  const [exported] = await calls();
  assert.equal(exported.args.format, "csv");
  assert.equal(exported.args.filter.query, "only-this-entry");
  assert.equal(exported.args.content, undefined);
});

test("missing Muse requires explicit reselection and legacy names cannot match IDs", async t => {
  const { page, update } = await setup(t, false, { view: "export", open: false, tokens: [] });
  await page.evaluate(logs => { window.batches.audit = logs; }, [log(1), log(2, "B"), log(3, null)]);
  await update({ open: true, filter: "id:gone" });
  await page.getByText("当前筛选的 Muse 已移除", { exact: true }).waitFor();
  assert.equal((await page.locator("#export-token").innerText()).trim(), "已移除的 Muse");
  assert(await page.getByRole("button", { name: "导出 (0)" }).isDisabled());
  await page.locator("#export-token").click();
  await page.getByText("已删除（历史记录）", { exact: true }).waitFor();
  await page.getByRole("option", { name: "A", exact: true }).click();
  await page.getByText(/共 1 条日志/).waitFor();
  await choose(page, "#export-token", "A · B");
  await page.getByText(/共 1 条日志/).waitFor();
  await update({ open: false });
  await update({ open: true, filter: "id:gone" });
  await page.getByRole("button", { name: "切换为全部 Muse", exact: true }).click();
  await page.getByText(/共 3 条日志/).waitFor();
});

test("deleted Muse filter guides to clear-logs dialog with deleted-Muse and all-logs scopes", async t => {
  const { page, calls } = await setup(t, false, {
    view: "logs",
    tokens: [{ id: "active-1", note: "Active", display_name: "Active", token_hint: "act1", enabled: true, effective_exec: true }],
  });
  await page.getByText(/访问日志和运行日志各取最近 1,000 条/).waitFor();
  await page.waitForFunction(() => window.reads.length >= 2);
  await page.evaluate(rows => rows.forEach(window.emitLog), [
    log(1, "active-1", 200, "alive"),
    log(2, "deleted-1", 200, "archived-entry"),
  ]);
  await page.locator("#log-token").click();
  await page.getByText("已删除（历史记录）", { exact: true }).waitFor();
  await page.getByRole("option", { name: "A", exact: true }).click();
  await page.getByText("该 Muse 令牌已删除", { exact: true }).waitFor();
  await page.getByRole("button", { name: "前往清除日志", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.waitFor();
  assert(await dialog.locator('input[value="deleted_muses"]').isChecked());
  await dialog.getByRole("button", { name: "清除日志", exact: true }).click();
  assert.deepEqual((await calls()).at(-1), { command: "clear_logs", args: { scope: "deleted_muses" } });
  await dialog.waitFor({ state: "hidden" });

  await page.getByRole("button", { name: "前往清除日志", exact: true }).click();
  await dialog.waitFor();
  await dialog.locator('input[value="all"]').click();
  await dialog.getByRole("button", { name: "清除日志", exact: true }).click();
  assert.deepEqual((await calls()).at(-1), { command: "clear_logs", args: { scope: "all" } });
});

test("paused counts use the current Muse, result, time and query filters", async t => {
  const { page } = await setup(t, false, { view: "logs" });
  await page.getByText(/访问日志和运行日志各取最近 1,000 条/).waitFor();
  await choose(page, "#log-token", "A");
  await choose(page, "#log-result", "错误与警告");
  await choose(page, "#log-time", "今天");
  await page.locator("#log-query").fill("needle");
  await page.getByRole("button", { name: "暂停同步" }).click();
  const old = log(6);
  old.text = JSON.stringify({ ...JSON.parse(old.text), ts: "2000-01-01T00:00:00Z" });
  await page.evaluate(rows => rows.forEach(window.emitLog), [
    log(1), log(2, "B"), log(3, null), log(4, "A", 200), log(5, "A", 403, "other"), old,
  ]);
  await page.getByRole("button", { name: "继续同步 (1)" }).waitFor();
  await page.getByRole("button", { name: "继续同步 (1)" }).click();
  assert.equal(await page.locator(".log-row").count(), 1);
});

for (const range of ["最近 5 分钟", "今天"]) {
  test("paused rows keep their time anchor across " + range, async t => {
    const { page } = await setup(t, false, { view: "logs" });
    await choose(page, "#log-time", range);
    const now = await page.evaluate(() => new Date(2026, 0, 15, 23, 59, 59).getTime());
    const at = (seq, offset, path) => {
      const row = log(seq, "A", 403, path);
      return { ...row, text: JSON.stringify({ ...JSON.parse(row.text), ts: new Date(now + offset).toISOString() }) };
    };
    await page.clock.setFixedTime(new Date(now));
    await page.evaluate(row => window.emitLog(row), at(1, -299000, "previous"));
    const rows = page.locator(".log-row");
    await rows.waitFor();
    await page.getByRole("button", { name: "暂停同步" }).click();
    await page.clock.setFixedTime(new Date(now + 2000));
    await page.evaluate(batch => batch.forEach(window.emitLog), [at(2, -299000, "expired"), at(3, 2000, "current")]);
    const resume = page.getByRole("button", { name: "继续同步 (1)" });
    await resume.waitFor();
    assert.match(await rows.innerText(), /previous/);
    await resume.click();
    assert.match(await rows.innerText(), /current/);
  });
}

test("desktop orders events, initial extras, overlapping pulls and restarted services", async t => {
  const { page } = await setup(t, false, { view: "bridge" });
  const state = (revision, run_id = "a") => ({ run_id, revision, profile: "development", exec_enabled: revision === 1 });
  const event = data => page.evaluate(row => window.snapshotEvent(row), data);
  const pull = async (data, index = 0) => {
    await page.waitForFunction(i => pendingSnapshots.length > i, index);
    await page.evaluate(([row, i]) => pendingSnapshots.splice(i, 1)[0](row), [data, index]);
  };
  const snapshot = async () => JSON.parse(await page.locator("#bridge").textContent());
  await page.waitForFunction(() => pendingSnapshots.length);
  await event(state(3));
  await pull({ ...state(1), platform: "macos", autostart: true });
  await page.waitForFunction(() => document.body.textContent.includes("macos"));
  assert.equal((await snapshot()).exec_enabled, false);
  await page.evaluate(() => { refreshState(); refreshState(); });
  await pull({ ...state(6), platform: "windows" }, 1);
  await pull(state(4));
  await event(state(5));
  await page.waitForFunction(() => document.body.textContent.includes("windows"));
  assert.equal((await snapshot()).revision, 6);
  await event(state(0, "b"));
  await event(state(9));
  await page.waitForFunction(() => JSON.parse(document.querySelector("#bridge").textContent).run_id === "b");
  assert.equal((await snapshot()).revision, 0);
});

test("remote revoke wins over late poll, equal sequence can refresh and restart resets it", async t => {
  const { page, update } = await setup(t, true, { run_id: "a", timed_grants: [grant("A")] });
  await page.evaluate(() => {
    const original = window.fetch;
    window.fetch = (path, opt) => opt?.method === "POST"
      ? Promise.resolve(Response.json({ state: { authenticated: true, run_id: "a", seq: 12, host_name: "new", timed_grants: [], tokens: [] }, outcome: { revoked_grants: 1 } }))
      : original(path, opt);
  });
  await page.locator("#timed-list .btn-ghost").first().click();
  const host = page.locator("#host-label");
  await host.getByText(/new/).waitFor();
  await update({ seq: 11, host_name: "old" });
  assert.equal(await page.locator("#timed-list .btn-ghost").count(), 0);
  await update({ seq: 12, revision: 3, host_name: "equal", timed_grants: [] });
  await update({ seq: 12, revision: 2, host_name: "earlier capture", timed_grants: [grant("A")] });
  assert.equal(await page.locator("#timed-list .btn-ghost").count(), 0);
  assert.match(await host.innerText(), /equal/);
  await update({ run_id: "b", seq: 0, host_name: "restart" });
  await update({ run_id: "a", seq: 14, host_name: "old" });
  assert.match(await host.innerText(), /restart/);
});

test("unresolved names and unknown stores do not offer selective cleanup", async t => {
  const { page, update } = await setup(t, false, { view: "logs" });
  await page.waitForFunction(() => window.reads.length >= 2);
  await page.evaluate(rows => rows.forEach(window.emitLog), [log(1, null), log(2, "deleted")]);
  await page.locator("#log-token").click();
  await page.getByText("归属不明", { exact: true }).waitFor();
  await page.getByRole("option", { name: "A", exact: true }).click();
  await page.getByText(/无法确认这些记录/).waitFor();
  assert.equal(await page.getByText("前往清除日志").count(), 0);
  await choose(page, "#log-token", "A · deleted");
  await page.getByText("前往清除日志").click();
  await update({ token_store_state: "invalid" });
  assert(await page.locator('input[value="deleted_muses"]').isDisabled());
  assert(await page.getByRole("dialog").getByRole("button", { name: "清除日志", exact: true }).isDisabled());
});

for (const remote of [false, true]) {
  const surface = remote ? "remote" : "desktop";
  for (const [language, full] of Object.entries({ "zh-CN": "完全放行", en: "Full Access", ja: "完全許可", ko: "전체 허용" })) {
    test(surface + " keeps the selected grant visible at confirmation in " + language, async t => {
      const { page } = await setup(t, remote, { language });
      const size = remote ? { width: 390, height: 690 } : { width: 480, height: 400 };
      await page.setViewportSize(size);
      const trigger = page.locator(remote ? "#timed-switch" : "#auto-exec-switch");
      await trigger.press("Space");
      const dialog = page.getByRole("dialog");
      await dialog.waitFor();
      const choices = page.locator(remote ? '[name="tm-token-choice"]' : '[name="timed-grant-token"]');
      await choices.first().press("Space");
      await choices.nth(1).press("Space");
      await (remote ? page.locator("#tm-tier-full") : dialog.getByRole("button", { name: full, exact: true })).click();
      const body = page.locator(remote ? "#timed-modal-backdrop .modal-body" : '[data-slot="dialog-content"] > .overflow-y-auto');
      await body.evaluate(el => { el.scrollTop = el.scrollHeight; });
      const ack = page.locator(remote ? "#tm-ack-checkbox" : '[role="dialog"] input[type=checkbox]:not([name])');
      await ack.press("Space");
      assert(await ack.isChecked());
      const summary = page.locator(remote ? "#tm-lead" : '[data-slot="dialog-description"]');
      const label = await summary.innerText();
      assert(label.includes("B") && label.includes(full) && label.includes("30"), label);
      for (const target of [summary, ack, page.locator(remote ? "#tm-confirm-btn" : '[data-slot="dialog-footer"] button').last()]) {
        const box = await target.boundingBox();
        assert(box && box.y >= 0 && box.y + box.height <= size.height && box.x >= 0 && box.x + box.width <= size.width);
      }
      if (process.env.MUSE_QA_SHOTS) await page.screenshot({ path: resolve(process.env.MUSE_QA_SHOTS, surface + "-" + language + ".png") });
      await page.keyboard.press("Escape");
      await dialog.waitFor({ state: "hidden" });
    });
  }
  test(surface + " single Muse select has a name and a keyboard target", async t => {
    const { page } = await setup(t, remote, { tokens: [tokens[0]] });
    await page.locator(remote ? "#timed-switch" : "#auto-exec-switch").click();
    const select = page.getByRole("dialog").getByRole("combobox", { name: /Muse/ });
    await select.focus();
    assert(await select.evaluate(el => el === document.activeElement));
  });
}

test("paused list stays frozen while the export includes later matches", async t => {
  const { page } = await setup(t, false, { view: "logs" });
  await page.waitForFunction(() => window.reads.length >= 2);
  const add = row => page.evaluate(entry => {
    window.batches.audit.push(entry);
    window.emitLog(entry);
  }, row);
  await add(log(1));
  await page.locator(".log-row").first().waitFor();
  await page.getByRole("button", { name: "暂停同步" }).click();
  await add(log(2));
  await page.getByRole("button", { name: "继续同步 (1)" }).waitFor();
  assert.equal(await page.locator(".log-row").count(), 1);
  await page.getByRole("button", { name: "导出日志", exact: true }).click();
  await page.getByText(/匹配完成 · 共 2 条/).waitFor();
  await page.getByText(/包括暂停后新增的记录/).waitFor();
});

test("remote countdown uses host time and never puts the timer in a live alert", async t => {
  const { page } = await setup(t, true, {
    server_now_ms: 1000, timed_grants: [{ ...grant("A"), expires_at_ms: 601000 }],
  });
  const timer = page.locator(".banner-timer");
  await timer.waitFor();
  assert.match(await timer.innerText(), /09:59|10:00/);
  assert(!(await timer.evaluate(el => !!el.closest('[role="alert"],[aria-live="polite"]'))));
  await page.locator("#timed-banner button").focus();
});

test("remote authentication loss invalidates a deferred command response", async t => {
  const { page } = await setup(t, true, { timed_grants: [grant("A")] });
  await page.waitForFunction(() => !!window.poll);
  await page.evaluate(() => {
    const original = window.fetch;
    window.fetch = (path, opt) => opt?.method === "POST" ? new Promise(resolve => {
      window.finish = () => resolve(Response.json({ state: { authenticated: true, seq: 99, tokens: [], host_name: "stale" } }));
    }) : original(path, opt);
  });
  await page.locator("#timed-list .btn-ghost").first().click();
  await page.evaluate(() => window.poll({ authenticated: false }));
  await page.locator("#pair-view").waitFor();
  await page.evaluate(() => window.finish());
  assert(await page.locator("#console-view").isHidden());
});

test("a store that becomes unreadable while running blocks selective cleanup", async t => {
  const { page, update } = await setup(t, false, { view: "logs" });
  await page.evaluate(() => { window.unreadableStore = true; });
  await update({ clearOpen: true, clearDefaultScope: "deleted_muses" });
  const dialog = page.getByRole("dialog");
  await dialog.getByText("无法核实令牌列表，暂不能按 Muse 清理。").waitFor();
  assert(await dialog.locator('input[value="deleted_muses"]').isDisabled());
  assert(await dialog.getByRole("button", { name: "清除日志", exact: true }).isDisabled());
  assert(!(await dialog.locator('input[value="all"]').isChecked()));
});

test("remote resume requests a fresh state and a new pairing retires old polls", async t => {
  const { page } = await setup(t, true, { run_id: "a", seq: 42, host_name: "before" });
  await page.waitForFunction(() => !!window.poll);
  await page.evaluate(() => {
    const original = window.fetch;
    window.fetch = (path, opt) => {
      if (path.endsWith("/pair")) return Promise.resolve(Response.json({
        authenticated: true, run_id: "a", seq: 1, host_name: "paired", tokens: [],
      }));
      if (path.includes("/poll?")) window.pollPath = path;
      return original(path, opt);
    };
    document.dispatchEvent(new Event("visibilitychange"));
  });
  assert.match(await page.evaluate(() => window.pollPath), /since=0&/);
  await page.evaluate(() => { window.oldPoll = window.poll; });
  await page.locator("#logout-btn").click();
  await page.locator("#pair-code-input").fill("AAAABBBBCCCC");
  await page.locator("#pair-submit-btn").click();
  const host = page.locator("#host-label");
  await host.getByText(/paired/).waitFor();
  await page.evaluate(() => window.oldPoll({ authenticated: true, run_id: "a", seq: 43, host_name: "old" }));
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
  assert.match(await host.innerText(), /paired/);
});

test("clearing logs discards buffered events, frozen rows and late delivery", async t => {
  const { page } = await setup(t, false, { view: "logs" });
  await page.waitForFunction(() => window.reads.length >= 2);
  await page.evaluate(row => window.emitLog(row), log(1));
  await page.locator(".log-row").first().waitFor();
  await page.getByRole("button", { name: "暂停同步" }).click();
  await page.evaluate(([old, kept]) => {
    window.emitLog(old);
    window.batches.audit = { entries: [kept], gap: false, last_seq: 4, error: null };
    window.emitClear();
  }, [log(2), log(4, "A", 200, "retained")]);
  const rows = page.locator(".log-row");
  await rows.filter({ hasText: "retained" }).waitFor();
  await page.evaluate(([old, current]) => {
    window.emitLog(old);
    window.emitLog(current);
  }, [log(2), log(5, "A", 200, "later")]);
  await rows.filter({ hasText: "later" }).waitFor();
  assert.equal(await rows.count(), 2);
  assert.equal(await rows.filter({ hasText: "needle" }).count(), 0);
});

test("desktop announces grant transitions once despite host clock skew and timer ticks", async t => {
  const { page } = await setup(t, false, { view: "timer" });
  const tick = (time, active = true) => page.evaluate(([server_now_ms, timed_grants]) => {
    window.renderQA({ server_now_ms, timed_grants, received_at: Date.now(), received_tick: performance.now() });
  }, [time, active ? [{ ...grant("A"), expires_at_ms: 601000 }] : []]);
  await tick(1000);
  const timer = page.getByRole("timer");
  const status = page.getByRole("status");
  assert.match(await timer.textContent(), /09:59|10:00/);
  assert.equal(await timer.getAttribute("aria-live"), "off");
  assert.match(await status.textContent(), /授权已生效/);
  await status.evaluate(el => {
    window.changes = [];
    new MutationObserver(() => window.changes.push(el.textContent)).observe(el, {
      childList: true, characterData: true, subtree: true,
    });
  });
  await tick(2000);
  await tick(542000);
  await page.waitForFunction(() => window.changes.length >= 1);
  await tick(543000);
  await tick(544000, false);
  await page.waitForFunction(() => window.changes.length >= 2);
  const changes = await page.evaluate(() => window.changes);
  assert.equal(changes.length, 2);
  assert.match(changes[0], /授权将在一分钟内结束/);
  assert.match(changes[1], /授权已结束/);
});

for (const remote of [false, true]) {
  const surface = remote ? "remote" : "desktop";
  test(surface + " drops stale consent on rotation, renewal and restart", async t => {
    const { page, update } = await setup(t, remote, { run_id: "original" });
    await page.locator(remote ? "#timed-switch" : "#auto-exec-switch").click();
    const ack = page.locator(remote ? "#tm-ack-checkbox" : '[role="dialog"] input[type=checkbox]:not([name])');
    const confirm = remote ? page.locator("#tm-confirm-btn") : page.getByRole("dialog").getByRole("button", { name: /^确认/ });
    await ack.check();
    // Changing an unrelated token must not disrupt the current confirmation.
    const rotated = tokens.map(tok => ({ ...tok, token_hint: "new-" + tok.id, grant_version: "v2-" + tok.id }));
    await update({ tokens: [tokens[0], ...rotated.slice(1)] });
    assert(await ack.isChecked());
    await update({ tokens: rotated });
    assert(!(await ack.isChecked()), "a rotated credential needs fresh confirmation");
    assert(await confirm.isDisabled());
    await ack.check();
    await update({ tokens: rotated.map(tok => ({ ...tok, grant_version: "v3-" + tok.id })) });
    assert(!(await ack.isChecked()), "a permission change needs fresh confirmation");
    await ack.check();
    await update({ timed_grants: [grant("A")] });
    assert(!(await ack.isChecked()), "the new grant would now be overwritten");
    await ack.check();
    await update({ timed_grants: [{ ...grant("A"), running_jobs: 1 }] });
    assert(await ack.isChecked());
    await update({ timed_grants: [{ ...grant("A"), grant_id: "replacement" }] });
    assert(!(await ack.isChecked()));
    await ack.check();
    await update({ run_id: "second", seq: 0 });
    assert(await ack.isHidden() || !(await ack.isChecked()));
  });
}

test("a conflicting grant response requires fresh consent and never retries the grant", async t => {
  const { page } = await setup(t, true, { run_id: "host" });
  await page.evaluate(() => {
    const original = window.fetch;
    window.attempts = 0;
    window.fetch = (path, options) => {
      if (path.endsWith("/timed-grants") && options?.method === "POST") {
        window.attempts++;
        return Promise.resolve(Response.json({ error: "grant_changed" }, { status: 409 }));
      }
      return original(path, options);
    };
  });
  await page.locator("#timed-switch").click();
  const ack = page.locator("#tm-ack-checkbox");
  const confirm = page.locator("#tm-confirm-btn");
  await ack.check();
  await confirm.click();
  await page.locator("#tm-error").waitFor({ state: "visible" });
  assert.match(await page.locator("#tm-error").textContent(), /重新确认/);
  assert(!(await ack.isChecked()));
  assert(await confirm.isDisabled());
  assert.equal(await page.evaluate(() => window.attempts), 1);
});

test("old WebKit capability simulation keeps the dark dialog scrollable at minimum size", async t => {
  const { page } = await setup(t, false, { legacy: true });
  await page.setViewportSize({ width: 480, height: 400 });
  await page.locator("#auto-exec-switch").click();
  const dialog = page.getByRole("dialog");
  await dialog.waitFor();
  assert.equal(await page.evaluate(() => getComputedStyle(document.body).backgroundColor), "rgb(0, 0, 0)");
  const rect = await dialog.boundingBox();
  assert(rect.x >= 0 && rect.y >= 0 && rect.x + rect.width <= 481 && rect.y + rect.height <= 401, JSON.stringify(rect));
  assert(await dialog.locator(".overflow-y-auto").first().evaluate(node => { node.scrollTop = 300; return node.scrollTop > 0; }));
  await page.keyboard.press("Tab");
  assert(await dialog.evaluate(node => node.contains(document.activeElement)));
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "hidden" });
});

test("macOS distinguishes account and privacy errors, rechecks, and requires the selected folder", async t => {
  const path = "/qa/one";
  const { page, update, calls } = await setup(t, false, { profile: "production",
    health: { labels: {}, states: { [path]: "account", "/qa/two": "missing" } } });
  await page.getByText(/当前账户的文件夹权限/).waitFor();
  assert.equal(await page.getByText("打开隐私设置").count(), 0);
  const retry = page.getByRole("button", { name: "重新检测", exact: true }).first();
  await update({ health: { labels: {}, states: { [path]: "privacy" } } });
  await retry.click();
  await page.getByText("打开隐私设置").click();
  assert.equal((await calls()).at(-1).args.tool, "macos_files");
  const pick = page.getByRole("button", { name: "重新选择 " + path });
  await update({ path: { path: "/qa/other", proof: {} } });
  await pick.click();
  assert(!(await calls()).some(c => c.command === "save_file_access"));
  await update({ path: { path, proof: { object: "42" } } });
  await pick.click();
  const saved = (await calls()).find(c => c.command === "save_file_access").args.policy;
  assert.deepEqual(saved.bindings, { [path]: { object: "42" } });
  assert.equal(saved.roots.one, path);
});

test("macOS mounted volumes need explicit selection, keep offline labels and require a native confirmation", async t => {
  const id = "vol-" + "a".repeat(32);
  const path = "/Volumes/QA";
  const { page, calls, update } = await setup(t, false, { profile: "production", drives: ["root",id],
    health: { labels: { [id]: path }, states: {} }, path: { path, proof: { object: "2" } },
    file_access: { mode: "full", roots: {}, search: "all_local", read: "all_local", write: "off" } });
  await page.getByRole("button", { name: "选择磁盘" }).click();
  assert.equal(await page.getByText(/完全磁盘访问/).count(), 0);
  const option = page.getByRole("menuitemcheckbox", { name: path });
  await option.waitFor();
  assert.equal(await option.getAttribute("aria-checked"), "false");
  await option.click();
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => window.calls.some(c => c.command === "save_file_access"));
  const saved = (await calls()).find(c => c.command === "save_file_access").args.policy;
  assert.deepEqual(saved.disks, ["root",id]);
  assert.equal(saved.write, "off");
  assert.equal(saved.bindings[path].object, "2");
  await update({ drives: ["root"], health: { labels: { [id]: path }, states: { [path]: "offline" } } });
  await page.getByRole("button", { name: "重新检测", exact: true }).first().click();
  await page.getByText(/卷未连接/).waitFor();
  assert.equal((await calls()).filter(c => c.command === "save_file_access").length, 1);
});

test("Mac switching to a volume alone never grants the system disk, even on cancellation or failure", async t => {
  const id = "vol-" + "b".repeat(32);
  const path = "/Volumes/QA";
  const { page, calls, update } = await setup(t, false, { profile: "production", drives: ["root", id],
    health: { labels: { [id]: path }, states: {} } });
  await page.locator('input[value="full"]').click();
  const save = page.getByRole("button", { name: "保存授权", exact: true });
  await save.waitFor({ timeout: 2500 });
  assert(await save.isDisabled());
  await page.getByRole("button", { name: "选择磁盘" }).click();
  const system = page.getByRole("menuitemcheckbox", { name: /系统根目录/ });
  assert.equal(await system.getAttribute("aria-checked"), "false");
  await page.getByRole("menuitemcheckbox", { name: path }).click();
  await page.keyboard.press("Escape");
  assert.equal((await calls()).length, 0);
  assert(await save.isDisabled());
  await page.getByText("对所选范围启用搜索、读取和写入", { exact: true }).click();
  await save.click();
  assert(!(await calls()).some(c => c.command === "save_file_access"));
  await update({ path: { path, proof: { object: "1" } }, fail: true });
  await save.click();
  await page.getByText("save failed").waitFor();
  await update({ path: { path, proof: { object: "2" } }, fail: false });
  await save.click();
  const writes = (await calls()).filter(c => c.command === "save_file_access");
  assert.equal(writes.length, 2);
  assert.deepEqual(writes.map(c => c.args.policy.disks), [[id], [id]]);
  assert.equal(writes[1].args.policy.bindings[path].object, "2");
  assert.equal(writes[1].args.edit.enable_all_operations, true);
});

test("Mac respects distinct case-sensitive folders and reserves disk aliases", async t => {
  const { page, calls, update } = await setup(t, false, { profile: "production",
    health: { labels: {}, states: {} }, path: { path: "/qa/One", proof: { object: "3" } } });
  await page.locator("#add-directory").click();
  const writes = async () => (await calls()).filter(c => c.command === "save_file_access");
  assert.equal((await writes()).length, 1);
  assert.equal((await writes())[0].args.policy.roots.One, "/qa/One");
  await update({ path: { path: "/qa/root", proof: { object: "4" } } });
  await page.locator("#add-directory").click();
  const latest = (await writes()).at(-1).args.policy;
  assert.equal(latest.roots.root, undefined);
  assert.equal(latest.roots["root-2"], "/qa/root");
  assert.deepEqual(Object.keys(latest.bindings), ["/qa/root"]);
});

test("Mac discards stale online status on probe failure and tolerates a late reply", async t => {
  const { page, update } = await setup(t, false, { profile: "production",
    health: { labels: {}, states: { "/qa/one": "online" } } });
  const status = page.getByText("在线", { exact: true });
  await status.waitFor();
  await page.evaluate(() => {
    const ipc = window.__TAURI_INTERNALS__, original = ipc.invoke;
    ipc.invoke = (command, args) => command !== "macos_access_status" ? original(command, args)
      : new Promise((resolve, reject) => { (window.probes ??= []).push({ resolve, reject }); });
    window.dispatchEvent(new Event("focus"));
    window.dispatchEvent(new Event("focus"));
    window.probes[1].reject(new Error("disconnected"));
  });
  await page.locator("#setup-file-access").getByText("检查未通过，请重试").waitFor();
  assert.equal(await status.count(), 0);
  await page.evaluate(() => window.probes[0].resolve({ labels: {}, states: { "/qa/one": "online" } }));
  await update({});
  assert.equal(await status.count(), 0);
});
