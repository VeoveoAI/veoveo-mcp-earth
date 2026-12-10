import assert from "node:assert/strict";
import fs from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const html = fs.readFileSync(new URL("../assets/globe.html", import.meta.url), "utf8");
const script = html.split("/*APP_SCRIPT*/")[1].split("</script>")[0];
const recording = "01234567-89ab-cdef-0123-456789abcdef";
const run = "01234567-89ab-cdef-0123-456789abcdee";
const origin = "https://earth.apps.hub.example";
const argsName = "ui/notifications/tool-input";
const resultName = "ui/notifications/tool-result";
const mapView = { lat: 48, lon: 2, heading: 0, pitch: -45, range: 1000 };

function link(source) {
  return { source, app: "ui://earth/globe", url: origin + "/?" + new URLSearchParams(source) };
}

function setup(handler) {
  const makeElement = () => ({
    events: {}, addEventListener(name, action) { this.events[name] = action; },
    hidden: true, disabled: false, textContent: "",
    replaceChildren() {}, append() {},
  });
  const elements = new Map(["place", "fields", "open", "status", "reroute", "command-status"]
    .map((id) => [id, makeElement()]));
  elements.get("reroute").querySelector = () => elements.get("open");
  const window = makeElement();
  window.parent = {};
  const calls = [];
  const opened = [];
  const context = vm.createContext({
    URL, window, document: { createElement: makeElement, getElementById: (id) => elements.get(id) },
    veoveoApp: {
      connect: async () => {},
      tool: async (tool, args) => { calls.push([tool, { ...args }]); return handler(tool, args); },
      openLink: async (url) => opened.push(url),
    },
  });
  vm.runInContext(script, context);
  const message = (method, params) => window.events.message({
    source: window.parent, data: { jsonrpc: "2.0", method, params },
  });
  return { elements, calls, opened, message, open: () => elements.get("open").events.click() };
}

test("the actual App click handler calls open_simulation for replay and live", async () => {
  const app = setup((_tool, source) => link(source));
  app.message(argsName, { arguments: { recording } });
  assert.equal(app.elements.get("open").textContent, "Replay in Earth");
  await app.open();
  app.message(argsName, { arguments: { run } });
  assert.equal(app.elements.get("open").textContent, "Follow in Earth");
  await app.open();
  assert.deepEqual(app.calls, [["open_simulation", { recording }], ["open_simulation", { run }]]);
  assert.deepEqual(app.opened, [link({ recording }).url, link({ run }).url]);
  assert.equal(app.elements.get("fields").hidden, true);
});

test("invalid IDs and a wrong returned selection cannot navigate", async () => {
  const app = setup(() => link({ run }));
  app.message(argsName, { arguments: { recording, run } });
  await app.open();
  app.message(argsName, { arguments: { recording: "https://example.invalid/" } });
  await app.open();
  assert.deepEqual(app.calls, []);
  app.message(argsName, { arguments: { recording } });
  await app.open();
  assert.deepEqual(app.opened, []);
  assert.match(app.elements.get("status").textContent, /current selection/);
});

test("a recording tick survives the normal App bridge, including zero", async () => {
  const app = setup((_tool, source) => link(source));
  for (const input of [{ recording, tick: "0" }, { recording, tick: 299 }]) {
    app.message(argsName, { arguments: input });
    await app.open();
  }
  assert.deepEqual(app.calls, [
    ["open_simulation", { recording, tick: 0 }], ["open_simulation", { recording, tick: 299 }],
  ]);
  assert.deepEqual(app.opened, [link({ recording, tick: 0 }).url, link({ recording, tick: 299 }).url]);
  for (const input of [{ run, tick: "0" }, { recording, tick: -1 }, { recording, tick: "4294967296" }]) {
    app.message(argsName, { arguments: input });
    await app.open();
  }
  assert.equal(app.calls.length, 2);
  const mismatched = setup(() => ({ ...link({ recording, tick: 299 }), url: link({ recording, tick: 0 }).url }));
  mismatched.message(argsName, { arguments: { recording, tick: "299" } });
  await mismatched.open();
  assert.deepEqual(mismatched.opened, []);
  assert.match(mismatched.elements.get("status").textContent, /current selection/);
});

test("a prior live result and pending open cannot replace a newer map selection", async () => {
  let finish;
  const app = setup((tool) => tool === "open_simulation"
    ? new Promise((resolve) => { finish = resolve; })
    : { url: origin + "/?lat=48&lon=2", view: mapView });
  app.message(argsName, { arguments: { run } });
  app.message(resultName, { structuredContent: link({ run }) });
  assert.equal(app.elements.get("reroute").hidden, false);
  const old = app.open();
  app.message(argsName, { arguments: { lat: "48", lon: "2" } });
  app.message(resultName, { structuredContent: link({ run }) });
  finish(link({ run }));
  await old;
  assert.equal(app.elements.get("reroute").hidden, true);
  assert.deepEqual(app.opened, []);
  await app.open();
  assert.equal(app.calls.at(-1)[0], "open_view");
  assert.deepEqual(app.opened, [origin + "/?lat=48&lon=2"]);
});
