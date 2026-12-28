/* Run with Chrome and playwright-core on NODE_PATH. No live Tauri actions. */
const assert = require("node:assert/strict");
const path = require("node:path");
const { chromium } = require("playwright-core");
const frontend = path.resolve(__dirname, "../frontend");
const esbuild = require(require.resolve("esbuild", { paths: [frontend] }));

async function check() {
  const { outputFiles } = await esbuild.build({
    bundle: true,
    write: false,
    define: { "process.env.NODE_ENV": '"production"' },
    stdin: {
      resolveDir: frontend,
      contents: `import React from "react";
        import {createRoot} from "react-dom/client";
        import {App} from "./src/App";
        createRoot(document.querySelector("#root")).render(React.createElement(App));`,
    },
    plugins: [{
      name: "offline-tauri",
      setup(build) {
        build.onResolve({ filter: /^@tauri-apps/ }, args => ({ path: args.path, namespace: "mock" }));
        build.onLoad({ filter: /.*/, namespace: "mock" }, () => ({
          contents: `export async function listen(k,f){ events[k]=f; return ()=>delete events[k] }
            export function getCurrentWindow(){return {}}
            export async function invoke(k){
              calls.push(k)
              if(k==="get_status") return {state:"idle",mode:"execute"}
              if(k==="get_settings") return {onboarding_completed:true}
              if(k==="get_hardware_profile") return {supported_backends:[]}
              if(k==="get_live_metrics") return null
              return []
            }`,
        }));
      },
    }],
  });

  const browser = await chromium.launch({ channel: "chrome" });
  const errors = [];
  async function mount(assistant) {
    const page = await browser.newPage({ deviceScaleFactor: 2 });
    page.on("pageerror", error => errors.push(error.message));
    await page.setContent('<div id="root"></div>');
    await page.evaluate(assistant => {
      if (assistant) location.hash = "assistant";
      window.events = {};
      window.calls = [];
      window.draws = 0;
      window.cost = 0;
      const clear = CanvasRenderingContext2D.prototype.clearRect;
      CanvasRenderingContext2D.prototype.clearRect = function (...args) {
        draws++;
        return clear.apply(this, args);
      };
      const raf = requestAnimationFrame.bind(window);
      window.requestAnimationFrame = fn => raf(t => {
        const before = draws;
        const start = performance.now();
        fn(t);
        if (before !== draws) cost += performance.now() - start;
      });
    }, assistant);
    await page.addScriptTag({ content: outputFiles[0].text });
    await page.waitForFunction(() => events["neuronest://status"] !== undefined);
    return page;
  }

  try {
    const page = await mount(true);
    const count = () => page.evaluate(() => draws);
    const state = name => page.evaluate(state => events["neuronest://status"]({
      payload: { state, mic_active: state === "listening", audio_level: 0.6 },
    }), name);
    await page.waitForTimeout(3000);
    const idle = await page.evaluate(() => ({ draws, cost, calls }));
    console.log("Three seconds idle", idle);
    assert.ok(idle.draws > 0 && idle.draws <= 80);
    assert.deepEqual(idle.calls.filter(k => k !== "resize_assistant_window"), ["get_status", "get_settings"]);
    await state("completed");
    await page.waitForTimeout(450);
    assert.ok(await count() > idle.draws);
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.waitForTimeout(200);
    const frozen = await count();
    await page.waitForTimeout(500);
    assert.equal(await count(), frozen);
    await state("listening");
    await page.waitForFunction(n => draws > n, frozen);
    await page.evaluate(() => events["neuronest://audio-level"]({ payload: 0.8 }));
    await page.waitForTimeout(250);
    assert.equal(await count(), frozen + 1);
    await page.emulateMedia({ reducedMotion: "no-preference" });
    await page.waitForFunction(n => draws > n, frozen + 1);
    const visibility = (tab, hidden) => tab.evaluate(value => {
      Object.defineProperty(document, "hidden", { value, configurable: true });
      document.dispatchEvent(new Event("visibilitychange"));
    }, hidden);
    await visibility(page, true);
    const hiddenCount = await count();
    await page.waitForTimeout(350);
    assert.equal(await count(), hiddenCount);
    await visibility(page, false);
    await page.waitForFunction(n => draws > n, hiddenCount);
    await page.close();

    const dashboard = await mount(false);
    const samples = () => dashboard.evaluate(() => calls.filter(k => k === "get_live_metrics").length);
    assert.equal(await samples(), 0);
    await dashboard.evaluate(() => events["neuronest://navigate"]({payload: "performance"}));
    await dashboard.waitForFunction(() => calls.includes("get_live_metrics"));
    await visibility(dashboard, true);
    await dashboard.waitForTimeout(2700);
    assert.equal(await samples(), 1);
    await visibility(dashboard, false);
    assert.equal(await samples(), 2);
    await dashboard.evaluate(() => events["neuronest://navigate"]({payload: "home"}));
    await dashboard.waitForTimeout(2700);
    assert.equal(await samples(), 2);
    assert.deepEqual(errors, []);
    console.log("Assistant motion and dashboard polling passed");
  } finally {
    await browser.close();
  }
}
check().catch(error => { console.error(error); process.exitCode = 1; });
