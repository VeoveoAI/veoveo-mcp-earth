// Private simulation input for the Earth host. Browser requests stay on the app origin.
export async function prepareSimulation() {
  const params = new URLSearchParams(location.search);
  const recording = params.get("recording");
  const run = params.get("run");
  const tick = params.get("tick");
  if (![recording, run, tick].some(value => value !== null)) return;

  const panel = document.getElementById("simulation");
  const status = document.getElementById("simulation-status");
  const controls = document.getElementById("simulation-controls");
  const uuid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
  panel.hidden = false;
  controls.hidden = true;
  const panelPointers = new Set();
  const capture = () => {
    window.earthSimulationPointerCaptured = panel.matches(":hover") || panelPointers.size > 0;
    window.earthSimulationKeyboardCaptured = panel.contains(document.activeElement);
  };
  for (const event of ["pointerenter", "pointerleave"]) panel.addEventListener(event, capture);
  for (const event of ["focusin", "focusout"]) {
    panel.addEventListener(event, () => queueMicrotask(capture));
  }
  for (const event of ["pointerdown", "gotpointercapture"]) {
    panel.addEventListener(event, ({ pointerId }) => {
      panelPointers.add(pointerId);
      capture();
    }, true);
  }
  for (const event of ["pointerup", "pointercancel"]) {
    window.addEventListener(event, ({ pointerId }) => {
      if (panelPointers.delete(pointerId)) capture();
    }, true);
  }
  // A native menu or a release outside the window can hide the pointerup.
  window.addEventListener("pointermove", ({ pointerId, buttons }) => {
    if (buttons === 0 && panelPointers.delete(pointerId)) capture();
  }, true);
  for (const event of ["blur", "pagehide"]) {
    window.addEventListener(event, () => {
      panelPointers.clear();
      capture();
    });
  }
  capture();

  if ((recording === null) === (run === null) || !uuid.test(recording ?? run) ||
      ["recording", "run", "tick"].some(key => params.getAll(key).length > 1) ||
      (tick !== null && (!recording || !/^(?:0|[1-9][0-9]{0,9})$/.test(tick) || Number(tick) > 4294967295))) {
    status.textContent = "Choose one simulation run or recording.";
    return;
  }
  status.textContent = recording ? "Loading recording…" : "Waiting for the simulation…";
  const seek = document.getElementById("simulation-seek");
  const play = document.getElementById("simulation-play");
  const eventButton = document.getElementById("simulation-event");
  const display = document.getElementById("simulation-display");
  const camera = document.getElementById("simulation-camera");
  window.earthSimulationCameraCommand = undefined;
  camera.addEventListener("change", () => {
    if (!display.hidden && !camera.disabled && /^(?:all|free|[0-9]+)$/.test(camera.value)) {
      window.earthSimulationCameraCommand = camera.value;
    }
  });
  let invalidateInspection = () => {};
  seek.addEventListener("input", () => {
    invalidateInspection();
    window.earthSimulationCommand = `seek:${seek.value}`;
  });
  play.addEventListener("click", () => {
    invalidateInspection();
    window.earthSimulationCommand = "play";
  });
  eventButton.addEventListener("click", () => {
    if (!eventButton.hidden) {
      invalidateInspection();
      window.earthSimulationCommand = "event";
    }
  });
  if (recording) {
    window.earthSimulationData = undefined;
    window.earthSimulationInitialTick = undefined;
    window.earthSimulationMode = undefined;
    window.earthSimulationCommand = undefined;
    const query = tick === null ? "" : `?tick=${tick}`;
    const response = await fetch(`/simulation/recordings/${recording}${query}`, { cache: "no-store" });
    if (!response.ok) {
      const code = response.status === 422 ? (await response.json().catch(() => null))?.code : null;
      if (code === "local_frame") {
        status.textContent = "This recording uses local metres. Open it in the local Bevy viewer.";
        return;
      }
      if (code === "tick_unavailable") {
        status.textContent = "The recording does not contain the requested tick.";
        return;
      }
      throw new Error("This geographic recording could not be opened.");
    }
    window.earthSimulationData = await response.text();
    window.earthSimulationInitialTick = tick;
    window.earthSimulationMode = "replay";
    controls.hidden = false;
    const inspector = document.getElementById("simulation-inspection");
    const inspectionStatus = document.getElementById("simulation-inspection-status");
    const values = document.getElementById("simulation-inspection-values");
    const refresh = document.getElementById("simulation-inspection-refresh");
    invalidateInspection = () => {
      values.hidden = true;
      values.setAttribute("data-pending", "");
      inspectionStatus.textContent = "Sampling link…";
    };
    inspector.addEventListener("toggle", invalidateInspection);
    document.getElementById("simulation-inspection-link").addEventListener("change", invalidateInspection);
    refresh.addEventListener("click", invalidateInspection);
    return;
  }
  play.textContent = "Hold";
  eventButton.hidden = true;
  window.earthSimulationRun = run;
  window.earthSimulationReconnecting = true;
  const control = rerouteControl(run);
  await new Promise((resolve, reject) => {
    const stream = new EventSource(`/simulation/runs/${run}`);
    let prepared = false;
    let ended = false;
    let newest;
    let pendingFrame;
    const stop = () => {
      ended = true;
      pendingFrame = undefined;
      window.earthSimulationAccepted = undefined;
      stream.close();
      control.stop();
      clearTimeout(timer);
    };
    const close = () => {
      stop();
      window.earthSimulationBootstrap = undefined;
      window.earthSimulationFinal = undefined;
      window.earthSimulationFinished = undefined;
    };
    const unavailable = (message) => {
      close();
      controls.hidden = true;
      window.earthSimulationReconnecting = false;
      window.earthSimulationUnavailable = true;
      window.earthSimulationData = undefined;
      window.earthSimulationCommand = undefined;
      status.textContent = message;
      if (!prepared) reject(new Error(message));
    };
    const timer = setTimeout(() => unavailable("The simulation has no geographic observation yet."), 90000);
    stream.addEventListener("unavailable", () => {
      if (!ended) unavailable("Simulation observations are unavailable.");
    });
    stream.onerror = () => {
      if (ended) return;
      if (stream.readyState === EventSource.CLOSED) {
        unavailable("Simulation observations are unavailable.");
      } else if (stream.readyState === EventSource.CONNECTING) {
        pendingFrame = undefined;
        window.earthSimulationData = undefined;
        window.earthSimulationCommand = undefined;
        window.earthSimulationReconnecting = true;
        controls.hidden = true;
        control.suspend();
        status.textContent = "Reconnecting to the simulation…";
      }
    };
    // The typed viewer confirms only data it accepted for the displayed run.
    // A reopened stream or an invalid document never makes control usable.
    window.earthSimulationAccepted = (acceptedRun, acceptedTick, geographic) => {
      if (ended || acceptedRun !== run || !pendingFrame || pendingFrame.lastTick !== acceptedTick) return;
      if (pendingFrame.geographicAnchor === null) {
        if (geographic === false) unavailable("This run uses local metres. Follow it in the local Bevy viewer.");
        return;
      }
      if (geographic !== true) return;
      newest = acceptedTick;
      window.earthSimulationReconnecting = false;
      controls.hidden = false;
      control.observe(pendingFrame.vehicles);
      pendingFrame = undefined;
      window.earthSimulationBootstrap = undefined;
      clearTimeout(timer);
    };
    window.earthSimulationFinished = (acceptedRun, outcome) => {
      if (!ended || acceptedRun !== run || window.earthSimulationFinished === undefined) return;
      close();
      if (outcome === "recorded" || outcome === "observed") {
        controls.hidden = false;
        status.textContent = outcome === "recorded"
          ? "The simulation has stopped. Showing its recorded observations…"
          : "The simulation has stopped. No final observation window is available.";
      } else if (outcome === "empty") {
        window.earthSimulationMode = undefined;
        status.textContent = "The simulation has stopped. No final observation window is available.";
      } else if (outcome === "local") {
        unavailable("This run uses local metres. Follow it in the local Bevy viewer.");
      } else {
        unavailable("Simulation observations are unavailable.");
      }
    };
    stream.onmessage = (event) => {
      if (ended) return;
      let data;
      try { data = JSON.parse(event.data); } catch { return; }
      if (data?.run !== run) return;
      if (data.state === "stopped") {
        stop();
        window.earthSimulationReconnecting = false;
        status.textContent = "The simulation has stopped. Checking its final observations…";
        window.earthSimulationFinal = event.data;
        window.earthSimulationMode = "live";
        if (!prepared) {
          prepared = true;
          resolve();
        }
        return;
      }
      if (
        data.state !== "advancing" || (!data.geographicAnchor && data.geographicAnchor !== null) ||
        !Number.isSafeInteger(data.lastTick) || data.lastTick < (newest ?? 0) ||
        !Array.isArray(data.frames) || data.frames.at(-1)?.tick !== data.lastTick
      ) return;
      pendingFrame = data;
      window.earthSimulationMode = "live";
      window.earthSimulationData = event.data;
      if (!prepared) {
        window.earthSimulationBootstrap = event.data;
        prepared = true;
        resolve();
      }
    };
    window.addEventListener("pagehide", close, { once: true });
  });
}

function matchingConfirmation(request, receipt) {
  if (!receipt || receipt.origin !== "caller" || receipt.commandId !== request.commandId ||
      receipt.run !== request.run || receipt.entity !== request.entity) return false;
  const point = typeof receipt.sourcePoint === "string" && /^run-[0-9a-f]{32}:(0|[1-9][0-9]{0,19})$/.exec(receipt.sourcePoint);
  const u32 = value => Number.isSafeInteger(value) && value >= 0 && value <= 0xffffffff;
  if (!point || point[0] !== receipt.sourcePoint || BigInt(point[1]) > 0xffffffffffffffffn || !u32(receipt.requestedTick) || !u32(receipt.effectiveTick) ||
      receipt.requestedTick + 1 !== receipt.effectiveTick) return false;
  const destination = receipt.destinationXzM;
  return Array.isArray(destination) && destination.length === 2 && destination.every((value, index) =>
    Number.isFinite(value) && Number.isFinite(Math.fround(value)) && Math.fround(value) === Math.fround(request.destinationXzM[index]));
}

function rerouteControl(run) {
  const form = document.getElementById("simulation-reroute");
  const status = document.getElementById("simulation-control-status");
  const select = form.elements.namedItem("entity");
  const button = form.querySelector("button");
  let pending;
  let inFlight;
  let shape;
  let refused = false;
  let stopped = false;
  let active = false;
  const available = () => !stopped && active && !refused && Boolean(select.value);
  const update = () => {
    form.hidden = !available();
    button.disabled = form.hidden || Boolean(inFlight);
  };
  const suspend = () => {
    active = false;
    refused = false;
    inFlight = undefined;
    status.hidden = true;
    update();
  };
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (!available() || inFlight || !form.reportValidity()) return;
    const values = new FormData(form);
    const args = { run, entity: values.get("entity"), destinationXzM: [Number(values.get("x")), Number(values.get("z"))] };
    const key = JSON.stringify(args);
    if (pending?.key !== key) pending = { key, request: { ...args, commandId: crypto.randomUUID() } };
    const attempt = { request: pending.request };
    inFlight = attempt;
    update();
    status.hidden = false;
    status.textContent = "Waiting for the solver…";
    try {
      const response = await fetch(`/simulation/runs/${run}`, {
        method: "POST", cache: "no-store", headers: { "content-type": "application/json" }, body: JSON.stringify(attempt.request),
      });
      if (inFlight !== attempt) return;
      if (response.status === 403) {
        refused = true;
        status.textContent = "Rerouting requires control access to this run. You can keep watching.";
        return;
      }
      if (!response.ok) throw new Error(await response.text());
      const receipt = await response.json();
      if (inFlight !== attempt) return;
      if (!matchingConfirmation(attempt.request, receipt)) throw new Error("No matching solver confirmation arrived. Try again.");
      status.textContent = `Rerouted ${receipt.entity} at tick ${receipt.effectiveTick}.`;
      pending = undefined;
    } catch (error) {
      if (inFlight === attempt) status.textContent = error.message || "No reroute confirmation arrived. Try again.";
    } finally {
      if (inFlight === attempt) {
        inFlight = undefined;
        update();
      }
    }
  });
  return {
    observe(vehicles) {
      const open = vehicles.filter((vehicle) => vehicle.observedTick == null).map((vehicle) => vehicle.entity);
      const next = JSON.stringify(open);
      active = true;
      if (shape !== next) {
        shape = next;
        const previous = select.value;
        select.replaceChildren(...open.map((entity) => new Option(entity, entity)));
        if (open.includes(previous)) select.value = previous;
      }
      update();
    },
    suspend,
    stop() {
      stopped = true;
      pending = undefined;
      select.replaceChildren();
      suspend();
    },
  };
}
