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

function setup(handler, { holdConnection = false } = {}) {
  const fields = new Map([["entity", "rover-east"], ["x", "12.5"], ["z", "-1.5"]]);
  const makeElement = () => ({
    events: {}, addEventListener(name, action) { this.events[name] = action; },
    hidden: true, disabled: false, textContent: "",
    replaceChildren() {}, append() {},
  });
  const elements = new Map(["place", "fields", "open", "status", "reroute", "reroute-action", "command-status"]
    .map((id) => [id, makeElement()]));
  const form = elements.get("reroute");
  form.reportValidity = () => true;
  const window = makeElement();
  window.parent = {};
  const calls = [];
  const opened = [];
  let releaseConnection;
  let commandIds = 0;
  const context = vm.createContext({
    URL, window, FormData: class { get(name) { return fields.get(name); } },
    crypto: { randomUUID: () => "local-command-id-" + ++commandIds },
    document: { createElement: makeElement, getElementById: (id) => elements.get(id) },
    veoveoApp: {
      connect: async () => {
        if (holdConnection) await new Promise(resolve => { releaseConnection = resolve; });
      },
      tool: async (tool, args) => { calls.push([tool, { ...args }]); return handler(tool, args); },
      openLink: async (url) => opened.push(url),
    },
  });
  vm.runInContext(script, context);
  const message = (method, params) => window.events.message({
    source: window.parent, data: { jsonrpc: "2.0", method, params },
  });
  return { elements, calls, opened, message, open: () => elements.get("open").events.click(),
    settle: () => new Promise(resolve => setImmediate(resolve)), release: () => releaseConnection() };
}

test("tool results keep their explicit open actions", async () => {
  const app = setup((_tool, source) => link(source));
  await app.settle();
  app.message(resultName, { structuredContent: link({ recording }) });
  assert.equal(app.elements.get("open").textContent, "Replay in Earth");
  assert.equal(app.calls.length, 0);
  await app.open();
  const live = setup((_tool, source) => link(source));
  await live.settle();
  live.message(resultName, { structuredContent: link({ run }) });
  assert.equal(live.elements.get("open").textContent, "Follow in Earth");
  assert.equal(live.calls.length, 0);
  await live.open();
  assert.deepEqual(app.opened, [link({ recording }).url]);
  assert.deepEqual(live.opened, [link({ run }).url]);
  assert.equal(app.elements.get("fields").hidden, true);
});

test("initialization and valid tool input never call a tool or navigate", async () => {
  const app = setup(() => { throw new Error("Unexpected tool call"); }, { holdConnection: true });
  await app.settle();
  assert.equal(app.elements.get("open").hidden, true);
  app.message(argsName, { arguments: { run } });
  assert.equal(app.elements.get("place").textContent, "Live simulation");
  assert.equal(app.elements.get("open").hidden, true);
  assert.equal(app.elements.get("reroute").hidden, true);
  app.message(argsName, { arguments: { recording, tick: "0" } });
  app.message(argsName, { arguments: { recording, tick: 0 } });
  app.release();
  await app.settle();
  assert.equal(app.elements.get("open").hidden, true);
  assert.equal(app.elements.get("place").textContent, "Sim recording · tick 0");
  await app.open();
  app.message(resultName, { structuredContent: link({ recording, tick: 0 }) });
  assert.equal(app.elements.get("open").hidden, false);
  assert.deepEqual(app.opened, []);
  await app.open();
  assert.deepEqual(app.calls, []);
  assert.deepEqual(app.opened, [link({ recording, tick: 0 }).url]);
});

test("an empty App and invalid or superseded inputs cannot launch", async () => {
  const app = setup(() => { throw new Error("Unexpected tool call"); });
  await app.settle();
  await app.open();
  assert.equal(app.elements.get("open").hidden, true);
  for (const input of [{ recording, run }, { run, tick: "0" }, { recording, tick: -1 },
    { recording, tick: "4294967296" }, { recording: "https://example.invalid/" }]) {
    app.message(argsName, { arguments: input });
    app.message(resultName, { structuredContent: link({ recording, tick: 0 }) });
    await app.open();
    assert.equal(app.elements.get("open").hidden, true);
  }
  app.message(argsName, { arguments: { recording, tick: 0 } });
  app.message(argsName, { arguments: { recording, tick: 299 } });
  app.message(resultName, { structuredContent: link({ recording, tick: 0 }) });
  app.message(resultName, { structuredContent: { ...link({ recording, tick: 299 }), url: link({ recording, tick: 0 }).url } });
  await app.open();
  assert.deepEqual(app.opened, []);
  app.message(resultName, { structuredContent: link({ recording, tick: 299 }) });
  await app.open();
  assert.deepEqual(app.opened, [link({ recording, tick: 299 }).url]);
  assert.deepEqual(app.calls, []);
});

test("a prior live result cannot replace a newer map view", async () => {
  const app = setup(() => { throw new Error("Unexpected tool call"); });
  await app.settle();
  app.message(argsName, { arguments: { run } });
  app.message(resultName, { structuredContent: link({ run }) });
  assert.equal(app.elements.get("reroute").hidden, false);
  app.message(argsName, { arguments: { lat: "48", lon: "2" } });
  app.message(resultName, { structuredContent: link({ run }) });
  assert.equal(app.elements.get("reroute").hidden, true);
  await app.open();
  assert.deepEqual(app.opened, []);
  const url = origin + "/?lat=48&lon=2";
  app.message(resultName, { structuredContent: { app: "ui://earth/globe", url, view: mapView } });
  await app.open();
  assert.deepEqual(app.calls, []);
  assert.deepEqual(app.opened, [url]);
});

test("the live App reroute control sends exactly one validated command for a click or Enter", async () => {
  assert.match(html, /<button id="reroute-action" type="button">Reroute<\/button>/);
  let resolveMove;
  const app = setup((tool, args) => tool === "open_simulation" ? link(args) :
    new Promise((resolve) => { resolveMove = () => resolve({ ...args, effectiveTick: 24 }); }));
  await app.settle();
  const button = app.elements.get("reroute-action");
  const form = app.elements.get("reroute");
  assert.equal(form.events.submit, undefined);
  await button.events.click();
  assert.equal(app.calls.length, 0);
  app.message(resultName, { structuredContent: link({ run }) });
  assert.equal(form.hidden, false);
  form.reportValidity = () => false;
  await button.events.click();
  assert.equal(app.calls.length, 0);
  form.reportValidity = () => true;
  const first = button.events.click();
  await button.events.click();
  assert.equal(app.calls.length, 1, "a pending click must not send another move");
  assert.equal(button.disabled, true);
  const enter = { key: "Enter", preventDefault() { this.prevented = true; },
    target: { matches: (type) => type === "input" } };
  await form.events.keydown(enter);
  assert.equal(app.calls.length, 1, "pending Enter must not send another move");
  resolveMove();
  await first;
  assert.equal(button.disabled, false);
  assert.match(app.elements.get("command-status").textContent, /tick 24/);
  await form.events.keydown({ ...enter, repeat: true });
  assert.equal(app.calls.length, 1);
  const second = form.events.keydown(enter);
  assert.equal(enter.prevented, true);
  assert.equal(app.calls.length, 2);
  assert.notEqual(app.calls[0][1].commandId, app.calls[1][1].commandId);
  for (const [tool, request] of app.calls) {
    assert.equal(tool, "reroute_simulation");
    assert.equal(request.run, run);
    assert.equal(request.entity, "rover-east");
    assert.deepEqual(Array.from(request.destinationXzM), [12.5, -1.5]);
  }
  resolveMove();
  await second;
});

test("an ordinary denial leaves the live view open and a replay selection disables reroute", async () => {
  let attempts = 0;
  const app = setup((tool, args) => {
    if (tool === "open_simulation") return link(args);
    if (++attempts === 1) throw new Error("Rerouting requires control access.");
    return { ...args, effectiveTick: 31 };
  });
  await app.settle();
  app.message(resultName, { structuredContent: link({ run }) });
  const button = app.elements.get("reroute-action");
  await button.events.click();
  assert.equal(app.elements.get("reroute").hidden, false);
  assert.match(app.elements.get("command-status").textContent, /requires control access/);
  await button.events.click();
  const writes = app.calls.filter(([tool]) => tool === "reroute_simulation");
  assert.equal(writes[1][1].commandId, writes[0][1].commandId);
  assert.match(app.elements.get("command-status").textContent, /tick 31/);
  await app.message(argsName, { arguments: { recording } });
  await button.events.click();
  assert.equal(app.elements.get("reroute").hidden, true);
  assert.equal(attempts, 2);
});
