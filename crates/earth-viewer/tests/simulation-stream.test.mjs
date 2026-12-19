import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { prepareSimulation } from "../web/simulation.js";

const run = "01234567-89ab-cdef-0123-456789abcdef";
const other = "01234567-89ab-cdef-0123-456789abcdee";

test("terrain failure reports the geographic view unavailable and hides the simulation controls", async () => {
  const page = await readFile(new URL("../web/index.html", import.meta.url), "utf8");
  const report = await readFile(new URL("../src/shell.rs", import.meta.url), "utf8");
  assert.match(report, /EarthStatus::Failed => \{\s*page::set_state\("terrain-unavailable"\)/);
  assert.match(page, /body\[data-state="terrain-unavailable"\] #simulation\s*\{\s*display: none;\s*\}/);
  assert.match(page, /body\[data-state="terrain-unavailable"\] #loading \.terrain\s*\{\s*display: inline;\s*\}/);
  assert.match(page, /<div id="loading" role="status">.*<span class="terrain">Map terrain is unavailable\./);
});

test("simulation groups route visibility and depth separately from transport controls", async () => {
  const page = await readFile(new URL("../web/index.html", import.meta.url), "utf8");
  const transport = /<div id="simulation-controls" hidden>([\s\S]*?)<\/div>/.exec(page)?.[1];
  const display = /<div id="simulation-display" role="group" aria-label="Simulation display" hidden>([\s\S]*?)<\/div>/.exec(page)?.[1];
  assert.match(transport, /id="simulation-seek"/);
  assert.doesNotMatch(transport, /simulation-show-routes|simulation-through-terrain/);
  assert.match(display, /<label[^>]*><input id="simulation-show-routes" type="checkbox"> Show routes<\/label>/);
  assert.match(display, /<input id="simulation-through-terrain" type="checkbox"> Show through terrain/);
  assert.match(display, /<label>Camera <select id="simulation-camera" disabled>/);
  assert.match(display, /<option value="all">All vehicles<\/option>/);
  assert.match(page, /<label id="simulation-depth"[^>]*><input id="simulation-through-terrain" type="checkbox"> Show through terrain<\/label>/);
  assert.match(page, /body\[data-state="ready"\]\[data-tiles="refining"\] #simulation-terrain\s*\{\s*display: block/);
  assert.match(page, /<p id="simulation-terrain" role="status">Refining map terrain…<\/p>/);
});

test("Next event starts hidden, follows admitted recording or live window and uses typed event labels", async () => {
  const page = await readFile(new URL("../web/index.html", import.meta.url), "utf8");
  const viewer = await readFile(new URL("../src/simulation.rs", import.meta.url), "utf8");
  const window = await readFile(new URL("../src/simulation_window.rs", import.meta.url), "utf8");
  assert.match(page, /<button id="simulation-event" type="button" hidden>Next event<\/button>/);
  assert.match(viewer,/show_event_control\(!replay\.observations\.is_empty\(\)\)/);
  assert.match(viewer,/next_event_tick\(\s*event_ticks,\s*tick,\s*first\.\.=newest\)\.is_some\(\)/);
  assert.match(viewer,/event_status\(\s*&replay\.meaning\(\)\.label/);
  assert.match(window,/No qualifying events/);
});

test("held link clearances pair both surfaces under one hidden, labelled inspector group", async () => {
  const page = await readFile(new URL("../web/index.html", import.meta.url), "utf8");
  assert.match(page, /<section id="simulation" aria-label="Simulation view" tabindex="0" hidden>/);
  assert.match(page, /#simulation:has\(#simulation-inspection\[open\]\)\s*\{[^}]*overflow-y:\s*auto/);
  assert.match(page, /@media \(max-width: 30rem\)\s*\{\s*#simulation-inspection-actions\s*\{\s*grid-template-columns: minmax\(0, 1fr\);/);
  const inspector = /<details id="simulation-inspection" hidden>([\s\S]*?)<\/details>/.exec(page)?.[1];
  assert.match(inspector, /<summary>Inspect vehicle<\/summary>/);
  assert.match(inspector, /<label for="simulation-inspection-link">Vehicle link<\/label>\s*<select id="simulation-inspection-link"><\/select>/);
  assert.match(inspector, /<button id="simulation-inspection-refresh" type="button">Refresh terrain sample<\/button>/);
  assert.match(inspector, /<p id="simulation-inspection-status" role="status">Sampling link…<\/p>/);
  const values = /<div id="simulation-inspection-values" hidden data-pending>([\s\S]*)/.exec(inspector)?.[1];
  assert.match(values, /<\/table>[\s\S]*<dl>[\s\S]*id="simulation-inspection-position"[\s\S]*id="simulation-inspection-rotation"/);
  assert.match(values, /<table aria-describedby="simulation-inspection-clearance-help">/);
  assert.match(values, /<caption>Lowest-point clearance<\/caption>/);
  assert.match(values, /<th scope="col">Sim ground<\/th><th scope="col">Earth tile<\/th>/);
  assert.match(values, /<th scope="row">Visible mesh<\/th>\s*<td id="simulation-inspection-visual-ground"><\/td>\s*<td id="simulation-inspection-visual"><\/td>/);
  assert.match(values, /<th scope="row">Collider<\/th>\s*<td id="simulation-inspection-collider-ground"><\/td>\s*<td id="simulation-inspection-collider"><\/td>/);
  assert.match(values, /id="simulation-inspection-clearance-help">Positive is above the surface\. Negative is below it\./);
  assert.match(page, /#simulation-inspection-values\[hidden\]\[data-pending\]\s*\{\s*display: block; visibility: hidden;/);
});

for (const allowed of [true, false]) {
  test(`the ${allowed ? "readable" : "refused"} replay scopes the inspector to the recording`, async (t) => {
    const attributes = new Set();
    const ids = new Map();
    const element = (id) => {
      if (!ids.has(id)) ids.set(id, Object.assign(new EventTarget(), {
        hidden: true, open: false, textContent: "",
        matches() { return false; },
        contains() { return false; },
        setAttribute(name) { attributes.add(`${id}/${name}`); },
      }));
      return ids.get(id);
    };
    const browser = new EventTarget();
    const globals = {
      window: browser,
      document: { getElementById: element },
      location: { search: `?recording=${run}&tick=0` },
      fetch: async (path, init) => {
        assert.equal(path, `/simulation/recordings/${run}?tick=0`);
        assert.equal(init.cache, "no-store");
        return {ok: allowed, status: allowed ? 200 : 403, text: async () => "fixture recording"};
      },
    };
    for (const [name, value] of Object.entries(globals)) {
      const original = Object.getOwnPropertyDescriptor(globalThis, name);
      Object.defineProperty(globalThis, name, { configurable: true, value });
      t.after(() => original ? Object.defineProperty(globalThis, name, original) : delete globalThis[name]);
    }
    const panel = element("simulation-inspection");
    const refresh = element("simulation-inspection-refresh");
    const pendingKey = "simulation-inspection-values/data-pending";
    const inspectionStatus = element("simulation-inspection-status");
    const values = element("simulation-inspection-values");
    const play = element("simulation-play");
    if (!allowed) {
      await assert.rejects(prepareSimulation(), /could not be opened/);
      assert.equal(panel.hidden, true);
      refresh.dispatchEvent(new Event("click"));
      assert.equal(attributes.size, 0);
      assert.equal(browser.earthSimulationData, undefined);
      return;
    }
    await prepareSimulation();
    assert.equal(panel.hidden, true, "only the typed viewer exposes its admitted links");
    assert.equal(browser.earthSimulationInitialTick, "0");
    const routes = element("simulation-show-routes");
    const depth = element("simulation-through-terrain");
    const display = element("simulation-display");
    const camera = element("simulation-camera");
    camera.value = "1";
    camera.disabled = true;
    camera.dispatchEvent(new Event("change"));
    assert.equal(browser.earthSimulationCameraCommand, undefined);
    display.hidden = false;
    camera.disabled = false;
    routes.checked = true;
    depth.checked = false;
    values.hidden = false;
    camera.dispatchEvent(new Event("change"));
    assert.equal(browser.earthSimulationCameraCommand, "1");
    assert.equal(values.hidden, false, "changing camera focus preserves the held readings");
    routes.dispatchEvent(new Event("change"));
    assert.equal(browser.earthSimulationCommand, undefined);
    assert.equal(browser.earthSimulationInitialTick, "0");
    assert.equal(depth.checked, false);
    assert.equal(routes.checked, true);
    assert.equal(location.search, `?recording=${run}&tick=0`);
    panel.open = true;
    const settled = () => {
      values.hidden = false;
      attributes.delete(pendingKey);
      inspectionStatus.textContent = "Held at tick 0";
    };
    const pending = () => {
      assert.equal(values.hidden, true);
      assert.equal(attributes.has(pendingKey), true);
      assert.equal(inspectionStatus.textContent, "Sampling link…");
    };
    panel.dispatchEvent(new Event("toggle"));
    pending();
    for (const [id, event] of [["link", "change"], ["refresh", "click"]]) {
      settled();
      element(`simulation-inspection-${id}`).dispatchEvent(new Event(event));
      pending();
      assert.equal(browser.earthSimulationCommand, undefined);
    }
    for (const [id, event, command] of [
      ["simulation-event", "click", "event"],
      ["simulation-seek", "input", "seek:15"],
    ]) {
      settled();
      element(id).value = "15";
      if (id==="simulation-event") {element(id).hidden=true;browser.earthSimulationCommand=undefined;element(id).dispatchEvent(new Event(event));assert.equal(browser.earthSimulationCommand,undefined);element(id).hidden=false;}
      element(id).dispatchEvent(new Event(event));
      pending();
      assert.equal(browser.earthSimulationCommand, command);
    }
    play.dispatchEvent(new Event("click"));
    assert.equal(browser.earthSimulationCommand, "play");
    pending();

    settled();
    panel.open = false;
    panel.dispatchEvent(new Event("toggle"));
    pending();
    panel.open = true;
    panel.dispatchEvent(new Event("toggle"));
    pending();
  });
}

async function open(t, initial = {}) {
  const select = {
    value: "",
    replaceChildren(...options) { this.value = options[0]?.value ?? ""; },
  };
  const button = { disabled: false }; // The HTML button starts enabled inside a hidden form.
  const form = Object.assign(new EventTarget(), {
    hidden: true,
    elements: { namedItem: () => select },
    querySelector: () => button,
    reportValidity: () => true,
  });
  const controls = { hidden: true };
  const display = { hidden: true };
  const routes = Object.assign(new EventTarget(), { checked: false });
  const camera = Object.assign(new EventTarget(), { value: "all", disabled: true });
  const status = {};
  const controlStatus = { hidden: true, textContent: "" };
  const destination = { x: "1", z: "2" };
  const panel = Object.assign(new EventTarget(), {
    hovered: false,
    matches(selector) { return selector === ":hover" && this.hovered; },
    contains(element) { return element != null && [...elements.values()].includes(element); },
  });
  const elements = new Map([
    ["simulation", panel],
    ["simulation-status", status],
    ["simulation-controls", controls],
    ["simulation-display", display],
    ["simulation-show-routes", routes],
    ["simulation-camera", camera],
    ["simulation-reroute", form],
    ["simulation-control-status", controlStatus],
    ["simulation-play", new EventTarget()],
    ["simulation-seek", new EventTarget()],
    ["simulation-event", new EventTarget()],
  ]);
  let stream;
  class Stream extends EventTarget {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSED = 2;

    constructor() {
      super();
      this.readyState = Stream.OPEN;
      stream = this;
    }

    close() { this.readyState = Stream.CLOSED; }
    fail(state) {
      this.readyState = state;
      this.onerror();
    }

    message(data) {
      this.onmessage({ data: JSON.stringify(data) });
    }
  }
  const browser = new EventTarget();
  const document = { activeElement: null, getElementById: (id) => elements.get(id) };
  const globals = {
    window: browser,
    document,
    location: { search: `?run=${run}` },
    EventSource: Stream,
    FormData: class {
      get(name) { return name === "entity" ? select.value : destination[name]; }
    },
    Option: class {
      constructor(_text, value) { this.value = value; }
    },
  };
  const originals = Object.entries(globals).map(([key, value]) => {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    return [key, descriptor];
  });
  t.after(() => {
    browser.dispatchEvent(new Event("pagehide"));
    for (const [key, descriptor] of originals) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  });
  const ready = prepareSimulation();
  const frame = (tick, invocation = run, extra = {}) => {
    stream.message({
      run: invocation, state: "advancing", geographicAnchor: { latitude: 4 },
      lastTick: tick, frames: [{ tick }], meaning:{eventType:"https://veoveo.ai/vocab/StationInspection",label:"Station inspection",definition:"sha384:"+"a".repeat(96),interpretation:"sha384:"+"b".repeat(96)}, vehicles: [{ entity: "cart", observedTick: null }],
      ...extra,
    });
  };
  frame(10, run, initial);
  await ready;
  return { browser, stream, controls, display, routes, camera, status, controlStatus, destination, form, button, frame, Stream, panel, document };
}

test("live vehicle focus and automatic overview leave transport and reroute state alone", async (t) => {
  const { browser, display, camera, controls, frame, form, routes } = await open(t);
  const choose = (value) => {
    camera.value = value;
    camera.dispatchEvent(new Event("change"));
  };
  choose("0");
  assert.equal(browser.earthSimulationCameraCommand, undefined);
  browser.earthSimulationAccepted(run, 10, true);
  display.hidden = false; // The admitted frame makes the typed viewer's camera control available.
  camera.disabled = false;
  routes.checked = true;
  browser.earthSimulationCommand = "seek:8";
  const rerouteHidden = form.hidden;
  choose("0");
  assert.equal(browser.earthSimulationCameraCommand, "0");
  frame(11);
  browser.earthSimulationAccepted(run, 11, true);
  assert.equal(camera.value, "0");
  choose("all");
  assert.equal(browser.earthSimulationCameraCommand, "all");
  choose("free");
  assert.equal(browser.earthSimulationCameraCommand, "free");
  choose("other-runs/rover");
  assert.equal(browser.earthSimulationCameraCommand, "free");
  assert.equal(browser.earthSimulationCommand, "seek:8");
  assert.equal(controls.hidden, false);
  assert.equal(form.hidden, rerouteHidden);
  assert.equal(routes.checked, true);
  assert.equal(location.search, `?run=${run}`);
});

test("a focused simulation control reserves keys while the canvas can still zoom", async (t) => {
  const { browser, panel, document } = await open(t);
  const captured = () => [browser.earthSimulationPointerCaptured, browser.earthSimulationKeyboardCaptured];
  assert.deepEqual(captured(), [false, false]);
  panel.hovered = true;
  panel.dispatchEvent(new Event("pointerenter"));
  assert.deepEqual(captured(), [true, false]);

  for (const id of ["simulation-play", "simulation-seek", "simulation-camera", "simulation-reroute"]) {
    document.activeElement = document.getElementById(id);
    panel.dispatchEvent(new Event("focusin"));
    await Promise.resolve();
    assert.deepEqual(captured(), [true, true], id);
    panel.hovered = false;
    panel.dispatchEvent(new Event("pointerleave"));
    assert.deepEqual(captured(), [false, true], id);
    if (id === "simulation-seek") {
      const slider = document.activeElement;
      const key = Object.assign(new Event("keydown", { cancelable: true }), { key: "ArrowRight" });
      assert.equal(slider.dispatchEvent(key), true);
      slider.value = "8";
      slider.dispatchEvent(new Event("input"));
      assert.equal(browser.earthSimulationCommand, "seek:8");
    }
    panel.hovered = true;
    panel.dispatchEvent(new Event("pointerenter"));
  }
  panel.hovered = false;
  panel.dispatchEvent(new Event("pointerleave"));
  assert.equal(document.activeElement, document.getElementById("simulation-reroute"));
  document.activeElement = null;
  panel.dispatchEvent(new Event("focusout"));
  await Promise.resolve();
  assert.deepEqual(captured(), [false, false]);
});

test("panel gestures retain the pointer outside the panel and recover from missed releases", async (t) => {
  const { browser, panel, document } = await open(t);
  const fire = (target, type, pointerId, buttons = 1) =>
    target.dispatchEvent(Object.assign(new Event(type), { pointerId, buttons }));
  const captured = () => [browser.earthSimulationPointerCaptured, browser.earthSimulationKeyboardCaptured];

  document.activeElement = document.getElementById("simulation-seek");
  panel.hovered = true;
  fire(panel, "pointerdown", 7);
  fire(panel, "gotpointercapture", 8);
  panel.hovered = false;
  panel.dispatchEvent(new Event("pointerleave"));
  assert.deepEqual(captured(), [true, true]);

  fire(browser, "pointerup", 7);
  assert.deepEqual(captured(), [true, true]);
  fire(browser, "pointercancel", 8);
  assert.deepEqual(captured(), [false, true]);

  fire(panel, "pointerdown", 9);
  assert.deepEqual(captured(), [true, true]);
  fire(browser, "pointermove", 9);
  assert.deepEqual(captured(), [true, true]);
  fire(browser, "pointermove", 9, 0);
  assert.deepEqual(captured(), [false, true]);

  fire(panel, "pointerdown", 10);
  browser.dispatchEvent(new Event("blur"));
  assert.deepEqual(captured(), [false, true]);
});

test("reconnecting retires controls until the typed viewer accepts a new same-run frame", async (t) => {
  const { browser, stream, controls, display, routes, status, form, button, frame, Stream } = await open(t);
  assert.equal(controls.hidden, true);
  browser.earthSimulationAccepted(other, 10, true);
  assert.equal(form.hidden, true);
  browser.earthSimulationAccepted(run, 10, true);
  assert.equal(controls.hidden, false);
  assert.equal(button.disabled, false);
  display.hidden = false; // The typed viewer has rendered the first admitted frame.

  browser.earthSimulationCommand = "seek:9";
  stream.fail(Stream.CONNECTING);
  assert.equal(browser.earthSimulationReconnecting, true);
  assert.match(status.textContent, /Reconnecting/);
  assert.equal(browser.earthSimulationData, undefined);
  assert.equal(browser.earthSimulationCommand, undefined);
  assert.equal(controls.hidden, true);
  assert.equal(form.hidden, true);
  assert.equal(button.disabled, true);
  assert.equal(display.hidden, false);
  routes.checked = true;
  routes.dispatchEvent(new Event("change"));
  assert.equal(browser.earthSimulationCommand, undefined);

  stream.readyState = Stream.OPEN;
  frame(11, other);
  frame(9);
  stream.onmessage({ data: "malformed" });
  browser.earthSimulationAccepted(run, 9, true);
  assert.equal(browser.earthSimulationReconnecting, true);
  assert.equal(form.hidden, true);

  frame(11);
  assert.equal(form.hidden, true);
  browser.earthSimulationAccepted(run, 11, true);
  assert.equal(browser.earthSimulationReconnecting, false);
  assert.equal(controls.hidden, false);
  assert.equal(form.hidden, false);
  assert.equal(button.disabled, false);
  assert.equal(routes.checked, true);
});

test("a disconnect during Wasm startup keeps a private bootstrap without confirming stale controls", async (t) => {
  const { browser, stream, controls, status, form, frame, Stream } = await open(t);
  // prepareSimulation has resolved. Wasm has not called from_page yet.
  stream.fail(Stream.CONNECTING);
  assert.equal(browser.earthSimulationData, undefined);
  assert.equal(JSON.parse(browser.earthSimulationBootstrap).lastTick, 10);
  assert.equal(browser.earthSimulationReconnecting, true);
  browser.earthSimulationAccepted(run, 10, true);
  assert.match(status.textContent, /Reconnecting/);
  assert.equal(controls.hidden, true);
  assert.equal(form.hidden, true);

  stream.readyState = Stream.OPEN;
  frame(11);
  assert.equal(controls.hidden, true);
  browser.earthSimulationAccepted(run, 11, true);
  assert.equal(controls.hidden, false);
  assert.equal(browser.earthSimulationReconnecting, false);
  assert.equal(browser.earthSimulationBootstrap, undefined);
});

test("the live stream stays available after the typed viewer rejects its first snapshot", async (t) => {
  const { browser, stream, controls, form, frame, Stream } = await open(t, {
    frames: [{ tick: 10, poses: [] }],
  });
  // The viewer took the first snapshot and rejected its incomplete root table.
  browser.earthSimulationData = undefined;
  browser.earthSimulationBootstrap = undefined;
  assert.equal(browser.earthSimulationMode, "live");
  assert.equal(controls.hidden, true);
  assert.equal(form.hidden, true);

  frame(11);
  assert.equal(stream.readyState, Stream.OPEN);
  assert.equal(JSON.parse(browser.earthSimulationData).lastTick, 11);
  assert.equal(controls.hidden, true);
  browser.earthSimulationAccepted(run, 11, true);
  assert.equal(controls.hidden, false);
  assert.equal(form.hidden, false);
});

test("a typed-confirmed local run closes Earth follow with a specific explanation", async (t) => {
  const { browser, stream, controls, status, form, frame, Stream } = await open(t, {
    geographicAnchor: null,
  });
  assert.match(status.textContent, /Waiting/);
  assert.equal(controls.hidden, true);
  browser.earthSimulationAccepted(other, 10, false);
  browser.earthSimulationAccepted(run, 10, true);
  assert.equal(stream.readyState, Stream.OPEN);

  frame(11, run, { state: "waiting", geographicAnchor: null, frames: [] });
  assert.equal(JSON.parse(browser.earthSimulationData).lastTick, 10);
  assert.equal(stream.readyState, Stream.OPEN);
  browser.earthSimulationAccepted(run, 10, false);
  assert.equal(stream.readyState, Stream.CLOSED);
  assert.match(status.textContent, /local metres.*local Bevy viewer/);
  assert.equal(browser.earthSimulationUnavailable, true);
  assert.equal(browser.earthSimulationData, undefined);
  assert.equal(controls.hidden, true);
  assert.equal(form.hidden, true);
});

test("permanent refusal during Wasm startup purges the bootstrap as well as the live frame", async (t) => {
  const { browser, stream, controls, Stream } = await open(t);
  stream.fail(Stream.CONNECTING);
  assert.ok(browser.earthSimulationBootstrap);
  stream.fail(Stream.CLOSED);
  assert.equal(browser.earthSimulationData, undefined);
  assert.equal(browser.earthSimulationBootstrap, undefined);
  assert.equal(browser.earthSimulationUnavailable, true);
  assert.equal(controls.hidden, true);
});

for (const failure of ["closed", "unavailable"]) {
  test(`${failure} stream permanently clears commands and live data`, async (t) => {
    const { browser, stream, controls, status, form, button, frame, Stream } = await open(t);
    browser.earthSimulationAccepted(run, 10, true);
    frame(11);
    browser.earthSimulationCommand = "play";
    if (failure === "closed") stream.fail(Stream.CLOSED);
    else stream.dispatchEvent(new Event("unavailable"));
    assert.equal(browser.earthSimulationUnavailable, true);
    assert.equal(browser.earthSimulationData, undefined);
    assert.equal(browser.earthSimulationCommand, undefined);
    assert.equal(controls.hidden, true);
    assert.equal(form.hidden, true);
    assert.equal(button.disabled, true);
    assert.match(status.textContent, /unavailable/);
    frame(12);
    assert.equal(browser.earthSimulationAccepted, undefined);
    assert.equal(browser.earthSimulationData, undefined);
  });
}

test("an intentional stopped update preserves playback but ends live control", async (t) => {
  const { browser, stream, controls, form, button, status, Stream } = await open(t);
  browser.earthSimulationAccepted(run, 10, true);
  stream.fail(Stream.CONNECTING);
  stream.message({ run, state: "stopped" });
  stream.fail(Stream.CLOSED);
  assert.equal(browser.earthSimulationUnavailable, undefined);
  assert.equal(browser.earthSimulationReconnecting, false);
  assert.equal(JSON.parse(browser.earthSimulationFinal).state, "stopped");
  assert.equal(controls.hidden, true);
  browser.earthSimulationFinished(run, "observed");
  assert.equal(browser.earthSimulationFinal, undefined);
  assert.match(status.textContent, /No final observation window/);
  assert.equal(controls.hidden, false);
  assert.equal(form.hidden, true);
  assert.equal(button.disabled, true);
});

test("Earth can open directly on the validated final poses of a stopped run", async (t) => {
  const { browser, stream, controls, form, frame, status, Stream } = await open(t, {
    state: "stopped", lastTick: 417, frames: [{ tick: 417 }],
    vehicles: [{ entity: "cart", observedTick: 417 }],
  });
  assert.equal(stream.readyState, Stream.CLOSED);
  assert.equal(browser.earthSimulationRun, run);
  assert.equal(JSON.parse(browser.earthSimulationFinal).vehicles[0].observedTick, 417);
  assert.equal(JSON.parse(browser.earthSimulationFinal).meaning.label,"Station inspection");
  assert.equal(controls.hidden, true);
  stream.fail(Stream.CONNECTING);
  frame(418);
  assert.equal(browser.earthSimulationData, undefined);
  browser.earthSimulationFinished(other, "recorded");
  assert.equal(controls.hidden, true);
  browser.earthSimulationFinished(run, "recorded");
  assert.equal(browser.earthSimulationFinal, undefined);
  assert.equal(controls.hidden, false);
  assert.equal(form.hidden, true);
  assert.match(status.textContent, /recorded observations/);
});

test("the terminal window queues separately from live bootstrap during viewer startup", async (t) => {
  const { browser, stream, controls, form, frame, Stream } = await open(t);
  stream.fail(Stream.CONNECTING);
  frame(417, run, { state: "stopped" });
  assert.equal(JSON.parse(browser.earthSimulationBootstrap).lastTick, 10);
  assert.equal(JSON.parse(browser.earthSimulationFinal).lastTick, 417);
  assert.equal(controls.hidden, true);
  assert.equal(form.hidden, true);
  browser.earthSimulationFinished(run, "refused");
  assert.equal(browser.earthSimulationUnavailable, true);
  assert.equal(browser.earthSimulationData, undefined);
  assert.equal(browser.earthSimulationBootstrap, undefined);
  assert.equal(browser.earthSimulationFinal, undefined);
  assert.equal(controls.hidden, true);
});

test("a first empty stop does not claim a recorded frame or enable controls", async (t) => {
  const { browser, controls, form, status } = await open(t, {
    state: "stopped", frames: [], vehicles: [], lastTick: null,
  });
  browser.earthSimulationFinished(run, "empty");
  assert.equal(browser.earthSimulationMode, undefined);
  assert.match(status.textContent, /No final observation window/);
  assert.equal(controls.hidden, true);
  assert.equal(form.hidden, true);
});

test("a reconnect never dispatches a pending command but an explicit retry retains its ID", async (t) => {
  const { browser, stream, form, button, frame, Stream } = await open(t);
  browser.earthSimulationAccepted(run, 10, true);
  let fail;
  const first = new Promise((_resolve, reject) => { fail = reject; });
  const requests = [];
  t.mock.method(globalThis, "fetch", (_address, options) => {
    const request = JSON.parse(options.body);
    requests.push(request);
    if (requests.length === 1) return first;
    return Promise.resolve({
      ok: true,
      json: () => Promise.resolve(matchingReceipt(request,12)),
    });
  });
  const submit = () => form.dispatchEvent(new Event("submit", { cancelable: true }));
  submit();
  assert.equal(requests.length, 1);
  stream.fail(Stream.CONNECTING);
  fail(new Error("connection lost"));
  await first.catch(() => {});
  assert.equal(button.disabled, true);
  submit();
  frame(11);
  browser.earthSimulationAccepted(run, 11, true);
  assert.equal(requests.length, 1);
  submit();
  assert.equal(requests.length, 2);
  assert.deepEqual(requests[0], requests[1]);
});

function matchingReceipt(request,effectiveTick){return {...request,origin:"caller",sourcePoint:"run-"+"a".repeat(32)+":3",requestedTick:effectiveTick-1,effectiveTick};}
function reroutePosts(t, form) {
  const requests = [];
  const responses = [];
  t.mock.method(globalThis, "fetch", (address, options) => {
    requests.push({ address, method: options.method, request: JSON.parse(options.body) });
    return new Promise((resolve) => responses.push(resolve));
  });
  return {
    requests,
    submit: () => form.dispatchEvent(new Event("submit", { cancelable: true })),
    async reply(index, response) {
      responses[index](response);
      await new Promise(setImmediate);
    },
    receipt(index, effectiveTick) {
      return { ok: true, status: 200, json: async () => matchingReceipt(requests[index].request,effectiveTick) };
    },
  };
}

const controlRefused = "Rerouting requires control access to this run. You can keep watching.";

test("the hidden form cannot submit before Bevy acceptance or without an eligible rover", async (t) => {
  const { browser, form, button, frame } = await open(t);
  const post = reroutePosts(t, form);
  assert.equal(form.hidden, true);
  assert.equal(button.disabled, false);
  post.submit();
  assert.equal(post.requests.length, 0);

  frame(11, run, { vehicles: [{ entity: "cart", observedTick: 11 }] });
  browser.earthSimulationAccepted(run, 11, true);
  assert.equal(form.hidden, true);
  assert.equal(button.disabled, true);
  button.disabled = false;
  post.submit();
  assert.equal(post.requests.length, 0);
});

for (const hadControl of [false, true]) {
  test(`HTTP 403 closes rerouting for the stream ${hadControl ? "after a confirmed command" : "on the first request"}`, async (t) => {
    const { browser, stream, controls, controlStatus, form, button, frame, Stream, document } = await open(t);
    browser.earthSimulationAccepted(run, 10, true);
    const post = reroutePosts(t, form);
    if (hadControl) {
      post.submit();
      await post.reply(0, post.receipt(0, 11));
      assert.equal(controlStatus.textContent, "Rerouted cart at tick 11.");
      assert.equal(button.disabled, false);
    }
    const refused = Number(hadControl);
    post.submit();
    assert.equal(post.requests[refused].address, `/simulation/runs/${run}`);
    assert.equal(post.requests[refused].method, "POST");
    if (hadControl) assert.notEqual(post.requests[0].request.commandId, post.requests[1].request.commandId);

    frame(11);
    browser.earthSimulationAccepted(run, 11, true);
    assert.equal(button.disabled, true, "an advancing frame leaves an outstanding request busy");
    let bodyReads = 0;
    await post.reply(refused, { ok: false, status: 403, text() { bodyReads++; return "provider detail"; } });
    assert.equal(bodyReads, 0);
    assert.equal(controlStatus.hidden, false);
    assert.equal(controlStatus.textContent, controlRefused);

    frame(12, run, { vehicles: [{ entity: "other", observedTick: null }, { entity: "cart", observedTick: null }] });
    browser.earthSimulationAccepted(run, 12, true);
    assert.equal(stream.readyState, Stream.OPEN);
    assert.equal(JSON.parse(browser.earthSimulationData).lastTick, 12);
    assert.equal(controls.hidden, false);
    document.getElementById("simulation-play").dispatchEvent(new Event("click"));
    assert.equal(browser.earthSimulationCommand, "play");
    assert.equal(form.hidden, true);
    assert.equal(button.disabled, true);
    assert.equal(controlStatus.textContent, controlRefused);
    post.submit();
    assert.equal(post.requests.length, refused + 1);

    stream.fail(Stream.CONNECTING);
    stream.readyState = Stream.OPEN;
    frame(13);
    browser.earthSimulationAccepted(other, 13, true);
    post.submit();
    assert.equal(form.hidden, true);
    assert.equal(controlStatus.hidden, true);
    assert.equal(post.requests.length, refused + 1);
    browser.earthSimulationAccepted(run, 13, true);
    assert.equal(form.hidden, false);
    assert.equal(button.disabled, false);
    assert.equal(post.requests.length, refused + 1, "recovery offers a retry without sending one");
    post.submit();
    assert.deepEqual(post.requests[refused + 1], post.requests[refused]);
    await post.reply(refused + 1, post.receipt(refused + 1, 14));
    assert.equal(controlStatus.textContent, "Rerouted cart at tick 14.");
  });
}

test("an earlier response cannot settle or disable a retried command across reconnect", async (t) => {
  const { browser, stream, controlStatus, form, button, frame, Stream } = await open(t);
  browser.earthSimulationAccepted(run, 10, true);
  const post = reroutePosts(t, form);
  post.submit();
  stream.fail(Stream.CONNECTING);
  stream.readyState = Stream.OPEN;
  frame(11);
  browser.earthSimulationAccepted(run, 11, true);
  assert.equal(button.disabled, false);
  assert.equal(post.requests.length, 1);
  post.submit();
  assert.deepEqual(post.requests[0], post.requests[1]);

  await post.reply(0, { ok: false, status: 403 });
  assert.equal(form.hidden, false);
  assert.equal(button.disabled, true);
  assert.equal(controlStatus.textContent, "Waiting for the solver…");
  post.submit();
  assert.equal(post.requests.length, 2);
  await post.reply(1, post.receipt(1, 12));
  assert.equal(button.disabled, false);
  assert.equal(controlStatus.textContent, "Rerouted cart at tick 12.");
});

test("a delayed receipt body and a late control refusal leave terminal playback alone", async (t) => {
  const { browser, stream, controls, controlStatus, form, button, frame, Stream } = await open(t);
  browser.earthSimulationAccepted(run, 10, true);
  const post = reroutePosts(t, form);
  post.submit();
  let completeBody;
  await post.reply(0, { ok: true, status: 200, json: () => new Promise((resolve) => { completeBody = resolve; }) });
  stream.fail(Stream.CONNECTING);
  stream.readyState = Stream.OPEN;
  frame(11);
  browser.earthSimulationAccepted(run, 11, true);
  post.submit();
  assert.deepEqual(post.requests[1], post.requests[0]);
  completeBody(matchingReceipt(post.requests[0].request,11));
  await new Promise(setImmediate);
  assert.equal(button.disabled, true);
  assert.equal(controlStatus.textContent, "Waiting for the solver…");

  frame(12, run, { state: "stopped" });
  browser.earthSimulationFinished(run, "recorded");
  await post.reply(1, { ok: false, status: 403 });
  post.submit();
  assert.equal(post.requests.length, 2);
  assert.equal(controlStatus.hidden, true);
  assert.equal(form.hidden, true);
  assert.equal(button.disabled, true);
  assert.equal(controls.hidden, false);
  assert.equal(stream.readyState, Stream.CLOSED);
});

test("a conflict remains retryable and a changed destination gets a new command ID", async (t) => {
  const { browser, controlStatus, destination, form, button } = await open(t);
  browser.earthSimulationAccepted(run, 10, true);
  const post = reroutePosts(t, form);
  const conflict = { ok: false, status: 409, text: async () => "The command conflicts with an earlier request." };
  post.submit();
  await post.reply(0, conflict);
  assert.equal(controlStatus.textContent, await conflict.text());
  assert.equal(button.disabled, false);
  post.submit();
  assert.deepEqual(post.requests[0], post.requests[1]);
  await post.reply(1, conflict);
  destination.x = "3";
  post.submit();
  assert.deepEqual(post.requests[2].request.destinationXzM, [3, 2]);
  assert.notEqual(post.requests[1].request.commandId, post.requests[2].request.commandId);
  await post.reply(2, post.receipt(2, 11));
  assert.equal(controlStatus.textContent, "Rerouted cart at tick 11.");
});

test("a reroute confirmation must match the complete caller command and native boundary",async t=>{
  const {browser,form,button,controlStatus,destination}=await open(t);browser.earthSimulationAccepted(run,10,true);
  const post=reroutePosts(t,form);destination.x="1.23456789";
  const mismatches=[{origin:"script"},{sourcePoint:"run-invalid:0"},{sourcePoint:"run-"+"a".repeat(32)+":18446744073709551616"},{sourcePoint:"run-"+"a".repeat(32)+":03"},{sourcePoint:"run-"+"a".repeat(32)+":3\n"},{sourcePoint:"run-"+"a".repeat(32)+":+3"},{destinationXzM:[null,2]},{requestedTick:0xffffffff,effectiveTick:0},{requestedTick:9,effectiveTick:11},{entity:"other"},{destinationXzM:[2,2]},{run:other},{commandId:"foreign"}];
  for(const [index,change] of mismatches.entries()){
    post.submit();assert.deepEqual(post.requests[index],post.requests[0]);
    await post.reply(index,{ok:true,status:200,json:async()=>({...matchingReceipt(post.requests[index].request,11),...change})});
    assert.match(controlStatus.textContent,/No matching solver confirmation/);assert.equal(button.disabled,false);
  }
  post.submit();const index=mismatches.length;assert.deepEqual(post.requests[index],post.requests[0]);
  await post.reply(index,{ok:true,status:200,json:async()=>({...matchingReceipt(post.requests[index].request,12),destinationXzM:[1.2345679,2]})});
  assert.equal(controlStatus.textContent,"Rerouted cart at tick 12.");
});

for (const step of ["4294967296", "9007199254740993", "18446744073709551615"]) {
  test("accepts the exact native u64 source point " + step, async t => {
    const {browser, form, controlStatus}=await open(t);
    browser.earthSimulationAccepted(run,10,true);
    const post=reroutePosts(t, form);
    post.submit();
    const receipt={...matchingReceipt(post.requests[0].request,11),sourcePoint:"run-"+"a".repeat(32)+":"+step};
    await post.reply(0,{ok:true,status:200,json:async()=>receipt});
    assert.equal(controlStatus.textContent,"Rerouted cart at tick 11.");
  });
}

function recordingPage(t, query, fetch) {
  const status = {};
  const controls = { hidden: false };
  const browser = Object.assign(new EventTarget(), {
    earthSimulationData: "prior recording", earthSimulationInitialTick: "42",
    earthSimulationMode: "replay", earthSimulationCommand: "play",
  });
  const elements = {
    simulation: Object.assign(new EventTarget(), { matches: () => false, contains: () => false }),
    "simulation-status": status, "simulation-controls": controls,
    "simulation-display": { hidden: true },
    "simulation-camera": Object.assign(new EventTarget(), { disabled: true }),
    "simulation-seek": new EventTarget(), "simulation-play": new EventTarget(),
    "simulation-event": new EventTarget(),
    "simulation-inspection": Object.assign(new EventTarget(), { hidden: true, open: false }),
    "simulation-inspection-values": { hidden: true },
    "simulation-inspection-link": new EventTarget(),
    "simulation-inspection-refresh": new EventTarget(),
  };
  const globals = {
    window: browser,
    location: { search: `?recording=${run}${query}` },
    document: { getElementById: (id) => elements[id] },
    fetch,
  };
  for (const [key, value] of Object.entries(globals)) {
    const prior = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => {
      if (prior) Object.defineProperty(globalThis, key, prior);
      else delete globalThis[key];
    });
  }
  return { status, controls, browser };
}

test("an authorized retained local frame points to desktop without enabling geographic playback", async (t) => {
  const { status, controls, browser } = recordingPage(t, "", async (url, options) => {
    assert.equal(url, `/simulation/recordings/${run}`);
    assert.deepEqual(options, { cache: "no-store" });
    return new Response('{"code":"local_frame"}', {
      status: 422, headers: { "content-type": "application/json" },
    });
  });
  await prepareSimulation();
  assert.equal(controls.hidden, true);
  assert.match(status.textContent, /local metres.*local Bevy viewer/);
  assert.equal(browser.earthSimulationData, undefined);
});

for (const tick of ["0", "299"]) {
  test(`recording tick ${tick} reaches the native viewer bootstrap only after read`, async (t) => {
    const { controls, browser } = recordingPage(t, `&tick=${tick}`, async (url, options) => {
      assert.equal(url, `/simulation/recordings/${run}?tick=${tick}`);
      assert.deepEqual(options, { cache: "no-store" });
      assert.equal(browser.earthSimulationData, undefined);
      assert.equal(controls.hidden, true);
      return new Response("authorized recording");
    });
    await prepareSimulation();
    assert.equal(browser.earthSimulationData, "authorized recording");
    assert.equal(browser.earthSimulationInitialTick, tick);
    assert.equal(browser.earthSimulationMode, "replay");
    assert.equal(browser.earthSimulationCommand, undefined);
    assert.equal(controls.hidden, false);
  });
}

test("an unavailable recording tick clears the previous replay and leaves controls hidden", async (t) => {
  const { status, controls, browser } = recordingPage(t, "&tick=552", async () =>
    new Response('{"code":"tick_unavailable"}', { status: 422 }));
  await prepareSimulation();
  assert.match(status.textContent, /does not contain the requested tick/);
  assert.equal(controls.hidden, true);
  assert.equal(browser.earthSimulationData, undefined);
  assert.equal(browser.earthSimulationInitialTick, undefined);
});
